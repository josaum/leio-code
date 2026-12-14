//! Documentation queue. Only the dedicated local editor can append a reviewed
//! paragraph. The read-only WebMCP tools have no write path.
use super::{ObservatoryStore, StoreData, SymbolRow, read_source_window};
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;

const FILE: &str = "SYMBOLS.md";
const HEADER: &str = "# Symbol reference\n";
const LIMIT: u64 = 512 * 1024;

#[derive(Default)]
pub(super) struct Headings {
    words: HashSet<String>,
    scoped: HashSet<String>,
}

fn heading(row: &SymbolRow) -> String {
    format!("`{}` · `{}`", row.qual_name, row.path)
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl Headings {
    fn add(&mut self, title: &str) {
        // A generated heading names exactly one definition. Its path must
        // never cover the rest of the file, or a namesake in another module.
        if title.starts_with('`') && title.contains("` · `") && title.ends_with('`') {
            self.scoped.insert(title.to_owned());
        } else {
            self.words.extend(
                title
                    .split(|c| !word(c))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
    }

    fn read(root: &Path) -> Result<Self> {
        let mut headings = Self::default();
        for article in crate::knowledge::collect_articles(root)?.articles {
            if article.source_path != FILE || article.title != "Symbol reference" {
                headings.add(&article.title);
            }
        }
        Ok(headings)
    }

    fn covers(&self, row: &SymbolRow) -> bool {
        self.scoped.contains(&heading(row)) || self.words.contains(&row.name)
    }
}

fn eligible(row: &SymbolRow) -> bool {
    row.fan_in >= 3
        && row.module != "tests"
        && !row.path.contains("/tests/")
        && !row.name.starts_with("test_")
}

impl ObservatoryStore {
    pub(super) fn documentation_queue(&self, refresh: bool, limit: usize) -> Result<Value> {
        self.wait_ready();
        let mut cache = self.wiki.lock().unwrap_or_else(|e| e.into_inner());
        if refresh || cache.is_none() {
            *cache = Some(Headings::read(&self.repo_root)?);
        }
        let wiki = cache.as_ref().unwrap();
        let d = self.data.read().unwrap_or_else(|e| e.into_inner());
        let mut result = d.fca_insights.clone();
        let open = pending(&d, wiki);
        result["repo"] = json!(self.slug);
        result["undocumented_total"] = json!(open.len());
        result["undocumented_hotspots"] = Value::Array(
            open.into_iter()
                .take(limit)
                .map(|row| row.to_json())
                .collect(),
        );
        Ok(result)
    }

    pub(super) fn document_symbol(&self, body: &Map<String, Value>) -> Result<Value> {
        self.wait_ready();
        let field = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or_default();
        ensure!(
            field("repo") == self.slug && field("root") == self.repo_root.to_string_lossy(),
            "Repository changed. Reopen the documentation queue."
        );
        let mut cache = self.wiki.lock().unwrap_or_else(|e| e.into_inner());
        let row = {
            let data = self.data.read().unwrap_or_else(|e| e.into_inner());
            let idx = data
                .symbols_by_id
                .get(field("id"))
                .ok_or_else(|| anyhow::anyhow!("Unknown symbol."))?;
            data.symbol_rows[*idx].clone()
        };
        ensure!(eligible(&row), "This symbol is outside the queue.");
        let source = read_source_window(&self.repo_root, &row.path, row.line as usize, 6, 24);
        ensure!(
            Some(&source) == body.get("source")
                && source["lines"]
                    .as_array()
                    .is_some_and(|lines| lines.iter().any(|line| line["num"] == row.line
                        && line["text"]
                            .as_str()
                            .is_some_and(|s| s.split(|c| !word(c)).any(|name| name == row.name)))),
            "The source changed or the index is stale. Refresh before saving."
        );
        let entry = entry(&row, field("summary"))?;
        let before = Headings::read(&self.repo_root)?;
        ensure!(
            !before.covers(&row),
            "A matching heading already exists. Recheck the queue."
        );
        *cache = None;
        append(&self.repo_root, &entry)?;
        // A completed write is distinct from successful wiki verification.
        let scanned = Headings::read(&self.repo_root).ok();
        let verified = scanned
            .as_ref()
            .is_some_and(|h| h.scoped.contains(&heading(&row)));
        *cache = scanned;
        Ok(json!({"saved":true,"verified":verified,"file":FILE,"id":row.id,"repo":self.slug}))
    }
}

fn pending<'a>(data: &'a StoreData, wiki: &Headings) -> Vec<&'a SymbolRow> {
    let mut rows: Vec<_> = data
        .symbol_rows
        .iter()
        .filter(|r| eligible(r) && !wiki.covers(r))
        .collect();
    rows.sort_by(|a, b| {
        b.fan_in
            .cmp(&a.fan_in)
            .then_with(|| b.fan_out.cmp(&a.fan_out))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

fn entry(row: &SymbolRow, text: &str) -> Result<String> {
    let text = text.trim();
    ensure!(
        (8..=1200).contains(&text.chars().count())
            && !text.contains(char::is_control)
            && !text.starts_with(['#', '>', '<', '~', '`', '-', '*', '+'])
            && !text.contains(['<', '>']),
        "Write one plain paragraph of 8–1200 characters."
    );
    ensure!(
        row.qual_name.chars().all(|c| word(c) || ".:-".contains(c))
            && row.path.chars().all(|c| word(c) || "./-".contains(c))
            && !row.path.starts_with('/')
            && !row.path.split('/').any(|p| p == ".."),
        "Copy the Markdown for this symbol into your wiki manually."
    );
    Ok(format!(
        "\n## {}\n\n{}\n\n[Source]({}#L{})\n",
        heading(row),
        text,
        row.path,
        row.line
    ))
}

// No caller-supplied path, truncation or replacement. Check the open handle
// and refuse unrelated files, links, and duplicate headings across processes.
fn append(root: &Path, entry: &str) -> Result<()> {
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = options.open(root.join(FILE))?;
    file.try_lock()?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() < LIMIT,
        "Use a separate wiki file for this reference."
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Linked files are not supported.");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Linked files are not supported."
        );
    }
    let mut prior = String::new();
    (&mut file).take(LIMIT).read_to_string(&mut prior)?;
    ensure!(
        prior.is_empty() || prior.starts_with(HEADER),
        "SYMBOLS.md already contains other documentation. Copy this entry instead."
    );
    ensure!(
        !prior.contains(entry.trim_start().lines().next().unwrap()),
        "Already saved. Recheck the queue."
    );
    let prefix = if prior.is_empty() { HEADER } else { "" };
    ensure!(
        prior.len() + prefix.len() + entry.len() <= LIMIT as usize,
        "SYMBOLS.md is full."
    );
    file.write_all(format!("{prefix}{entry}").as_bytes())?;
    file.sync_data()?;
    Ok(())
}

pub(super) fn local_editor(stream: &TcpStream, headers: &BTreeMap<String, String>) -> bool {
    let (Ok(peer), Ok(addr)) = (stream.peer_addr(), stream.local_addr()) else {
        return false;
    };
    let value = |k: &str| headers.get(k).map(String::as_str).unwrap_or_default();
    let host = value("host");
    peer.ip().is_loopback()
        && addr.ip().is_loopback()
        && (host == addr.to_string() || host == format!("localhost:{}", addr.port()))
        && value("origin") == format!("http://{host}")
        && value("content-type") == "application/json"
        && value("x-leio-editor") == "documentation"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn symbol(name: &str, path: &str) -> SymbolRow {
        SymbolRow {
            id: format!("{name}@{path}"),
            name: name.into(),
            qual_name: name.into(),
            kind: "function".into(),
            path: path.into(),
            line: 23,
            language: "rust".into(),
            module: "lib".into(),
            fan_in: 5,
            fan_out: 1,
            callsite_count: 5,
            fca_concept_id: None,
        }
    }

    #[test]
    fn wiki_uses_whole_identifiers_and_scoped_headings() {
        let mut wiki = Headings::default();
        wiki.add("Arena · arena.rs and expr_kind_of");
        let expr = symbol("expr_kind", "lib/arena.rs");
        assert!(!wiki.covers(&expr));
        wiki.add("Escaping HTML with `esc`");
        assert!(wiki.covers(&symbol("esc", "web/app.js")));
        wiki.add(&heading(&expr));
        assert!(wiki.covers(&expr));
        assert!(!wiki.covers(&symbol("expr_kind", "other/arena.rs")));
        assert!(!wiki.covers(&symbol("expr_node", "lib/arena.rs")));
    }

    #[test]
    fn queue_is_ranked_before_paging_and_does_not_count_tests() {
        let mut d = StoreData::default();
        for n in 0..20 {
            let mut row = symbol(&format!("candidate_{n}"), "lib.rs");
            row.fan_in = n;
            d.symbol_rows.push(row);
        }
        d.symbol_rows.push(symbol("test_ignored", "lib.rs"));
        d.symbol_rows.push(symbol("helper", "crate/tests/lib.rs"));
        let mut wiki = Headings::default();
        wiki.add("candidate_18");
        let open = pending(&d, &wiki);
        assert_eq!(open.len(), 16);
        assert_eq!(open[0].fan_in, 19);
        assert_eq!(open[1].fan_in, 17);
    }

    #[test]
    fn read_after_append_matches_real_wiki_parser_and_preserves_prior_sections() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let first = symbol("expr_kind", "src/arena.rs");
        let second = symbol("mk_pi", "src/arena.rs");
        let text = entry(&first, "Returns the expression kind.").unwrap();
        append(root, &text).unwrap();
        assert!(append(root, &text).is_err());
        let h = Headings::read(root).unwrap();
        assert!(h.covers(&first));
        assert!(!h.covers(&second));
        append(
            root,
            &entry(&second, "Builds a dependent function type.").unwrap(),
        )
        .unwrap();
        let h = Headings::read(root).unwrap();
        assert!(h.covers(&first) && h.covers(&second));
        let saved = fs::read_to_string(root.join(FILE)).unwrap();
        assert!(saved.starts_with(&format!("{HEADER}{text}")));
        assert_eq!(saved.matches("## ").count(), 2);
        assert!(saved.contains("[Source](src/arena.rs#L23)"));
    }

    #[test]
    fn protect_existing_documents_and_reject_extra_headings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join(FILE);
        fs::write(&path, "# Personal notes\n").unwrap();
        let row = symbol("esc", "web/app.js");
        assert!(entry(&row, "Text\n## second").is_err());
        assert!(entry(&row, "   ").is_err());
        assert!(entry(&symbol("bad", "../path"), "Bad path.").is_err());
        assert!(append(root, &entry(&row, "Escape HTML.").unwrap()).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "# Personal notes\n");
    }

    #[cfg(unix)]
    #[test]
    fn link_cannot_redirect_the_append() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("elsewhere.md");
        fs::write(&dest, HEADER).unwrap();
        let file = dir.path().join(FILE);
        std::os::unix::fs::symlink(&dest, &file).unwrap();
        assert!(append(dir.path(), "\n## unexpected\n").is_err());
        fs::remove_file(&file).unwrap();
        fs::hard_link(&dest, file).unwrap();
        assert!(append(dir.path(), "\n## unexpected\n").is_err());
        assert_eq!(fs::read_to_string(dest).unwrap(), HEADER);
    }

    #[test]
    fn document_only_the_opened_definition_and_verify_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = ObservatoryStore::new(root.to_owned(), "example".to_owned());
        store.wait_ready();
        let mut row = symbol("esc", "app.js");
        row.line = 1;
        {
            let mut d = store.data.write().unwrap();
            d.symbol_rows = vec![row.clone()];
            d.symbols_by_id.insert(row.id.clone(), 0);
        }
        let path = root.join("app.js");
        let original = "function esc(s) {return String(s);}";
        fs::write(&path, original).unwrap();
        let mut req = json!({"repo":"other", "root":root, "id":row.id,
            "source":read_source_window(root, "app.js", 1, 6, 24),
            "summary":"Converts the input to a string."});
        assert!(store.document_symbol(req.as_object().unwrap()).is_err());
        req["repo"] = json!("example");
        fs::write(&path, "function esc(s) { return 0; }").unwrap();
        assert!(store.document_symbol(req.as_object().unwrap()).is_err());
        assert!(!root.join(FILE).exists());
        fs::write(&path, original).unwrap();
        assert_eq!(
            store.documentation_queue(true, 15).unwrap()["undocumented_total"],
            1
        );
        let saved = store.document_symbol(req.as_object().unwrap()).unwrap();
        assert_eq!(saved["verified"], true);
        assert_eq!(
            store.documentation_queue(false, 15).unwrap()["undocumented_total"],
            0
        );
        assert!(store.document_symbol(req.as_object().unwrap()).is_err());
        fs::remove_file(root.join(FILE)).unwrap();
        assert_eq!(
            store.documentation_queue(true, 15).unwrap()["undocumented_total"],
            1
        );
    }
}
