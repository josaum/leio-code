//! One Arrow batch and at most one pending UTF-8 chunk per active source.
use std::sync::{Arc, LazyLock};

use anyhow::{Result, ensure};
use arrow_array::RecordBatch;
use arrow_array::builder::{ArrayBuilder, StringBuilder, UInt64Builder};
use arrow_schema::{DataType, Field, Schema};
use fast_code_parsers::{
    CodeParser, Declaration, ParseStatus, SourceLanguage, detect_source, ts_language,
};
use serde::Serialize;

use super::Options;

pub(super) static SCHEMA: LazyLock<Arc<Schema>> = LazyLock::new(|| {
    Arc::new(Schema::new(vec![
        Field::new("path", DataType::Utf8, false),
        Field::new("folder", DataType::Utf8, false),
        Field::new("member", DataType::Utf8, false),
        Field::new("format", DataType::Utf8, false),
        Field::new("chunk_index", DataType::UInt64, false),
        Field::new("byte_start", DataType::UInt64, false),
        Field::new("byte_end", DataType::UInt64, false),
        Field::new("text", DataType::Utf8, false),
        Field::new("status", DataType::Utf8, false),
        Field::new("language", DataType::Utf8, false),
        Field::new("symbol_kind", DataType::Utf8, false),
        Field::new("symbol_name", DataType::Utf8, false),
        Field::new("ast_status", DataType::Utf8, false),
    ]))
});

#[derive(Default, Serialize, Debug)]
pub struct Report {
    pub files: u64,
    pub completed: u64,
    pub skipped: u64,
    pub errors: u64,
    pub batches: u64,
    pub rows: u64,
    pub text_bytes: u64,
    pub symbols: u64,
    pub ast: std::collections::BTreeMap<&'static str, u64>,
    pub peak_batch_bytes: usize,
    pub statuses: std::collections::BTreeMap<&'static str, u64>,
}

#[derive(Default)]
struct Columns {
    path: StringBuilder,
    folder: StringBuilder,
    member: StringBuilder,
    format: StringBuilder,
    chunk: UInt64Builder,
    start: UInt64Builder,
    end: UInt64Builder,
    text: StringBuilder,
    status: StringBuilder,
    language: StringBuilder,
    symbol_kind: StringBuilder,
    symbol_name: StringBuilder,
    ast_status: StringBuilder,
}

pub(super) struct Batches<'a> {
    pub options: &'a Options,
    pub report: Report,
    emit: &'a mut dyn FnMut(RecordBatch) -> Result<()>,
    columns: Columns,
    bytes: usize,
    parser: Option<CodeParser>,
}

impl<'a> Batches<'a> {
    pub fn new(options: &'a Options, emit: &'a mut dyn FnMut(RecordBatch) -> Result<()>) -> Self {
        Self {
            options,
            emit,
            report: Report::default(),
            columns: Columns::default(),
            bytes: 0,
            parser: None,
        }
    }

    pub fn flush(&mut self) -> Result<()> {
        let c = &mut self.columns;
        if c.text.is_empty() {
            return Ok(());
        }
        let batch = RecordBatch::try_new(
            SCHEMA.clone(),
            vec![
                Arc::new(c.path.finish()),
                Arc::new(c.folder.finish()),
                Arc::new(c.member.finish()),
                Arc::new(c.format.finish()),
                Arc::new(c.chunk.finish()),
                Arc::new(c.start.finish()),
                Arc::new(c.end.finish()),
                Arc::new(c.text.finish()),
                Arc::new(c.status.finish()),
                Arc::new(c.language.finish()),
                Arc::new(c.symbol_kind.finish()),
                Arc::new(c.symbol_name.finish()),
                Arc::new(c.ast_status.finish()),
            ],
        )?;
        (self.emit)(batch)?;
        self.report.peak_batch_bytes = self.report.peak_batch_bytes.max(self.bytes);
        self.report.batches += 1;
        self.bytes = 0;
        Ok(())
    }

    pub fn source<'b>(
        &'b mut self,
        path: &'b str,
        member: &'b str,
        format: &'static str,
    ) -> Source<'b, 'a> {
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        Source {
            batches: self,
            path,
            folder,
            member,
            format,
            chunk: 0,
            offset: 0,
            pending: String::new(),
            language: None,
            code: None,
            ast_status: "",
        }
    }
}

/// Keep the last chunk until EOF so an error after a successful flush can
/// invalidate earlier rows for this source. A missing terminal is incomplete.
pub(super) struct Source<'b, 'a> {
    batches: &'b mut Batches<'a>,
    path: &'b str,
    folder: &'b str,
    member: &'b str,
    pub format: &'static str,
    chunk: u64,
    offset: u64,
    pending: String,
    language: Option<SourceLanguage>,
    code: Option<String>,
    ast_status: &'static str,
}

impl Source<'_, '_> {
    fn metadata_bytes(&self) -> usize {
        self.path.len()
            + self.folder.len()
            + self.member.len()
            + self.format.len()
            + self.language.map_or("", SourceLanguage::as_str).len()
    }

    pub fn decoded(&mut self, text: &str) -> Result<()> {
        if self.language.is_none() {
            let path = if self.member.is_empty() {
                self.path
            } else {
                self.member
            };
            let lang = detect_source(std::path::Path::new(path), text);
            self.language = Some(lang);
            if self.batches.options.symbols {
                if ts_language(lang).is_some() && lang != SourceLanguage::Razor {
                    self.code = Some(String::new());
                } else {
                    self.ast_status = "unsupported";
                }
            }
        }
        if let Some(code) = &mut self.code {
            if code.len() + text.len() <= self.batches.options.ast_mib * 1_048_576 {
                code.push_str(text);
            } else {
                self.code = None;
                self.ast_status = "too_large";
            }
        }
        self.push(text)
    }

    pub fn push(&mut self, mut text: &str) -> Result<()> {
        let options = self.batches.options;
        // Reserve space for the terminal status in any pending row.
        let limit = options.chunk_bytes.min(
            options
                .batch_bytes
                .saturating_sub(self.metadata_bytes() + 24),
        );
        ensure!(
            limit >= 4,
            "increase --batch-bytes to accommodate source paths"
        );
        while !text.is_empty() {
            let n = text.floor_char_boundary(limit - self.pending.len());
            if n == 0 {
                self.row("chunk", None)?;
                continue;
            }
            self.pending.push_str(&text[..n]);
            text = &text[n..];
        }
        Ok(())
    }

    pub fn line(&mut self, text: &str) -> Result<()> {
        self.push(text)?;
        self.push("\n")
    }

    pub fn finish(mut self, status: &'static str) -> Result<()> {
        let status = if status == "document" {
            if self.offset == 0 && self.pending.is_empty() {
                "no_text"
            } else {
                "ok"
            }
        } else {
            status
        };
        if status != "ok" {
            self.pending.clear();
        }
        if status == "ok"
            && let (Some(code), Some(lang)) = (self.code.take(), self.language)
        {
            let mut parser = self.batches.parser.take().unwrap_or_default();
            let mut omitted = false;
            let parsed = parser.declarations(lang, &code, |symbol| {
                if self.metadata_bytes()
                    + "symbol".len()
                    + symbol.kind.as_str().len()
                    + symbol.name.len()
                    > self.batches.options.batch_bytes
                {
                    omitted = true;
                    return Ok(());
                }
                self.row("symbol", Some(symbol))
            })?;
            self.batches.parser = Some(parser);
            self.ast_status = match parsed {
                _ if omitted => "symbol_too_large",
                ParseStatus::Clean => "clean",
                ParseStatus::Recovered => "recovered",
                ParseStatus::Unsupported => "unsupported",
                ParseStatus::Failed => "failed",
            };
        }
        self.row(status, None)?;
        let report = &mut self.batches.report;
        if !self.ast_status.is_empty() {
            *report.ast.entry(self.ast_status).or_default() += 1;
        }
        *report.statuses.entry(status).or_default() += 1;
        match status {
            "ok" => report.completed += 1,
            "binary" | "no_text" | "protected" | "unsupported" => report.skipped += 1,
            _ => report.errors += 1,
        }
        Ok(())
    }

    fn row(&mut self, status: &'static str, symbol: Option<Declaration<'_>>) -> Result<()> {
        let (start, end, text, kind, name) = if let Some(s) = symbol {
            (
                s.byte_start as u64,
                s.byte_end as u64,
                "",
                s.kind.as_str(),
                s.name,
            )
        } else {
            (
                self.offset,
                self.offset + self.pending.len() as u64,
                self.pending.as_str(),
                "",
                "",
            )
        };
        let bytes = self.metadata_bytes()
            + status.len()
            + text.len()
            + kind.len()
            + name.len()
            + self.ast_status.len();
        let sink = &mut self.batches;
        ensure!(
            bytes <= sink.options.batch_bytes,
            "increase --batch-bytes to accommodate source paths"
        );
        if sink.bytes + bytes > sink.options.batch_bytes {
            sink.flush()?;
        }
        let c = &mut sink.columns;
        c.path.append_value(self.path);
        c.folder.append_value(self.folder);
        c.member.append_value(self.member);
        c.format.append_value(self.format);
        c.chunk.append_value(self.chunk);
        c.start.append_value(start);
        c.end.append_value(end);
        c.text.append_value(text);
        c.status.append_value(status);
        c.language
            .append_value(self.language.map_or("", SourceLanguage::as_str));
        c.symbol_kind.append_value(kind);
        c.symbol_name.append_value(name);
        c.ast_status.append_value(self.ast_status);
        sink.bytes += bytes;
        sink.report.text_bytes += text.len() as u64;
        sink.report.rows += 1;
        if symbol.is_some() {
            sink.report.symbols += 1;
        } else {
            self.chunk += 1;
            self.offset = end;
            self.pending.clear();
        }
        if c.text.len() == sink.options.batch_rows || sink.bytes == sink.options.batch_bytes {
            sink.flush()?;
        }
        Ok(())
    }
}
