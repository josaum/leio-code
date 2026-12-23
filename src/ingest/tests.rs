use super::*;
use arrow_array::{StringArray, UInt64Array};
use arrow_ipc::reader::StreamReader;
use std::io::{Cursor, Read};
use tempfile::tempdir;

fn options() -> Options {
    Options {
        output: "-".into(),
        all: false,
        symbols: false,
        ast_mib: 1,
        batch_rows: 3,
        batch_bytes: 384,
        chunk_bytes: 111,
        document_mib: 1,
    }
}

fn strings<'a>(batch: &'a RecordBatch, field: &str) -> &'a StringArray {
    batch
        .column_by_name(field)
        .unwrap()
        .as_any()
        .downcast_ref()
        .unwrap()
}

fn number(batch: &RecordBatch, field: &str, i: usize) -> u64 {
    batch
        .column_by_name(field)
        .unwrap()
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap()
        .value(i)
}

fn read_back(root: &Path, opts: &Options) -> (Report, Vec<RecordBatch>) {
    let mut encoded = Vec::new();
    let report = write_ipc(root, opts, None, &mut encoded).unwrap();
    let batches = StreamReader::try_new(Cursor::new(encoded), None)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(batches.len() as u64, report.batches);
    for b in &batches {
        assert_eq!(b.schema(), *SCHEMA);
        assert!((1..=opts.batch_rows).contains(&b.num_rows()));
        let bytes: usize = b
            .columns()
            .iter()
            .filter_map(|col| col.as_any().downcast_ref::<StringArray>())
            .map(|s| s.value_data().len())
            .sum();
        assert!(bytes <= opts.batch_bytes);
    }
    (report, batches)
}

fn combined(rows: &[RecordBatch]) -> String {
    rows.iter()
        .flat_map(|b| strings(b, "text").iter().flatten())
        .collect()
}

#[test]
fn full_utf8_with_misleading_name_and_multibyte_boundaries() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("docs")).unwrap();
    let source = format!(
        "{}{}🦀\r\n{}\nTAIL",
        '\u{feff}',
        "A".repeat(text::BUFFER - 4),
        "á🚲".repeat(12000)
    );
    fs::write(root.join("docs/plain.pdf"), &source).unwrap();
    let (report, batches) = read_back(root, &options());
    assert_eq!((report.files, report.completed, report.errors), (1, 1, 0));
    assert!(batches.len() > 20);
    let mut chunk = 0;
    let mut pos = 0;
    for b in &batches {
        for i in 0..b.num_rows() {
            assert_eq!(strings(b, "folder").value(i), "docs");
            assert_eq!(strings(b, "path").value(i), "docs/plain.pdf");
            assert_eq!(number(b, "chunk_index", i), chunk);
            assert_eq!(number(b, "byte_start", i), pos);
            pos += strings(b, "text").value(i).len() as u64;
            assert_eq!(number(b, "byte_end", i), pos);
            assert_eq!(
                strings(b, "status").value(i),
                if pos == source.len() as u64 {
                    "ok"
                } else {
                    "chunk"
                }
            );
            chunk += 1;
        }
    }
    assert_eq!(combined(&batches), source);
    assert!(!root.join(".leio-code").exists());
}

struct Short<R>(R);
impl<R: Read> Read for Short<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(&mut buf[..1])
    }
}

#[test]
fn one_byte_reads_utf16_surrogates_both_orders() {
    let opts = options();
    let s = "árvore / 🦀\r\n";
    for encode in [u16::to_be_bytes, u16::to_le_bytes] {
        let bytes: Vec<u8> = std::iter::once(0xfeff)
            .chain(s.encode_utf16())
            .flat_map(encode)
            .collect();
        let mut rows = Vec::new();
        let mut collect = |batch| {
            rows.push(batch);
            Ok(())
        };
        let mut sink = Batches::new(&opts, &mut collect);
        text::read(Short(&bytes[..]), sink.source("a", "", "utf8")).unwrap();
        sink.flush().unwrap();
        assert_eq!(sink.report.completed, 1);
        assert_eq!(combined(&rows), s);
    }
}

#[test]
fn malformed_tail_invalidates_prior_chunks_and_continues() {
    let dir = tempdir().unwrap();
    let mut data = vec![b'a'; text::BUFFER + 9];
    data.push(0xf0);
    fs::write(dir.path().join("a"), &data).unwrap();
    fs::write(dir.path().join("b.weird"), "after").unwrap();
    fs::write(dir.path().join("c"), "").unwrap();
    fs::write(dir.path().join("d"), b"\x89PNG\0\x01").unwrap();
    fs::write(dir.path().join("e"), b"%PDF-1.7\ncorrupt").unwrap();
    let (report, rows) = read_back(dir.path(), &options());
    assert_eq!(report.completed, 2);
    assert_eq!(report.statuses["binary"], 1);
    assert_eq!(report.statuses["invalid_encoding"], 1);
    assert_eq!(report.statuses["parse_error"], 1);
    let terminals: Vec<_> = rows
        .iter()
        .flat_map(|b| strings(b, "status").iter().flatten())
        .filter(|s| *s != "chunk")
        .collect();
    assert_eq!(
        terminals,
        ["invalid_encoding", "ok", "ok", "binary", "parse_error"]
    );
    assert!(combined(&rows).ends_with("after"));
}

#[test]
fn streaming_stops_when_consumer_closes_before_eof() {
    let opts = Options {
        batch_rows: 1,
        ..options()
    };
    let mut fail = |_batch| anyhow::bail!("closed");
    let mut sink = Batches::new(&opts, &mut fail);
    let mut reader = Cursor::new(vec![b'a'; text::BUFFER * 3]);
    let error = text::read(&mut reader, sink.source("a", "", "utf8")).unwrap_err();
    assert_eq!(error.to_string(), "closed");
    assert!(reader.position() < reader.get_ref().len() as u64);
}

fn archive(path: &Path, members: &[(&str, &str)]) {
    let mut writer = zip::ZipWriter::new(File::create(path).unwrap());
    for (name, text) in members {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}

#[test]
fn renamed_docx_and_archive_members_have_distinct_provenance() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    archive(
        &root.join("report.sql"),
        &[(
            "word/document.xml",
            r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Olá &amp; friends</w:t></w:r></w:p></w:body></w:document>"#,
        )],
    );
    archive(
        &root.join("z"),
        &[
            ("docs/demo.abc", "tail"),
            ("../bad", "escape"),
            (".env", "private"),
        ],
    );
    let (report, rows) = read_back(root, &options());
    assert_eq!((report.files, report.completed, report.skipped), (2, 2, 2));
    assert_eq!(combined(&rows), "Olá & friends\ntail");
    assert_eq!(strings(&rows[0], "format").value(0), "docx");
    assert_eq!(strings(&rows[0], "member").value(1), "docs/demo.abc");
}

#[test]
fn optional_symbols_use_original_byte_ranges_without_duplicating_text() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let code = "#!/usr/bin/env python3\n# 🦀\ndef hello():\n    pass\n";
    fs::write(root.join("run"), code).unwrap();
    let mut opts = Options {
        symbols: true,
        chunk_bytes: 6,
        ..options()
    };
    let (report, rows) = read_back(root, &opts);
    assert_eq!(report.symbols, 1);
    assert_eq!(report.ast["clean"], 1);
    assert_eq!(combined(&rows), code);
    for b in &rows {
        for i in 0..b.num_rows() {
            if strings(b, "status").value(i) == "symbol" {
                assert_eq!(strings(b, "symbol_name").value(i), "hello");
                assert_eq!(
                    &code[number(b, "byte_start", i) as usize..number(b, "byte_end", i) as usize],
                    "def hello():\n    pass"
                );
            }
        }
    }
    opts.chunk_bytes = 65536;
    opts.batch_bytes = 131072;
    let data = format!("fn start() {{}}\n//{}\nEND", "a".repeat(1_048_576));
    fs::write(root.join("run"), &data).unwrap();
    let (report, rows) = read_back(root, &opts);
    assert_eq!(report.ast["too_large"], 1);
    assert_eq!(combined(&rows), data);
}

#[test]
fn atomic_output_not_ingested_and_walk_respects_scope() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "hidden\n").unwrap();
    fs::write(root.join("hidden"), "ignored").unwrap();
    fs::write(root.join(".env.local"), "protected").unwrap();
    fs::write(root.join("LICENSE"), "visible").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("LICENSE"), root.join("link")).unwrap();
    let mut opts = Options {
        output: root.join("copy.arrow"),
        ..options()
    };
    let (report, rows) = read_back(root, &opts);
    assert_eq!((report.completed, report.skipped), (2, 1));
    assert!(!combined(&rows).contains("ignored"));
    opts.all = true;
    run(root, &opts).unwrap();
    assert!(run(root, &opts).is_err());
    let rows = StreamReader::try_new(File::open(&opts.output).unwrap(), None)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(combined(&rows), "hidden\nvisibleignored");
    assert_eq!(rows.iter().map(RecordBatch::num_rows).sum::<usize>(), 4);
}

#[test]
fn directory_names_are_not_language_or_build_filters() {
    let dir = tempdir().unwrap();
    for name in ["coverage", "wheels", "projects", "output", "private"] {
        let path = dir.path().join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("data.arbitrary"), name).unwrap();
    }
    fs::create_dir(dir.path().join(".leio-code")).unwrap();
    fs::write(
        dir.path().join(".leio-code/config.toml"),
        "exclude_dirs = ['private']\n",
    )
    .unwrap();
    let (report, rows) = read_back(dir.path(), &options());
    assert_eq!(report.completed, 4);
    assert_eq!(combined(&rows), "coverageoutputprojectswheels");
}

#[test]
fn gzip_expansion_limits_and_oversized_symbols_cannot_truncate_plain_text() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("stream.blob");
    let encode = |data: &[u8]| {
        let mut gz = flate2::write::GzEncoder::new(
            File::create(&path).unwrap(),
            flate2::Compression::fast(),
        );
        gz.write_all(data).unwrap();
        gz.finish().unwrap();
    };
    encode("📃 compressed".as_bytes());
    let (report, rows) = read_back(&path, &options());
    assert_eq!(report.completed, 1);
    assert_eq!(combined(&rows), "📃 compressed");
    encode(&vec![b'x'; 1_048_577]);
    let opts = Options {
        batch_bytes: 65536,
        chunk_bytes: 4096,
        ..options()
    };
    let (report, _) = read_back(&path, &opts);
    assert_eq!(report.statuses["limit"], 1);
    let code = format!("fn {}() {{}}", "a".repeat(1024));
    fs::write(&path, &code).unwrap();
    let (report, rows) = read_back(
        &path,
        &Options {
            symbols: true,
            ..options()
        },
    );
    assert_eq!(report.ast["symbol_too_large"], 1);
    assert_eq!(combined(&rows), code);
}

#[test]
fn pdf_operator_boundaries_keep_words_apart_and_single_glyphs_together() {
    let dir = tempdir().unwrap();
    let body = "BT /F1 10 Tf 1 0 0 1 20 100 Tm (hello) Tj (world) Tj 0 -14 Td (A) Tj (B) Tj ET";
    let pdf = format!(
        "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
        2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
        3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R >>\nendobj\n\
        4 0 obj\n<< /Length {} >>\nstream\n{body}\nendstream\nendobj\n%%EOF\n",
        body.len()
    );
    fs::write(dir.path().join("doc.txt"), pdf).unwrap();
    let (report, rows) = read_back(dir.path(), &options());
    assert_eq!(report.completed, 1);
    assert_eq!(combined(&rows), "hello world\nAB\n");
}
