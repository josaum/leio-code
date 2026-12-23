//! One atomic file. A size-bounded Serde header describes fixed-width little-
//! endian columns. The SHA-256 trailer detects corruption, not authenticity.
//! Validate counts before allocation. Each row of the static token table uses
//! a separate symmetric int8 scale. Keep vectors and the B3 head in f32.
use super::{
    BUCKETS, FILE_LIMIT, Metadata, Student, Vector, WIDTH, WORD_LIMIT, distill::Head, features,
};
use crate::model::RepoIndex;
use anyhow::{Context, Result, ensure};
use ring::digest::{SHA256, digest};

use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

#[derive(Debug)]
pub(super) struct FutureVersion;
impl std::fmt::Display for FutureVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("model was created by a newer encoder")
    }
}
impl std::error::Error for FutureVersion {}

#[derive(serde::Deserialize)]
struct Revision {
    version: u32,
}

const MAGIC: &[u8] = b"LEIO-JEPA\x01";
const MAX_SIZE: usize = 64 * 1024 * 1024;
const HEADER_MAX: usize = 8192;

pub type Key = [u8; 16];
pub fn key(token: &str) -> Key {
    digest(&SHA256, token.as_bytes()).as_ref()[..16]
        .try_into()
        .unwrap()
}

const STRIDE: usize = WIDTH + 8;

/// Keep active coefficients in their wire representation. Validate every
/// row's ID and scale on open. Only unpack coefficients for query terms.
pub struct Weights(Vec<[u8; STRIDE]>);

impl Weights {
    pub fn pack(table: &[Vector]) -> Self {
        let mut rows = Vec::new();
        for (i, values) in table.iter().enumerate() {
            let scale = values.iter().map(|x| x.abs()).fold(0., f32::max) / 127.;
            if scale <= 0. {
                continue;
            }
            let mut row = [0u8; STRIDE];
            row[..4].copy_from_slice(&(i as u32).to_le_bytes());
            row[4..8].copy_from_slice(&scale.to_le_bytes());
            for (slot, &v) in row[8..].iter_mut().zip(values) {
                *slot = (v / scale).round().clamp(-127., 127.) as i8 as u8;
            }
            rows.push(row);
        }
        Self(rows)
    }

    fn id(row: &[u8; STRIDE]) -> u32 {
        u32::from_le_bytes(row[..4].try_into().unwrap())
    }

    fn scale(row: &[u8; STRIDE]) -> f32 {
        f32::from_le_bytes(row[4..8].try_into().unwrap())
    }

    fn read(bytes: &[u8], columns: usize) -> Result<Self> {
        let (rows, rest) = bytes.as_chunks::<STRIDE>();
        ensure!(rest.is_empty(), "misaligned weight table");
        let mut prev = None;
        for row in rows {
            let id = Self::id(row);
            ensure!(
                (id as usize) < columns && prev.is_none_or(|last| id > last),
                "invalid active weight row"
            );
            ensure!(
                (0.0..=1e4).contains(&Self::scale(row)),
                "invalid weight scale"
            );
            prev = Some(id);
        }
        Ok(Self(rows.to_vec()))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn add_to(&self, id: u32, out: &mut Vector, weight: f32) {
        if let Ok(i) = self.0.binary_search_by_key(&id, Self::id) {
            let row = &self.0[i];
            let coef = weight * Self::scale(row);
            for (target, &q) in out.iter_mut().zip(&row[8..]) {
                *target += f32::from(q as i8) * coef;
            }
        }
    }
}

pub struct Model {
    pub meta: Metadata,
    pub files: Vec<usize>,
    pub centers: Vec<Vector>,
    pub related: Vec<Vector>,
    pub known: Vec<u32>,
    pub tokens: Vec<(Key, u32)>,
    pub idf: Vec<f32>,
    pub buckets: Vec<(u32, u32)>,
    pub offsets: Vec<usize>,
    pub postings: Vec<u32>,
    pub weights: Weights,
    pub head: Option<Head>,
}

fn sized(dst: &mut Vec<u8>, n: usize) {
    dst.extend_from_slice(
        &u32::try_from(n)
            .expect("bounded encoder size")
            .to_le_bytes(),
    );
}

struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, remaining) = self
            .0
            .split_at_checked(n)
            .context("truncated code encoder")?;
        self.0 = remaining;
        Ok(bytes)
    }
    #[inline]
    fn word(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    #[inline]
    fn size(&mut self) -> Result<usize> {
        Ok(self.word()? as usize)
    }
    #[inline]
    fn float(&mut self) -> Result<f32> {
        let v = f32::from_bits(self.word()?);
        ensure!(v.is_finite(), "nonfinite model value");
        Ok(v)
    }
    #[inline]
    fn vector(&mut self) -> Result<Vector> {
        let mut row = [0.; WIDTH];
        for x in &mut row {
            *x = self.float()?;
        }
        Ok(row)
    }
}

impl Model {
    fn pack(&self, index: &RepoIndex) -> Result<Vec<u8>> {
        let header = serde_json::to_vec(&self.meta)?;
        ensure!(header.len() <= HEADER_MAX, "model header too large");
        let mut buf = MAGIC.to_vec();
        sized(&mut buf, header.len());
        buf.extend(header);
        let programs = features::program_indices(index);
        for &i in &self.files {
            let ordinal = programs
                .binary_search_by(|&j| index.files[j].path.cmp(&index.files[i].path))
                .map_err(|_| anyhow::anyhow!("missing indexed program"))?;
            sized(&mut buf, ordinal);
        }
        for z in self.centers.iter().chain(&self.related).flatten() {
            buf.extend(z.to_le_bytes());
        }
        for &pair in &self.known {
            buf.extend(pair.to_le_bytes());
        }
        for (key, i) in &self.tokens {
            buf.extend(key);
            buf.extend(i.to_le_bytes());
        }
        for v in &self.idf {
            buf.extend(v.to_le_bytes());
        }
        for (k, i) in &self.buckets {
            buf.extend(k.to_le_bytes());
            buf.extend(i.to_le_bytes());
        }
        for &n in &self.offsets {
            sized(&mut buf, n);
        }
        for &v in &self.postings {
            buf.extend(v.to_le_bytes());
        }
        buf.extend_from_slice(self.weights.0.as_flattened());
        if let Some(head) = &self.head {
            for v in head.output.iter().flatten() {
                buf.extend(v.to_le_bytes());
            }
        }
        buf.extend_from_slice(digest(&SHA256, &buf).as_ref());
        ensure!(buf.len() <= MAX_SIZE, "model exceeds local storage budget");
        Ok(buf)
    }

    fn unpack(
        buf: &[u8],
        index: &RepoIndex,
        refresh: Option<(&Path, ring::digest::Digest)>,
    ) -> Result<Self> {
        ensure!(
            (MAGIC.len() + 4 + 32..=MAX_SIZE).contains(&buf.len()),
            "invalid model length"
        );
        let (body, trailer) = buf.split_at(buf.len() - 32);
        ensure!(
            digest(&SHA256, body).as_ref() == trailer,
            "code encoder checksum mismatch"
        );
        let mut r = Cursor(body);
        let magic = r.take(MAGIC.len())?;
        if magic.starts_with(b"LEIO-JEPA") && magic > MAGIC {
            return Err(FutureVersion.into());
        }
        ensure!(magic == MAGIC, "unsupported model format");
        let n = r.size()?;
        ensure!(n <= HEADER_MAX, "model header exceeds limit");
        let header = r.take(n)?;
        if serde_json::from_slice::<Revision>(header)?.version > 1 {
            return Err(FutureVersion.into());
        }
        let mut meta: Metadata = serde_json::from_slice(header)?;
        if meta.graph_version > crate::code_graph::CODE_GRAPH_VERSION
            || meta.query_cache_version > crate::code_graph::QUERY_CACHE_VERSION
        {
            return Err(FutureVersion.into());
        }
        if let Some((path, inputs)) = refresh {
            // Only this checksummed archive may donate weights. Rebind
            // the header only after proving the numerical inputs match.
            super::cache::check_inputs(path, inputs, &hex_id(trailer))?;
            meta.fingerprint = super::fingerprint(index);
        }
        meta.validate(index)?;
        let (n, t, m) = (meta.files, meta.words, meta.columns);
        ensure!(
            (2..=FILE_LIMIT.min(index.files.len())).contains(&n)
                && (1..=WORD_LIMIT).contains(&t)
                && (t..=t + BUCKETS).contains(&m)
                && meta.postings <= features::MAX_POSTINGS
                && meta.known_pairs <= features::MAX_PAIRS
                && (1..=m).contains(&meta.active_weights),
            "invalid model dimensions"
        );
        let head_rows = if meta.student == Student::B3 {
            3 * WIDTH
        } else {
            0
        };
        ensure!(head_rows > 0 || m == t, "B1 must have unigram columns only");
        let expected = n * (4 + WIDTH * 8)
            + meta.known_pairs * 4
            + t * 20
            + m * 4
            + (m - t) * 8
            + (t + 1) * 4
            + meta.postings * 4
            + meta.active_weights * STRIDE
            + head_rows * WIDTH * 4;
        ensure!(r.0.len() == expected, "incorrect model column lengths");
        let programs = features::program_indices(index);
        let mut files: Vec<usize> = Vec::with_capacity(n);
        for _ in 0..n {
            let i = *programs.get(r.size()?).context("invalid program ordinal")?;
            ensure!(
                files
                    .last()
                    .is_none_or(|&j| index.files[j].path < index.files[i].path),
                "invalid model file order"
            );
            files.push(i);
        }
        let mut vectors = || -> Result<Vec<Vector>> {
            let mut values = Vec::with_capacity(n);
            for _ in 0..n {
                let z = r.vector()?;
                ensure!(
                    (z.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 1e-4,
                    "invalid file vector"
                );
                values.push(z);
            }
            Ok(values)
        };
        let centers = vectors()?;
        let related = vectors()?;
        let mut known = Vec::with_capacity(meta.known_pairs);
        for _ in 0..meta.known_pairs {
            let edge = r.word()?;
            ensure!(
                (edge >> 16) < (edge & 0xffff)
                    && ((edge & 0xffff) as usize) < n
                    && known.last().is_none_or(|&prev| prev < edge),
                "invalid observed file pair"
            );
            known.push(edge);
        }
        let mut tokens: Vec<(Key, u32)> = Vec::with_capacity(t);
        let mut seen = vec![false; m];
        for token in r.take(t * 20)?.as_chunks::<20>().0 {
            let key: Key = token[..16].try_into()?;
            let i = u32::from_le_bytes(token[16..].try_into()?) as usize;
            ensure!(
                i < t && !seen[i] && tokens.last().is_none_or(|(k, _)| *k < key),
                "invalid token table"
            );
            seen[i] = true;
            tokens.push((key, i as u32));
        }
        let mut idf = Vec::with_capacity(m);
        for &v in r.take(m * 4)?.as_chunks::<4>().0 {
            let x = f32::from_le_bytes(v);
            ensure!(
                (1.0..=16.0).contains(&x),
                "invalid inverse document frequency"
            );
            idf.push(x);
        }
        let mut buckets: Vec<(u32, u32)> = Vec::with_capacity(m - t);
        for pair in r.take((m - t) * 8)?.as_chunks::<8>().0 {
            let k = u32::from_le_bytes(pair[..4].try_into()?);
            let i = u32::from_le_bytes(pair[4..].try_into()?) as usize;
            ensure!(
                (k as usize) < BUCKETS
                    && (t..m).contains(&i)
                    && !seen[i]
                    && buckets.last().is_none_or(|p| p.0 < k),
                "invalid bigram mapping"
            );
            seen[i] = true;
            buckets.push((k, i as u32));
        }
        let offsets = (0..=t).map(|_| r.size()).collect::<Result<Vec<_>>>()?;
        ensure!(
            offsets[0] == 0
                && offsets[t] == meta.postings
                && offsets.windows(2).all(|w| w[0] <= w[1]),
            "invalid posting offsets"
        );
        let postings: Vec<_> = r
            .take(meta.postings * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect();
        for pair in offsets.windows(2) {
            let row = &postings[pair[0]..pair[1]];
            ensure!(
                row.iter()
                    .all(|&x| ((x >> 5) as usize) < n && (1..=16).contains(&(x & 31)))
                    && row.windows(2).all(|w| w[0] >> 5 < w[1] >> 5),
                "invalid posting list"
            );
        }
        let weights = Weights::read(r.take(meta.active_weights * STRIDE)?, m)?;
        let head = if head_rows > 0 {
            let rows = (0..head_rows)
                .map(|_| r.vector())
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                rows.iter().flatten().all(|x| x.abs() <= 1e4),
                "invalid output layer"
            );
            Some(Head::new(rows))
        } else {
            None
        };
        ensure!(r.0.is_empty(), "trailing model data");
        Ok(Self {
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
}

pub(super) fn hex_id(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(64);
    for b in bytes {
        write!(&mut text, "{b:02x}").expect("writing to String");
    }
    text
}

pub(super) fn save(model: &Model, path: &Path, index: &RepoIndex) -> Result<(usize, String)> {
    let bytes = model.pack(index)?;
    Model::unpack(&bytes, index, None)?;
    let dir = path.parent().context("missing model directory")?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok((bytes.len(), hex_id(&bytes[bytes.len() - 32..])))
}

fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    super::cache::check_path(path)?;
    ensure!(
        fs::symlink_metadata(path).is_ok_and(|s| s.is_file()),
        "no regular model file, run `leio-code encoder fit`"
    );
    let mut file =
        fs::File::open(path).context("no readable model, run `leio-code encoder fit`")?;
    let stat = file.metadata()?;
    ensure!(
        stat.is_file() && stat.len() <= MAX_SIZE as u64,
        "invalid code encoder file"
    );
    let mut bytes = vec![0; stat.len() as usize];
    file.read_exact(&mut bytes)?;
    ensure!(
        file.read(&mut [0u8; 1])? == 0,
        "model changed while loading"
    );
    Ok(bytes)
}

pub(super) fn for_refresh(
    index: &RepoIndex,
    path: &Path,
    inputs: ring::digest::Digest,
) -> Result<Model> {
    Model::unpack(&read_bytes(path)?, index, Some((path, inputs)))
}

pub(super) fn load(index: &RepoIndex, path: &Path) -> Result<(Model, String)> {
    let bytes = read_bytes(path)?;
    Ok((
        Model::unpack(&bytes, index, None)?,
        hex_id(&bytes[bytes.len() - 32..]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_weights_decode_only_the_requested_rows_and_reject_bad_layouts() {
        let mut table = [[0.; WIDTH]; 4];
        table[1][3] = -0.75;
        table[3][1] = 1.0;
        let packed = Weights::pack(&table);
        assert_eq!(packed.len(), 2);
        let raw = packed.0.as_flattened();
        let loaded = Weights::read(raw, 4).unwrap();
        let mut sum = [0.; WIDTH];
        for i in 0..5 {
            loaded.add_to(i, &mut sum, 0.5);
        }
        assert!((sum[3] + 0.375).abs() < 1e-6);
        assert!((sum[1] - 0.5).abs() < 1e-6);
        assert!(Weights::read(&raw[1..], 4).is_err());
        assert!(Weights::read(raw, 3).is_err());
        let mut invalid = raw.to_vec();
        invalid[STRIDE..STRIDE + 4].copy_from_slice(&1_u32.to_le_bytes());
        assert!(Weights::read(&invalid, 4).is_err());
        for v in [f32::NAN, f32::INFINITY, -0.1, 1e6] {
            let mut invalid = raw.to_vec();
            invalid[4..8].copy_from_slice(&v.to_le_bytes());
            assert!(Weights::read(&invalid, 4).is_err());
        }
    }
}
