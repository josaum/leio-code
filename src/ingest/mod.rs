//! Local, extension-independent repository text ingestion. No index, model or journal.
mod batch;
mod documents;
mod text;

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use arrow_array::RecordBatch;
use arrow_ipc::writer::StreamWriter;
use clap::Args;
use ignore::WalkBuilder;

use crate::config::load_repo_config;
use crate::indexer::{is_deprioritized_by_include_roots, is_linked_git_worktree};
pub use batch::Report;
use batch::{Batches, SCHEMA};

#[derive(Debug, Args)]
pub struct Options {
    /// New Arrow IPC stream file. Omit or use '-' to pipe binary data to stdout.
    #[arg(short, long, default_value = "-")]
    pub output: PathBuf,
    /// Include ignored and generated trees. Still skip VCS, LEIO state, links and known private names.
    #[arg(long)]
    pub all: bool,
    /// Add Tree-sitter declaration rows to the same stream for recognized code.
    #[arg(long)]
    pub symbols: bool,
    /// Per-source UTF-8 input budget for optional ASTs, in MiB. Larger files still stream in full.
    #[arg(long, default_value_t = 8)]
    pub ast_mib: usize,
    /// Maximum rows per batch.
    #[arg(long, default_value_t = 1024)]
    pub batch_rows: usize,
    /// Maximum combined UTF-8 payload per batch, including path and status fields.
    #[arg(long, default_value_t = 1_048_576)]
    pub batch_bytes: usize,
    /// Maximum UTF-8 bytes per row. Does not cap file length.
    #[arg(long, default_value_t = 65_536)]
    pub chunk_bytes: usize,
    /// Per-document input and archive expansion budget in MiB. Plain text has no size cutoff.
    #[arg(long, default_value_t = 128)]
    pub document_mib: u64,
}

impl Options {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=256).contains(&self.ast_mib),
            "--ast-mib must be 1..=256"
        );
        ensure!(
            (1..=4096).contains(&self.batch_rows),
            "--batch-rows must be 1..=4096"
        );
        ensure!(
            (64..=2_097_152).contains(&self.batch_bytes),
            "--batch-bytes must be 64..=2097152"
        );
        ensure!(
            (4..=2_097_152).contains(&self.chunk_bytes),
            "--chunk-bytes must be 4..=2097152"
        );
        ensure!(
            (1..=2048).contains(&self.document_mib),
            "--document-mib must be 1..=2048"
        );
        Ok(())
    }
}

fn protected(path: &Path) -> bool {
    path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        matches!(
            name.as_str(),
            ".git"
                | ".leio-code"
                | ".ssh"
                | ".aws"
                | ".gnupg"
                | ".env"
                | ".netrc"
                | ".npmrc"
                | ".pypirc"
                | "id_ed25519"
                | "id_rsa"
                | "id_ecdsa"
                | "id_dsa"
        ) || name.starts_with(".env.")
    })
}

fn ingest_file(path: &Path, name: &str, batches: &mut Batches<'_>) -> Result<()> {
    let mut open = File::options();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let error = |b: &mut Batches<'_>| b.source(name, "", "unknown").finish("read_error");
    let Ok(file) = open.open(path) else {
        return error(batches);
    };
    let Ok(metadata) = file.metadata() else {
        return error(batches);
    };
    if !metadata.is_file() {
        return error(batches);
    }
    let mut reader = BufReader::with_capacity(text::BUFFER, file);
    let Ok(header) = reader.fill_buf() else {
        return error(batches);
    };
    if let Some(kind) = documents::detect(header) {
        return documents::read(reader, metadata.len(), kind, name, batches);
    }
    text::read(reader, batches.source(name, "", "utf8"))
}

/// Emit owned, immediately consumable batches. Backpressure and failures from
/// the consumer propagate synchronously. A file or a directory is accepted.
pub fn stream(
    root: &Path,
    options: &Options,
    emit: impl FnMut(RecordBatch) -> Result<()>,
) -> Result<Report> {
    walk(root, options, None, emit)
}

fn walk(
    root: &Path,
    options: &Options,
    exclude: Option<&Path>,
    mut emit: impl FnMut(RecordBatch) -> Result<()>,
) -> Result<Report> {
    options.validate()?;
    let meta = root.symlink_metadata()?;
    ensure!(
        meta.is_dir() || meta.is_file(),
        "expected a directory or regular file"
    );
    let root = root.canonicalize()?;
    let base = if meta.is_file() {
        root.parent().context("missing parent")?
    } else {
        &root
    };
    let config = load_repo_config(base).unwrap_or_default();
    let include = config
        .include_roots
        .as_ref()
        .filter(|items| !options.all && !items.is_empty())
        .map(|items| items.iter().cloned().collect());
    // Index defaults also hide source directories named coverage, wheels, etc.
    // Only explicit user exclusions and ignore rules narrow the text walk.
    let excluded = config
        .exclude_dirs
        .filter(|_| !options.all)
        .unwrap_or_default();
    let mut walker = WalkBuilder::new(&root);
    walker
        .standard_filters(!options.all)
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .skip_stdout(true)
        .sort_by_file_path(Path::cmp)
        .filter_entry(move |entry| {
            if entry.depth() == 0 || !entry.file_type().is_some_and(|t| t.is_dir()) {
                return true;
            }
            !protected(Path::new(entry.file_name()))
                && !excluded.iter().any(|s| entry.file_name() == s.as_str())
                && !is_linked_git_worktree(entry.path())
        });
    let mut batches = Batches::new(options, &mut emit);
    for entry in walker.build() {
        let entry = entry?;
        let path = entry.path();
        if Some(path) == exclude
            || !entry.file_type().is_some_and(|t| t.is_file())
            || (!meta.is_file() && is_deprioritized_by_include_roots(base, path, include.as_ref()))
        {
            continue;
        }
        let relative = path.strip_prefix(base)?;
        let Some(name) = relative.to_str() else {
            batches.report.files += 1;
            batches
                .source(&relative.to_string_lossy(), "", "unknown")
                .finish("invalid_path")?;
            continue;
        };
        #[cfg(windows)]
        let name = &name.replace('\\', "/");
        batches.report.files += 1;
        if protected(relative) {
            batches.source(name, "", "unknown").finish("protected")?;
        } else {
            ingest_file(path, name, &mut batches)?;
        }
    }
    batches.flush()?;
    Ok(batches.report)
}

fn write_ipc(
    root: &Path,
    options: &Options,
    exclude: Option<&Path>,
    out: impl Write,
) -> Result<Report> {
    let mut writer = StreamWriter::try_new_buffered(out, &SCHEMA)?;
    writer.flush()?;
    let report = walk(root, options, exclude, |batch| {
        writer.write(&batch)?;
        writer.flush()?;
        Ok(())
    })?;
    writer.finish()?;
    writer.flush()?;
    Ok(report)
}

/// CLI entry point. Report counts only, never paths or extracted text.
pub fn run(root: &Path, options: &Options) -> Result<()> {
    options.validate()?;
    let started = std::time::Instant::now();
    let report = if options.output == Path::new("-") {
        let stdout = io::stdout();
        ensure!(
            !stdout.is_terminal(),
            "pipe the Arrow stream or specify --output FILE"
        );
        write_ipc(root, options, None, stdout.lock())?
    } else {
        let path = &options.output;
        ensure!(!path.try_exists()?, "output already exists");
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        let temp = fs::canonicalize(file.path())?;
        let report = write_ipc(root, options, Some(&temp), file.as_file_mut())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path)?;
        report
    };
    let mut json = serde_json::to_value(&report)?;
    json["elapsed_ms"] = (started.elapsed().as_secs_f64() * 1000.0).into();
    eprintln!("{json}");
    Ok(())
}

#[cfg(test)]
mod tests;
