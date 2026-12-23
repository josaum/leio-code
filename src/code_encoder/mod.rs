//! Repository-local LeJEPA. Train on five aligned views of indexed program
//! files and directed call/import relations. Distill once, then embed queries
//! without reading source or using a network model. Different fitted spaces
//! have independent coordinate systems. Never compare their raw coordinates.
mod archive;
mod audit;
mod cache;
mod data;
mod distill;
mod features;
mod learn;
mod loss;
mod shape;

use crate::{code_graph as graph, indexer, model::RepoIndex};
use anyhow::{Result, ensure};
pub use audit::{Audit, Metrics, audit};
use data::{BUCKETS, Bag, Edge, FILE_LIMIT, RELATIONS, VIEWS, WORD_LIMIT, normalize};
pub use data::{Data, TrainingSet, Vector, WIDTH};
use ring::digest::{Context as Sha256, SHA256};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The B1 student uses unigrams, B3 adds hashed bigrams and a GELU head.
#[derive(Debug, Copy, Clone, Serialize, Deserialize, clap::ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Student {
    B1,
    B3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub version: u32,
    pub width: usize,
    pub seed: u64,
    pub student: Student,
    pub epochs: usize,
    pub lambda: f64,
    pub fingerprint: String,
    pub graph_version: u32,
    pub query_cache_version: u32,
    pub files: usize,
    pub shape_files: usize,
    pub edges: [usize; RELATIONS],
    pub words: usize,
    pub columns: usize,
    pub postings: usize,
    pub active_weights: usize,
    pub known_pairs: usize,
    pub relation_loss_before: [f64; 2],
    pub relation_loss_after: [f64; 2],
    pub loss_before: [f64; 2],
    pub loss_after: [f64; 2],
    pub gate_means: [f32; RELATIONS],
    pub relation_gate_means: [f32; RELATIONS],
}

fn fingerprint(index: &RepoIndex) -> String {
    let mut digest = Sha256::new(&SHA256);
    // Keep the wire format stable, but invalidate older student fits.
    digest.update(b"file-links/centered-b3/1");
    digest.update(&index.version.to_le_bytes());
    digest.update(index.root.as_bytes());
    for i in features::program_indices(index) {
        let file = &index.files[i];
        digest.update(&[0xff]);
        digest.update(file.path.as_bytes());
        digest.update(&[0]);
        digest.update(file.language.as_str().as_bytes());
        digest.update(&(file.bytes as u64).to_le_bytes());
        digest.update(&file.modified_unix_ms.to_le_bytes());
        for s in file.symbols.iter().take(128) {
            digest.update(&[0]);
            digest.update(s.kind.as_str().as_bytes());
            digest.update(&[0]);
            digest.update(s.name.as_bytes());
        }
    }
    hash_config(&mut digest, index);
    archive::hex_id(digest.finish().as_ref())
}

fn hash_config(digest: &mut Sha256, index: &RepoIndex) {
    // Import resolution also uses crate names, tsconfig aliases and
    // one level of extends. Ordinary documents do not invalidate a fit.
    let tsconfig = index
        .files
        .iter()
        .any(|file| Path::new(&file.path).ends_with("tsconfig.json"));
    for file in index.files.iter().filter(|file| {
        file.path.ends_with("Cargo.toml") || (tsconfig && file.path.ends_with(".json"))
    }) {
        digest.update(&[0xfe]);
        digest.update(file.path.as_bytes());
        digest.update(&(file.bytes as u64).to_le_bytes());
        digest.update(&file.modified_unix_ms.to_le_bytes());
    }
}

#[derive(Debug)]
struct StaleModel(u64, Student);
impl std::fmt::Display for StaleModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stale code encoder, refresh with `leio-code encoder fit`")
    }
}
impl std::error::Error for StaleModel {}

impl Metadata {
    fn validate(&self, index: &RepoIndex) -> Result<()> {
        ensure!(
            self.version == 1
                && self.width == WIDTH
                && self.graph_version == graph::CODE_GRAPH_VERSION
                && self.query_cache_version == graph::QUERY_CACHE_VERSION
                && self.epochs == learn::EPOCHS
                && self.lambda == learn::LAMBDA,
            "unsupported code encoder revision"
        );
        ensure!(
            self.shape_files <= self.files
                && self.edges.iter().all(|&x| x <= FILE_LIMIT * 32)
                && self
                    .loss_before
                    .iter()
                    .chain(&self.loss_after)
                    .chain(&self.relation_loss_before)
                    .chain(&self.relation_loss_after)
                    .all(|&v| v.is_finite() && v >= 0.)
                && self
                    .gate_means
                    .iter()
                    .chain(&self.relation_gate_means)
                    .all(|x| x.is_finite()),
            "invalid training summary"
        );
        ensure!(
            self.fingerprint == fingerprint(index),
            StaleModel(self.seed, self.student)
        );
        Ok(())
    }
}

pub fn model_path(root: &Path) -> PathBuf {
    indexer::state_dir(root)
        .join("exports")
        .join("code-encoder-v1")
        .join("model.bin")
}

fn check_root(index: &RepoIndex, root: &Path) -> Result<()> {
    ensure!(
        root.canonicalize()? == Path::new(&index.root).canonicalize()?,
        "model index belongs to a different root"
    );
    Ok(())
}

impl TrainingSet {
    /// Build numeric views in sorted program path order. Paths, labels,
    /// queries, token strings and the lookup vocabulary stay on the host.
    /// Numeric representations of source still require access controls.
    pub fn from_index(index: &RepoIndex, root: &Path) -> Result<Self> {
        let data = features::corpus(index, root, None)?.data;
        Ok(Self { format: 1, data })
    }

    /// Train file vectors without the original checkout. Row IDs refer to
    /// the numeric input, never to a different repository's fitted space.
    pub fn train(&self, seed: u64) -> Result<FileVectors> {
        self.validate()?;
        let unigrams = self.data.bags(false);
        let fit = |role| centroids(&learn::train(&self.data, &unigrams, seed, role)?);
        Ok(FileVectors {
            retrieval: fit(learn::Role::Retrieval)?,
            relations: fit(learn::Role::Relations)?,
        })
    }
}

/// The two arrays have one unit vector per input file and separate bases.
pub struct FileVectors {
    pub retrieval: Vec<Vector>,
    pub relations: Vec<Vector>,
}

fn centroids(fit: &learn::Fit) -> Result<Vec<Vector>> {
    fit.embeddings
        .iter()
        .map(|v| {
            let mut z = std::array::from_fn(|j| (v[0][j] + v[1][j]) * 0.5);
            ensure!(normalize(&mut z), "degenerate file centroid");
            Ok(z)
        })
        .collect()
}

fn gate_means(fit: &learn::Fit) -> [f32; RELATIONS] {
    fit.gates.map(|w| w.iter().sum::<f32>() / WIDTH as f32)
}

fn token_table(names: &[String]) -> Result<Vec<(archive::Key, u32)>> {
    let mut tokens: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| (archive::key(name), i as u32))
        .collect();
    tokens.sort_unstable();
    ensure!(
        tokens.windows(2).all(|x| x[0].0 != x[1].0),
        "ambiguous token fingerprint"
    );
    Ok(tokens)
}

fn build(
    index: &RepoIndex,
    corpus: features::Corpus,
    seed: u64,
    student: Student,
) -> Result<archive::Model> {
    let features::Corpus {
        files,
        known,
        shape_files,
        data,
        vocab,
        ..
    } = corpus;
    let unigrams = data.bags(false);
    // The two tasks have different neighborhood requirements. Do not
    // expose a text query vector in the link-prediction coordinate system.
    let relations = || -> Result<_> {
        let link = learn::train(&data, &unigrams, seed, learn::Role::Relations)?;
        Ok((centroids(&link)?, gate_means(&link), link.start, link.end))
    };
    let retrieval = || learn::train(&data, &unigrams, seed, learn::Role::Retrieval);
    // Each teacher owns its RNG and updates. Share the immutable sparse
    // inputs, never the reduction order. Bound the second teacher's dense
    // buffers (table, gradient, two moments, views and center gradients).
    let vectors = 4 * data.words + (2 * VIEWS + 2) * files.len();
    let parallel = vectors * size_of::<Vector>() <= 64 * 1024 * 1024
        && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1);
    let (link, fit) = std::thread::scope(|scope| -> Result<_> {
        if parallel && let Ok(job) = std::thread::Builder::new().spawn_scoped(scope, relations) {
            let fit = retrieval();
            let link = job
                .join()
                .map_err(|_| anyhow::anyhow!("relation trainer panicked"))?;
            Ok((link?, fit?))
        } else {
            Ok((relations()?, retrieval()?))
        }
    })?;
    let (related, relation_gate_means, relation_loss_before, relation_loss_after) = link;
    let centers = centroids(&fit)?;
    let target = fit.embeddings.as_flattened();
    let (bags, columns, buckets) = match student {
        Student::B1 => (unigrams, data.words, vec![]),
        Student::B3 => (
            data.bags(true),
            data.columns,
            vocab.bucket_ids.into_iter().collect(),
        ),
    };
    let table = distill::ridge(&bags, target, columns)?;
    let head = if student == Student::B3 {
        Some(distill::Head::fit(&bags, &table, target)?)
    } else {
        None
    };
    // Zero coefficients are common after bounded TF-IDF selection. Preserve
    // their IDF for normalization but omit the zero vectors from the table.
    let weights = archive::Weights::pack(&table);
    let tokens = token_table(&vocab.names)?;
    let mut postings = vec![];
    let mut offsets = vec![0];
    for row in vocab.postings {
        postings.extend(row.into_iter().map(|(id, c)| (id << 5) | u32::from(c)));
        offsets.push(postings.len());
    }
    let mut idf = vocab.idf;
    idf.truncate(columns);
    let mut edges = [0; RELATIONS];
    for &(_, r, _) in data.edges.iter().flatten() {
        edges[r as usize] += 1;
    }
    let meta = Metadata {
        version: 1,
        width: WIDTH,
        seed,
        student,
        epochs: learn::EPOCHS,
        lambda: learn::LAMBDA,
        fingerprint: fingerprint(index),
        graph_version: graph::CODE_GRAPH_VERSION,
        query_cache_version: graph::QUERY_CACHE_VERSION,
        files: files.len(),
        shape_files,
        edges,
        words: data.words,
        columns,
        postings: postings.len(),
        active_weights: weights.len(),
        known_pairs: known.len(),
        relation_loss_before,
        relation_loss_after,
        relation_gate_means,
        loss_before: fit.start,
        loss_after: fit.end,
        gate_means: gate_means(&fit),
    };
    Ok(archive::Model {
        meta,
        files,
        centers,
        related,
        known,
        tokens,
        idf,
        buckets,
        offsets,
        postings,
        weights,
        head,
    })
}

#[derive(Serialize)]
pub struct FitReport {
    pub model_id: String,
    pub model: Metadata,
    pub bytes: usize,
    pub path: PathBuf,
}

fn update_and_save(
    index: &RepoIndex,
    root: &Path,
    path: &Path,
    seed: u64,
    student: Student,
    allow_refresh: bool,
) -> Result<(archive::Model, usize, String, bool)> {
    let inputs = features::extract(index, root, None)?;
    let key = inputs.digest(index);
    let (model, refreshed) = if allow_refresh
        && let Ok(mut prior) = archive::for_refresh(index, path, key)
        && prior.meta.seed == seed
        && prior.meta.student == student
        && prior.files == inputs.files
        && prior.meta.words == inputs.names.len()
    {
        prior.tokens = token_table(&inputs.names)?;
        (prior, true)
    } else {
        (build(index, inputs.finish()?, seed, student)?, false)
    };
    let (bytes, model_id) = cache::publish(&model, root, path, index, key)?;
    Ok((model, bytes, model_id, refreshed))
}

/// Force a fresh fit. A failed fit cannot replace a usable model.
pub fn fit(index: &RepoIndex, root: &Path, seed: u64, student: Student) -> Result<FitReport> {
    check_root(index, root)?;
    let path = model_path(root);
    let (model, bytes, model_id, _) = cache::with_writer(&path, || {
        update_and_save(index, root, &path, seed, student, false)
    })?;
    Ok(FitReport {
        model_id,
        model: model.meta,
        bytes,
        path,
    })
}

pub struct Encoder<'a> {
    index: &'a RepoIndex,
    model: archive::Model,
    model_id: String,
    status: &'static str,
}

#[derive(Serialize, Debug)]
pub struct Neighbor<'a> {
    pub path: &'a str,
    pub cosine: f32,
}

/// A retrieval suggestion. A high score is not evidence of an actual edge.
#[derive(Serialize, Debug)]
pub struct Related<'a> {
    pub path: &'a str,
    pub cosine: f32,
    pub degree: usize,
    pub score: f32,
}

pub(crate) struct Signal<'a> {
    pub path: &'a str,
    pub cosine: f32,
    pub lexical: f32,
    pub size_prior: f32,
}

impl<'a> Encoder<'a> {
    /// Open the current local encoder, fitting it once when missing, stale
    /// or corrupt. A compatible prior fit keeps its seed and student. Check
    /// again once locked so concurrent clients can share the first fit.
    pub fn ensure(index: &'a RepoIndex, root: &Path) -> Result<(Self, bool)> {
        check_root(index, root)?;
        let path = model_path(root);
        if let Ok((model, model_id)) = archive::load(index, &path) {
            return Ok((
                Self {
                    index,
                    model,
                    model_id,
                    status: "reused",
                },
                false,
            ));
        }
        let count = features::program_indices(index).len();
        ensure!(
            (2..=FILE_LIMIT).contains(&count),
            "local code encoder needs 2 to {FILE_LIMIT} program files"
        );
        cache::with_writer(&path, || {
            let (seed, student) = match archive::load(index, &path) {
                Ok((model, model_id)) => {
                    return Ok((
                        Self {
                            index,
                            model,
                            model_id,
                            status: "reused",
                        },
                        false,
                    ));
                }
                Err(err) if err.is::<archive::FutureVersion>() => return Err(err),
                Err(err) => err
                    .downcast_ref::<StaleModel>()
                    .map_or((42, Student::B3), |s| (s.0, s.1)),
            };
            let (model, _, model_id, refreshed) = cache::automatic(root, index, &path, || {
                update_and_save(index, root, &path, seed, student, true)
            })?;
            Ok((
                Self {
                    index,
                    model,
                    model_id,
                    status: if refreshed { "refreshed" } else { "trained" },
                },
                !refreshed,
            ))
        })
    }

    /// Inspect exactly what is on disk without replacing invalid data.
    pub fn open(index: &'a RepoIndex, root: &Path) -> Result<Self> {
        check_root(index, root)?;
        let (model, model_id) = archive::load(index, &model_path(root))?;
        Ok(Self {
            index,
            model,
            model_id,
            status: "reused",
        })
    }
    pub fn cache_status(&self) -> &'static str {
        self.status
    }
    pub fn model_id(&self) -> &str {
        &self.model_id
    }
    pub fn metadata(&self) -> &Metadata {
        &self.model.meta
    }
    pub fn file_vector(&self, path: &str) -> Option<&Vector> {
        Some(&self.model.centers[self.position(path)?])
    }
    /// Separate space for predicting unobserved call or import neighbors.
    pub fn relation_vector(&self, path: &str) -> Option<&Vector> {
        let i = self.position(path)?;
        Some(&self.model.related[i])
    }
    fn position(&self, path: &str) -> Option<usize> {
        self.model
            .files
            .binary_search_by(|&i| self.index.files[i].path.as_str().cmp(path))
            .ok()
    }

    /// A measured import or call in either direction, independent of the
    /// smaller neighborhood sampled for training the relation head.
    pub(crate) fn linked(&self, left: &str, right: &str) -> bool {
        let (Some(i), Some(j)) = (self.position(left), self.position(right)) else {
            return false;
        };
        let pair = ((i.min(j) as u32) << 16) | i.max(j) as u32;
        self.model.known.binary_search(&pair).is_ok()
    }

    pub(crate) fn affinity(&self, left: &str, right: &str) -> Option<f32> {
        Some(cosine(
            self.relation_vector(left)?,
            self.relation_vector(right)?,
        ))
    }
    /// Cosine plus a log-degree prior. Exclude self and all known neighbors
    /// in either direction, even those filtered out during training.
    pub fn related(&self, path: &str, limit: usize) -> Option<Vec<Related<'a>>> {
        let i = self.position(path)?;
        let m = &self.model;
        let mut degree = vec![0usize; m.files.len()];
        let mut skip = vec![false; m.files.len()];
        skip[i] = true;
        for &pair in &m.known {
            let (a, b) = ((pair >> 16) as usize, (pair & 0xffff) as usize);
            degree[a] += 1;
            degree[b] += 1;
            if i == a {
                skip[b] = true;
            } else if i == b {
                skip[a] = true;
            }
        }
        let mut records = Vec::with_capacity(m.files.len());
        for (j, &id) in m.files.iter().enumerate() {
            if skip[j] {
                continue;
            }
            let similarity = cosine(&m.related[i], &m.related[j]);
            let score = similarity + prior(degree[j]);
            records.push(Related {
                path: &self.index.files[id].path,
                cosine: similarity,
                degree: degree[j],
                score,
            });
        }
        records.sort_by(|a, b| b.score.total_cmp(&a.score));
        records.truncate(limit);
        Some(records)
    }

    fn input(&self, query: &str) -> Bag {
        let m = &self.model;
        let text = &query.as_bytes()[..query.len().min(16384)];
        let ids: Vec<_> = features::tokens(text, features::MAX_QUERY)
            .iter()
            .map(|term| {
                let hash = archive::key(term);
                m.tokens
                    .binary_search_by_key(&hash, |item| item.0)
                    .map(|i| m.tokens[i].1)
                    .unwrap_or(u32::MAX)
            })
            .collect();
        features::query_bag(&ids, &m.idf, &m.buckets)
    }
    fn embed(&self, bag: &Bag) -> Option<Vector> {
        let mut z = [0.; WIDTH];
        for &(id, weight) in bag {
            self.model.weights.add_to(id, &mut z, weight);
        }
        if let Some(head) = &self.model.head {
            z = head.predict(&z);
        }
        normalize(&mut z).then_some(z)
    }
    /// Unknown tokens break bigrams. An all-unknown query has no direction.
    pub fn query_vector(&self, query: &str) -> Option<Vector> {
        self.embed(&self.input(query))
    }
    pub fn nearest(&self, z: &Vector, limit: usize) -> Vec<Neighbor<'a>> {
        let mut z = *z;
        if !normalize(&mut z) {
            return vec![];
        }
        let mut result: Vec<_> = self
            .model
            .files
            .iter()
            .zip(&self.model.centers)
            .map(|(&i, x)| Neighbor {
                path: &self.index.files[i].path,
                cosine: cosine(x, &z),
            })
            .collect();
        result.sort_by(|a, b| b.cosine.total_cmp(&a.cosine));
        result.truncate(limit);
        result
    }
    /// Distinct query terms vote once per posting. The lexical-only arm
    /// bypasses the learned vectors but keeps the identical support policy.
    pub(crate) fn signals(&self, query: &str, dense: bool) -> Vec<Signal<'a>> {
        let m = &self.model;
        let n = m.files.len();
        let bag = self.input(query);
        let mut lex = vec![0f32; n];
        for &(id, _) in &bag {
            let i = id as usize;
            if i >= m.meta.words {
                break;
            }
            let range = m.offsets[i]..m.offsets[i + 1];
            let df = range.len();
            if df == 0 || 10 * df > 7 * n {
                continue;
            }
            let gain = ((n + 1) as f32 / (df as f32 + 0.5)).ln().powi(2);
            for &v in &m.postings[range] {
                lex[(v >> 5) as usize] += gain * (1. + 0.3 * ((v & 31) as f32).log2());
            }
        }
        let max = lex.iter().copied().fold(0f32, f32::max);
        if max <= 0. {
            return vec![];
        }
        let z = if dense { self.embed(&bag) } else { None };
        let bytes = m
            .files
            .iter()
            .map(|&i| self.index.files[i].bytes)
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        m.files
            .iter()
            .enumerate()
            .map(|(i, &id)| {
                let file = &self.index.files[id];
                Signal {
                    path: &file.path,
                    cosine: z.as_ref().map_or(0., |q| cosine(q, &m.centers[i])),
                    lexical: lex[i] / max,
                    size_prior: (file.bytes as f32 / bytes).sqrt(),
                }
            })
            .collect()
    }
}

fn cosine(a: &Vector, b: &Vector) -> f32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| x * y)
        .sum::<f32>()
        .clamp(-1., 1.)
}

fn prior(degree: usize) -> f32 {
    0.2 * (degree as f32).ln_1p()
}
