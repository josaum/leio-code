//! Signature routing for the parsers-rs readers. Their byte APIs take ownership
//! of one bounded document. Never open a member name as a filesystem path.
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use anyhow::Result;
use zip::ZipArchive;

use super::batch::{Batches, Source};
use super::{protected, text};

pub(super) fn detect(header: &[u8]) -> Option<&'static str> {
    if header.starts_with(b"%PDF-") {
        Some("pdf")
    } else if header.starts_with(b"\x1f\x8b\x08") {
        Some("gzip")
    } else if header.starts_with(b"PK\x03\x04") || header.starts_with(b"PK\x05\x06") {
        Some("zip")
    } else if header.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
        Some("ole")
    } else if matches!(
        header.first(),
        Some(b'F' | b'R' | b'M' | b'D' | b'S' | b'T')
    ) {
        let mut from = false;
        let mut mime = false;
        for line in header.split(|b| *b == b'\n') {
            if line.is_empty() || line == b"\r" {
                break;
            }
            from |= line
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"From:"));
            mime |= line
                .get(..13)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"MIME-Version:"));
        }
        (from && mime).then_some("eml")
    } else {
        None
    }
}

pub(super) fn read(
    mut reader: BufReader<File>,
    size: u64,
    mut kind: &'static str,
    path: &str,
    batches: &mut Batches<'_>,
) -> Result<()> {
    let limit = batches.options.document_mib * 1_048_576;
    if size > limit {
        return batches.source(path, "", kind).finish("limit");
    }
    if kind == "gzip" {
        return text::limited(
            flate2::bufread::MultiGzDecoder::new(reader),
            batches.source(path, "", "gzip"),
            limit,
        );
    }
    if kind == "zip" {
        let Ok(mut archive) = ZipArchive::new(reader) else {
            return batches.source(path, "", kind).finish("parse_error");
        };
        if archive.len() > 65_536 {
            return batches.source(path, "", kind).finish("limit");
        }
        let mut remaining = limit;
        for i in 0..archive.len() {
            let Ok(member) = archive.by_index_raw(i) else {
                return batches.source(path, "", kind).finish("parse_error");
            };
            let Some(left) = remaining.checked_sub(member.size()) else {
                return batches.source(path, "", kind).finish("limit");
            };
            remaining = left;
        }
        kind = if archive.index_for_name("word/document.xml").is_some() {
            "docx"
        } else if archive.index_for_name("ppt/presentation.xml").is_some() {
            "pptx"
        } else if archive.index_for_name("xl/workbook.xml").is_some() {
            "xlsx"
        } else if archive.index_for_name("xl/workbook.bin").is_some() {
            "xlsb"
        } else {
            return members(archive, path, batches);
        };
        reader = archive.into_inner();
        if reader.rewind().is_err() {
            return batches.source(path, "", kind).finish("read_error");
        }
    }
    let mut bytes = Vec::with_capacity(size as usize);
    if reader.take(limit + 1).read_to_end(&mut bytes).is_err() {
        return batches.source(path, "", kind).finish("read_error");
    }
    if bytes.len() as u64 > limit {
        return batches.source(path, "", kind).finish("limit");
    }
    if size != bytes.len() as u64 {
        return batches.source(path, "", kind).finish("changed");
    }
    if kind == "ole" {
        // OLE directory stream names are UTF-16LE. Distinguish an Outlook
        // message from a binary workbook and unrelated legacy OLE formats.
        let has = |name: &str| {
            let pattern: Vec<_> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            bytes.windows(pattern.len()).any(|s| s == pattern)
        };
        kind = if has("__properties_version1.0") {
            "msg"
        } else if has("Workbook") || has("Book") {
            "xls"
        } else {
            return batches.source(path, "", kind).finish("unsupported");
        };
    }
    extract(bytes, batches.source(path, "", kind), limit as usize)
}

fn members(
    mut archive: ZipArchive<BufReader<File>>,
    path: &str,
    batches: &mut Batches<'_>,
) -> Result<()> {
    let mut seen = false;
    for i in 0..archive.len() {
        let member = archive.name_for_index(i).unwrap_or("").to_owned();
        if member.ends_with('/') {
            continue;
        }
        seen = true;
        let source = batches.source(path, &member, "utf8");
        let Ok(file) = archive.by_index(i) else {
            source.finish("parse_error")?;
            continue;
        };
        if !file.is_file()
            || file.is_symlink()
            || file.enclosed_name().is_none()
            || protected(Path::new(&member))
        {
            source.finish("protected")?;
            continue;
        }
        let size = file.size();
        text::limited(file, source, size)?;
    }
    if !seen {
        batches.source(path, "", "zip").finish("no_text")?;
    }
    Ok(())
}

// A PDF can position adjacent text operators without an explicit space.
// Widths are estimates. Some producers reuse an origin across several
// runs, so also separate whole words there, keeping single glyphs together.
fn pdf_separator(a: &pdf_fast_core::PdfTextRun, b: &pdf_fast_core::PdfTextRun) -> &'static str {
    if a.y.zip(b.y).is_some_and(|(y, next)| (y - next).abs() > 1.0) {
        return "\n";
    }
    if a.text.ends_with(char::is_whitespace) || b.text.starts_with(char::is_whitespace) {
        return "";
    }
    let gap =
        a.x.zip(b.x)
            .and_then(|(x, next)| (next > x).then_some(next - x));
    if let Some((advance, width)) = gap.zip(a.w) {
        if advance - width > 0.15 * a.font_size.unwrap_or(10.0).abs() {
            return " ";
        }
        return "";
    }
    if a.text.ends_with(char::is_alphanumeric)
        && b.text.starts_with(char::is_alphanumeric)
        && (a.text.chars().nth(1).is_some() || b.text.chars().nth(1).is_some())
    {
        return " ";
    }
    ""
}

fn extract(bytes: Vec<u8>, mut out: Source<'_, '_>, limit: usize) -> Result<()> {
    // Only typed parser errors become row statuses. Any sink or transport
    // failure propagates to the caller and stops the entire stream.
    macro_rules! parsed {
        ($result:expr) => {
            match $result {
                Ok(value) => value,
                Err(_) => return out.finish("parse_error"),
            }
        };
    }
    match out.format {
        "pdf" => {
            let pdf = parsed!(pdf_fast_core::PdfDocument::from_bytes(
                bytes,
                pdf_fast_core::ParseOptions {
                    max_document_bytes: limit,
                    max_total_decoded_bytes: limit,
                    max_decoded_stream_len: limit,
                    ..Default::default()
                }
            ));
            let pages = pdf.pages();
            if pages.is_empty() {
                return out.finish("parse_error");
            }
            for page in pages {
                let runs = pdf.semantic_text_runs_for_page(&page);
                let mut previous = None;
                for run in &runs {
                    if run.text.is_empty() {
                        continue;
                    }
                    if let Some(prior) = previous {
                        out.push(pdf_separator(prior, run))?;
                    }
                    out.push(&run.text)?;
                    previous = Some(run);
                }
                if previous.is_some() {
                    out.push("\n")?;
                }
            }
        }
        "docx" => {
            let doc = parsed!(docx_fast_core::parse_docx_bytes(
                bytes,
                docx_fast_core::ParseOptions {
                    max_inflate: limit,
                    extract_images: false,
                    ..Default::default()
                }
            ));
            for h in &doc.headers {
                blocks(&h.blocks, &mut out)?;
            }
            blocks(&doc.blocks, &mut out)?;
            for h in &doc.footers {
                blocks(&h.blocks, &mut out)?;
            }
            for n in doc.footnotes.iter().chain(&doc.endnotes) {
                blocks(&n.blocks, &mut out)?;
            }
            for c in &doc.comments {
                blocks(&c.blocks, &mut out)?;
            }
        }
        "pptx" => {
            let deck = parsed!(pptx_fast_core::parse_pptx_bytes(
                bytes,
                pptx_fast_core::ParseOptions {
                    max_inflate: limit,
                    extract_images: false,
                    ..Default::default()
                }
            ));
            for slide in &deck.slides {
                for shape in slide.shapes.iter().chain(&slide.notes) {
                    for paragraph in &shape.paragraphs {
                        out.line(&paragraph.text)?;
                    }
                }
                for table in &slide.tables {
                    for row in &table.rows {
                        for cell in &row.cells {
                            out.line(&cell.text)?;
                        }
                    }
                }
            }
            for c in &deck.comments {
                if let Some(text) = &c.text {
                    out.line(text)?;
                }
            }
        }
        "xlsx" | "xlsb" | "xls" => {
            use xlsx_fast_core::CellValue;
            let book = parsed!(xlsx_fast_core::parse_excel_bytes(
                bytes,
                xlsx_fast_core::ParseOptions {
                    max_inflate: limit,
                    include_formulas: true,
                    ..Default::default()
                }
            ));
            for sheet in book.sheets {
                out.line(&sheet.name)?;
                for cell in sheet.cells {
                    if let Some(formula) = &cell.formula {
                        out.line(formula)?;
                    }
                    match cell.value {
                        CellValue::String { v } | CellValue::Raw { v } | CellValue::Error { v } => {
                            out.line(&v)?
                        }
                        CellValue::Date { iso, .. } => out.line(&iso)?,
                        CellValue::Bool { v } => out.line(if v { "true" } else { "false" })?,
                        CellValue::Number { v } => out.line(&v.to_string())?,
                        CellValue::Empty => {}
                        _ => return out.finish("unsupported"),
                    }
                }
            }
        }
        "eml" | "msg" => {
            use email_fast_core::{EmailFormat, ParseOptions, parse_email_bytes};
            let format = if out.format == "eml" {
                EmailFormat::Eml
            } else {
                EmailFormat::Msg
            };
            let email = parsed!(parse_email_bytes(
                &bytes,
                format,
                ParseOptions {
                    max_inflate: limit,
                    html_to_text: true,
                    ..Default::default()
                }
            ));
            if let Some(subject) = email.subject {
                out.line(&subject)?;
            }
            for address in std::iter::once(&email.from)
                .chain(&email.to)
                .chain(&email.cc)
                .chain(&email.bcc)
            {
                if let Some(name) = &address.name {
                    out.line(name)?;
                }
                if !address.address.is_empty() {
                    out.line(&address.address)?;
                }
            }
            if let Some(body) = email.body.text.or(email.body.html) {
                out.line(&body)?;
            }
            for attachment in email.attachments {
                out.line(&attachment.filename)?;
            }
        }
        _ => return out.finish("unsupported"),
    }
    out.finish("document")
}

fn blocks(items: &[docx_fast_core::Block], out: &mut Source<'_, '_>) -> Result<()> {
    use docx_fast_core::Block;
    let mut stack = vec![items.iter()];
    while let Some(iter) = stack.last_mut() {
        match iter.next() {
            Some(Block::Paragraph(p)) => out.line(&p.text)?,
            Some(Block::Table(t)) => {
                for row in t.rows.iter().rev() {
                    for cell in row.cells.iter().rev() {
                        stack.push(cell.blocks.iter());
                    }
                }
            }
            None => {
                stack.pop();
            }
            Some(_) => anyhow::bail!("unknown Word block from parsers-rs"),
        }
    }
    Ok(())
}
