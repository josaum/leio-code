//! File-aligned code views, sparse postings and directed message relations.
use super::shape;
use super::{BUCKETS, Bag, Data, Edge, FILE_LIMIT, RELATIONS, VIEWS, WORD_LIMIT};
use crate::code_graph::file_links::{FileLinks, Link};
use crate::model::{FileRecord, RepoIndex, SourceLanguage};
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Component, Path};

pub const SOURCE_BYTES: usize = 32 * 1024;
pub const MAX_QUERY: usize = 256;
const NONE: u32 = u32::MAX;
pub(super) const MAX_POSTINGS: usize = 3_000_000;

const MAX_GRAPH_BYTES: usize = 256 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

pub struct Vocabulary {
    pub names: Vec<String>,
    pub bucket_ids: BTreeMap<u32, u32>,
    pub idf: Vec<f32>,
    pub postings: Vec<Vec<(u32, u8)>>,
}
pub struct Corpus {
    pub files: Vec<usize>,
    pub vocab: Vocabulary,
    pub data: Data,
    pub shape_files: usize,
    pub known: Vec<u32>,
    pub held: Vec<u32>,
}

fn program(language: SourceLanguage) -> bool {
    !matches!(
        language,
        SourceLanguage::Env
            | SourceLanguage::Text
            | SourceLanguage::Yaml
            | SourceLanguage::Json
            | SourceLanguage::Toml
            | SourceLanguage::NpmScript
            | SourceLanguage::Rdf
    )
}

// Stable ordinals let an unchanged program model survive unrelated edits
// to text, data, and configuration files that move the index's row IDs.
pub(super) fn program_indices(index: &RepoIndex) -> Vec<usize> {
    let mut order: Vec<_> = (0..index.files.len())
        .filter(|&i| program(index.files[i].language))
        .collect();
    order.sort_unstable_by_key(|&i| &index.files[i].path);
    order
}

fn put(out: &mut Vec<String>, token: &[u8]) {
    if !(3..=64).contains(&token.len()) || !token[0].is_ascii_alphabetic() {
        return;
    }
    let word = std::str::from_utf8(token)
        .expect("identifier is ASCII")
        .to_ascii_lowercase();
    if !matches!(
        word.as_str(),
        "the"
            | "you"
            | "use"
            | "add"
            | "make"
            | "set"
            | "fix"
            | "that"
            | "change"
            | "changes"
            | "from"
            | "remove"
            | "test"
            | "tests"
            | "now"
            | "this"
            | "for"
            | "and"
            | "any"
            | "can"
            | "does"
            | "more"
            | "all"
            | "should"
            | "have"
            | "new"
            | "with"
            | "only"
            | "just"
            | "out"
            | "not"
            | "into"
            | "don"
            | "when"
            | "allow"
            | "update"
            | "support"
            | "used"
            | "using"
            | "feat"
            | "refactor"
            | "case"
            | "instead"
            | "need"
            | "avoid"
            | "file"
            | "function"
            | "issue"
            | "via"
            | "some"
            | "check"
            | "show"
            | "return"
            | "before"
            | "after"
            | "let"
            | "added"
            | "skip"
            | "wrong"
            | "correct"
            | "how"
            | "without"
            | "doc"
            | "docs"
            | "readme"
            | "include"
            | "than"
            | "get"
    ) {
        out.push(word);
    }
}

pub fn tokens(source: &[u8], max: usize) -> Vec<String> {
    let mut out = vec![];
    for token in source.split(|b| !b.is_ascii_alphanumeric() && *b != b'_') {
        if token.is_empty() {
            continue;
        }
        if token.contains(&b'_') {
            put(&mut out, token);
        }
        for word in token.split(|&b| b == b'_') {
            let mut start = 0;
            for i in 1..word.len() {
                let split = word[i].is_ascii_uppercase()
                    && (word[i - 1].is_ascii_lowercase()
                        || (i >= 3
                            && word[i - 1].is_ascii_uppercase()
                            && word.get(i + 1).is_some_and(u8::is_ascii_lowercase)
                            && word.get(i + 2).is_some_and(u8::is_ascii_lowercase)));
                if split {
                    put(&mut out, &word[start..i]);
                    start = i;
                }
            }
            put(&mut out, &word[start..]);
            if out.len() >= max {
                out.truncate(max);
                return out;
            }
        }
    }
    out
}

fn read_source(root: &Path, file: &FileRecord) -> Result<Vec<u8>> {
    let rel = Path::new(&file.path);
    ensure!(
        rel.components().all(|p| matches!(p, Component::Normal(_))),
        "non-relative code path"
    );
    let path = root.join(rel);
    let path = path.canonicalize()?;
    ensure!(path.starts_with(root), "source is outside the checkout");
    ensure!(
        file.bytes <= MAX_FILE_BYTES && path.is_file(),
        "unsupported source file"
    );
    let source = std::fs::File::open(&path)?;
    let metadata = source.metadata()?;
    let ms = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i128;
    ensure!(
        metadata.is_file() && metadata.len() == file.bytes as u64 && ms == file.modified_unix_ms,
        "source changed since indexing: {}",
        file.path
    );
    let mut buf = Vec::with_capacity(file.bytes);
    (&source)
        .take(file.bytes as u64 + 1)
        .read_to_end(&mut buf)?;
    ensure!(
        buf.len() == file.bytes && source.metadata()?.modified()? == metadata.modified()?,
        "source changed during read"
    );
    Ok(buf)
}

fn structure(file: &FileRecord) -> Vec<String> {
    let mut result = tokens(file.path.as_bytes(), 32);
    for s in file.symbols.iter().take(128) {
        result.extend(tokens(s.name.as_bytes(), 16));
    }
    result
}

pub(super) const MAX_PAIRS: usize = FILE_LIMIT * RELATIONS * 32;
struct Adjacency {
    rows: Vec<Vec<Edge>>,
    known: Vec<u32>,
    held: Vec<u32>,
}

fn adjacency(ids: &[usize], graph: FileLinks<'_>, split: Option<u64>) -> Result<Adjacency> {
    let ordinal: HashMap<_, _> = ids
        .iter()
        .copied()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    let mut relations = vec![BTreeSet::new(); ids.len()];
    // Keep every known pair for exclusion in related-file retrieval, even
    // when high-degree vertices are sampled down for message passing.
    let mut known = BTreeSet::<u32>::new();
    for (src, dst, relation) in graph.finish() {
        let kind: u8 = match relation {
            Link::Import => 0,
            Link::Call => 2,
        };
        if let (Some(&i), Some(&j)) = (ordinal.get(&src), ordinal.get(&dst))
            && i != j
        {
            known.insert(((i.min(j) as u32) << 16) | (i.max(j) as u32));
            ensure!(
                known.len() <= MAX_PAIRS,
                "too many file pairs for local encoder"
            );
            relations[i].insert((kind, j));
            relations[j].insert((kind + 1, i));
        }
    }
    let mut held = Vec::new();
    if let Some(seed) = split {
        held.extend(known.iter().copied());
        super::loss::Random(seed).shuffle(&mut held);
        held.truncate(held.len() / 5);
        for key in &held {
            known.remove(key);
        }
        // Mask the complete pair, including inverse relations, before
        // computing degrees and selecting the neighbors for each type.
        for (i, edges) in relations.iter_mut().enumerate() {
            edges
                .retain(|&(_, j)| known.contains(&(((i.min(j) as u32) << 16) | (i.max(j) as u32))));
        }
    }
    let mut degrees = vec![[0usize; RELATIONS]; ids.len()];
    for (i, edges) in relations.iter().enumerate() {
        for &(r, _) in edges {
            degrees[i][r as usize] += 1;
        }
    }
    let rows = relations
        .into_iter()
        .enumerate()
        .map(|(i, edges)| {
            let mut row = vec![];
            for r in 0..RELATIONS {
                let mut list: Vec<_> = edges
                    .iter()
                    .filter(|&&(k, _)| usize::from(k) == r)
                    .map(|&(_, j)| j)
                    .collect();
                list.sort_unstable_by_key(|&j| (degrees[j][r ^ 1], j));
                let off = row.len();
                let mut sum = 0.;
                for j in list.into_iter().take(32) {
                    let x = 1. / ((degrees[i][r] * degrees[j][r ^ 1]) as f32).sqrt();
                    row.push((j as u32, r as u8, x));
                    sum += x;
                }
                for (_, _, x) in &mut row[off..] {
                    *x /= sum.max(1.);
                }
            }
            row
        })
        .collect();
    Ok(Adjacency {
        rows,
        known: known.into_iter().collect(),
        held,
    })
}

pub fn bucket(a: u32, b: u32) -> u32 {
    // Column 0 in HYP-015 is reserved for padding.
    ((a + 1).wrapping_mul(1_000_003) ^ (b + 1).wrapping_mul(2_654_435_761)) & (BUCKETS as u32 - 1)
}

fn counts(words: &[u32], columns: &mut BTreeMap<u32, u32>, n: u32) -> Vec<(u32, u16)> {
    let mut tf = BTreeMap::<u32, u16>::new();
    for &x in words {
        *tf.entry(x).or_default() += 1;
    }
    for w in words.windows(2) {
        let next = n + columns.len() as u32;
        let x = columns.entry(bucket(w[0], w[1])).or_insert(next);
        *tf.entry(*x).or_default() += 1;
    }
    tf.into_iter().collect()
}

/// Same IDF for every view of a given snapshot. Sublinear TF is transformed
/// with the Hellinger map. Keep high-information words even in generated code.
fn weigh(row: Vec<(u32, u16)>, idf: &[f32], terms: u32, cap: usize) -> Bag {
    let mut out = vec![];
    for bigram in [false, true] {
        let mut choices: Vec<_> = row
            .iter()
            .filter(|(i, _)| (*i >= terms) == bigram)
            .map(|&(id, c)| (id, (f32::from(c).ln_1p() * idf[id as usize]).sqrt()))
            .collect();
        choices.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        out.extend(choices.into_iter().take(cap));
    }
    out.sort_unstable_by_key(|x| x.0);
    out
}

pub fn corpus(index: &RepoIndex, root: &Path, split: Option<u64>) -> Result<Corpus> {
    extract(index, root, split)?.finish()
}

/// Everything upstream of TF-IDF, both teachers and the student. Word
/// IDs are assigned in encounter order, so a one-to-one token rename
/// can change the lookup table without changing any numerical input.
pub(super) struct Inputs {
    pub files: Vec<usize>,
    pub names: Vec<String>,
    raw: Vec<(Vec<u32>, Vec<u32>)>,
    shapes: Vec<shape::Counts>,
    postings: Vec<Vec<(u32, u8)>>,
    graph: Adjacency,
}

pub(super) fn extract(index: &RepoIndex, root: &Path, split: Option<u64>) -> Result<Inputs> {
    let root = root.canonicalize()?;
    ensure!(
        root == Path::new(&index.root).canonicalize()?,
        "index belongs to another repository"
    );
    let mut files = vec![];
    let mut dictionary = HashMap::<String, u32>::new();
    let mut postings: Vec<Vec<(u32, u8)>> = vec![];
    let mut raw = vec![];
    let mut projector = shape::Projector::default();
    let mut shapes = Vec::new();
    let order = program_indices(index);
    ensure!(
        order.len() <= FILE_LIMIT,
        "too many code files for local encoder"
    );
    let graph_bytes = order.iter().fold(0usize, |total, &i| {
        total.saturating_add(index.files[i].bytes)
    });
    ensure!(
        graph_bytes <= MAX_GRAPH_BYTES,
        "program sources exceed the local graph budget"
    );
    let mut graph = FileLinks::new(index, &root);
    let mut posting_count = 0;
    for k in order {
        let f = &index.files[k];
        let source = read_source(&root, f).with_context(|| format!("reading {}", f.path))?;
        let bytes = &source[..source.len().min(SOURCE_BYTES)];
        if bytes.contains(&0) {
            continue;
        }
        let shape = match std::str::from_utf8(&source) {
            Ok(text) if f.language != SourceLanguage::Make => {
                if source.len() <= SOURCE_BYTES {
                    projector.project(f.language, text, |tree, src| graph.observe(k, src, tree))?
                } else {
                    graph.observe(k, text, None)?;
                    projector.counts(f.language, bytes)
                }
            }
            _ => projector.counts(f.language, bytes),
        };
        let mut body = tokens(bytes, 4096);
        let mut names = structure(f);
        if body.is_empty() {
            body.clone_from(&names);
        }
        if names.is_empty() {
            names = body.iter().take(16).cloned().collect();
        }
        if body.is_empty() {
            continue;
        }
        let mut ids = |words: Vec<String>| {
            words
                .into_iter()
                .map(|word| {
                    let next = dictionary.len() as u32;
                    *dictionary.entry(word).or_insert(next)
                })
                .collect::<Vec<u32>>()
        };
        let text = ids(body);
        let symbols = ids(names);
        ensure!(
            dictionary.len() <= WORD_LIMIT,
            "code vocabulary exceeds {WORD_LIMIT} terms"
        );
        postings.resize_with(dictionary.len(), Vec::new);
        let mut tf = BTreeMap::<u32, u8>::new();
        for &i in &text {
            let c = tf.entry(i).or_default();
            *c = (*c + 1).min(16);
        }
        posting_count += tf.len();
        ensure!(
            posting_count <= MAX_POSTINGS,
            "local code posting limit exceeded"
        );
        for (i, c) in tf {
            postings[i as usize].push((files.len() as u32, c));
        }
        shapes.push(shape);
        files.push(k);
        raw.push((text, symbols));
    }
    // Reserve shape IDs last so that ordinary unigram IDs are unchanged
    // across the matched text-only and structural controls.
    let offset = dictionary.len();
    ensure!(
        offset + shape::COUNT <= WORD_LIMIT,
        "structural vocabulary limit exceeded"
    );
    for i in 0..shape::COUNT {
        dictionary.insert(format!("#shape{i}"), (offset + i) as u32);
    }
    let words = dictionary.len();
    postings.resize_with(words, Vec::new);
    let mut names = vec![String::new(); words];
    for (w, i) in dictionary {
        names[i as usize] = w;
    }
    ensure!(
        files.len() >= 2,
        "code encoder requires at least two nonempty program files"
    );
    let graph = adjacency(&files, graph, split)?;
    Ok(Inputs {
        files,
        names,
        raw,
        shapes,
        postings,
        graph,
    })
}

impl Inputs {
    /// This digest deliberately excludes spelling. The same ordered token
    /// streams determine all term counts, postings, crops and bigram IDs.
    /// Include even links not sampled for training, used to filter neighbors.
    pub fn digest(&self, index: &RepoIndex) -> ring::digest::Digest {
        let mut h = super::Sha256::new(&super::SHA256);
        h.update(b"leio/encoder-inputs/1");
        h.update(&index.version.to_le_bytes());
        h.update(index.root.as_bytes());
        super::hash_config(&mut h, index);
        for i in program_indices(index) {
            h.update(&[0xff]);
            h.update(index.files[i].path.as_bytes());
            h.update(&[0]);
            h.update(index.files[i].language.as_str().as_bytes());
        }
        h.update(&(self.names.len() as u64).to_le_bytes());
        h.update(&(self.files.len() as u64).to_le_bytes());
        let mut row = Vec::new();
        for (i, &file) in self.files.iter().enumerate() {
            h.update(index.files[file].path.as_bytes());
            h.update(&[0]);
            row.clear();
            for stream in [&self.raw[i].0, &self.raw[i].1] {
                row.extend_from_slice(&(stream.len() as u64).to_le_bytes());
                for id in stream {
                    row.extend_from_slice(&id.to_le_bytes());
                }
            }
            for count in self.shapes[i] {
                row.extend_from_slice(&count.to_le_bytes());
            }
            let edges = &self.graph.rows[i];
            row.extend_from_slice(&(edges.len() as u64).to_le_bytes());
            for &(target, relation, weight) in edges {
                row.extend_from_slice(&target.to_le_bytes());
                row.push(relation);
                row.extend_from_slice(&weight.to_le_bytes());
            }
            h.update(&row);
        }
        for pair in &self.graph.known {
            h.update(&pair.to_le_bytes());
        }
        h.finish()
    }

    pub fn finish(self) -> Result<Corpus> {
        let Self {
            files,
            names,
            raw,
            shapes,
            postings,
            graph,
        } = self;
        let words = names.len();
        let offset = words - shape::COUNT;
        let mut bucket_ids = BTreeMap::new();
        let mut rows = Vec::with_capacity(files.len() * VIEWS);
        let mut df = vec![0usize; words + BUCKETS];
        for (text, syms) in raw {
            let mut push = |ids: &[u32]| {
                let counts = counts(ids, &mut bucket_ids, words as u32);
                for &(j, _) in &counts {
                    df[j as usize] += 1;
                }
                rows.push(counts);
            };
            push(&text);
            push(&syms);
            for j in 0..3 {
                let local = &text[j * text.len() / 3..(j + 1) * text.len() / 3];
                push(if local.is_empty() { &text } else { local });
            }
        }
        df.truncate(words + bucket_ids.len());
        let idf: Vec<_> = df
            .iter()
            .map(|&n| 1. + ((rows.len() + 1) as f32 / (n + 1) as f32).ln())
            .collect();
        let mut views: Vec<Bag> = rows
            .into_iter()
            .enumerate()
            .map(|(i, row)| {
                weigh(
                    row,
                    &idf,
                    words as u32,
                    if i % VIEWS == 0 { 192 } else { 64 },
                )
            })
            .collect();
        let shape_files = shapes.iter().filter(|h| h.iter().any(|&c| c > 0)).count();
        for (block, hist) in views.as_chunks_mut::<VIEWS>().0.iter_mut().zip(shapes) {
            let norm = block[1]
                .iter()
                .filter(|(i, _)| (*i as usize) < offset)
                .map(|(_, v)| v * v)
                .sum::<f32>()
                .sqrt();
            let total = hist
                .iter()
                .map(|&n| f32::from(n).ln_1p())
                .sum::<f32>()
                .sqrt();
            if total > 0. {
                for (i, n) in hist.iter().enumerate() {
                    if *n > 0 {
                        block[1].push((
                            (offset + i) as u32,
                            0.35 * norm * f32::from(*n).ln_1p().sqrt() / total,
                        ));
                    }
                }
                block[1].sort_unstable_by_key(|x| x.0);
            }
        }
        let Adjacency {
            rows: edges,
            known,
            held,
        } = graph;
        let data = Data {
            words,
            columns: idf.len(),
            views,
            edges,
        };
        data.validate()?;
        Ok(Corpus {
            files,
            known,
            held,
            shape_files,
            vocab: Vocabulary {
                names,
                bucket_ids,
                idf,
                postings,
            },
            data,
        })
    }
}

pub fn query_bag(ids: &[u32], idf: &[f32], buckets: &[(u32, u32)]) -> Bag {
    let mut tf = BTreeMap::<u32, usize>::new();
    for &x in ids.iter().filter(|&&x| x != NONE) {
        *tf.entry(x).or_default() += 1;
    }
    if !buckets.is_empty() {
        for w in ids.windows(2) {
            if w[0] != NONE
                && w[1] != NONE
                && let Ok(pos) = buckets.binary_search_by_key(&bucket(w[0], w[1]), |p| p.0)
            {
                let x = buckets[pos].1;
                *tf.entry(x).or_default() += 1;
            }
        }
    }
    let mut out: Bag = tf
        .into_iter()
        .map(|(id, c)| (id, ((c as f32).ln_1p() * idf[id as usize]).sqrt()))
        .collect();
    let inv = 1. / out.iter().map(|x| x.1 * x.1).sum::<f32>().sqrt().max(1e-8);
    for (_, x) in &mut out {
        *x *= inv;
    }
    out
}
