//! Serialize writers per destination and refuse to publish a model for
//! a superseded index. Readers continue to use the previous complete file.
use super::{archive, fingerprint};
use crate::{indexer, model::RepoIndex};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};

type Writers = Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>;
static WRITERS: LazyLock<Writers> = LazyLock::new(Mutex::default);

fn writer(path: &Path) -> Arc<Mutex<()>> {
    let mut writers = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
    writers.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = writers.get(path).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    writers.insert(path.to_owned(), Arc::downgrade(&lock));
    lock
}

pub(super) fn check_path(path: &Path) -> Result<()> {
    let dir = path.parent().context("missing model directory")?;
    for d in [dir.parent().context("missing exports directory")?, dir] {
        if let Ok(stat) = fs::symlink_metadata(d) {
            ensure!(
                stat.is_dir(),
                "encoder directory is not a regular directory"
            );
        }
    }
    if let Ok(stat) = fs::symlink_metadata(path) {
        ensure!(stat.is_file(), "encoder destination is not a regular file");
    }
    Ok(())
}

/// The sidecar lock coordinates processes, but it is reentrant within
/// one process. A mutex scoped to this model covers concurrent threads.
pub(super) fn with_writer<T>(path: &Path, run: impl FnOnce() -> Result<T>) -> Result<T> {
    check_path(path)?;
    let dir = path.parent().context("missing model directory")?;
    fs::create_dir_all(dir)?;
    let lock = writer(&dir.canonicalize()?);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _sidecar = crate::sidecar::acquire_lock_in(dir, "trainer")?;
    check_path(path)?;
    run()
}

fn current(root: &Path, index: &RepoIndex) -> Result<()> {
    let path = indexer::default_index_path(root);
    // A caller may supply a fully in-memory index. Where a published
    // index exists, check it again immediately before committing.
    if !path.try_exists()? {
        return Ok(());
    }
    if let Some(s) = indexer::load_fresh_index_summary(root, &path)
        && s.indexed_at == index.indexed_at
        && s.root == index.root
        && s.version == index.version
    {
        return Ok(());
    }
    let latest = indexer::load_index(&path)?;
    ensure!(
        fingerprint(&latest) == fingerprint(index),
        "encoder index was superseded"
    );
    Ok(())
}

pub(super) fn publish(
    model: &archive::Model,
    root: &Path,
    path: &Path,
    index: &RepoIndex,
    inputs: ring::digest::Digest,
) -> Result<(usize, String)> {
    let _guard = indexer::acquire_index_lock(&indexer::default_index_path(root))?;
    current(root, index)?;
    check_path(path)?;
    let result = archive::save(model, path, index)?;
    // This optional optimization is independent of the v1 wire format.
    // A torn or failed second write can never authorize a different model.
    let stamp = path.with_extension("inputs");
    if check_path(&stamp).is_ok() {
        let _ = record(&stamp, &stamp_key(inputs, &result.1));
    }
    let _ = fs::remove_file(path.with_extension("retry"));
    Ok(result)
}

fn stamp_key(inputs: ring::digest::Digest, model_id: &str) -> String {
    let mut h = super::Sha256::new(&super::SHA256);
    h.update(inputs.as_ref());
    h.update(model_id.as_bytes());
    archive::hex_id(h.finish().as_ref())
}

pub(super) fn check_inputs(
    path: &Path,
    inputs: ring::digest::Digest,
    model_id: &str,
) -> Result<()> {
    let stamp = path.with_extension("inputs");
    check_path(&stamp)?;
    let mut file = fs::File::open(&stamp)?;
    ensure!(file.metadata()?.len() == 64, "invalid training input stamp");
    let mut saved = [0; 64];
    file.read_exact(&mut saved)?;
    ensure!(
        saved == stamp_key(inputs, model_id).as_bytes(),
        "training inputs changed"
    );
    Ok(())
}

// Each CLI request runs in its own process. Keep just a digest and rely
// on the sidecar's mtime for a bounded cooldown. A changed fingerprint
// or an explicit fit retries immediately. Never persist error text.
const RETRY: Duration = Duration::from_secs(60);

fn recent(marker: &Path, key: &str) -> Option<bool> {
    let stat = fs::symlink_metadata(marker).ok()?;
    if !stat.is_file()
        || stat.len() != key.len() as u64
        || stat.modified().ok()?.elapsed().ok()? >= RETRY
    {
        return None;
    }
    let mut saved = [0; 64];
    fs::File::open(marker).ok()?.read_exact(&mut saved).ok()?;
    Some(saved == key.as_bytes())
}

fn record(marker: &Path, key: &str) -> Result<()> {
    let mut temp =
        tempfile::NamedTempFile::new_in(marker.parent().context("missing model directory")?)?;
    temp.write_all(key.as_bytes())?;
    temp.persist(marker)?;
    Ok(())
}

pub(super) fn automatic<T>(
    root: &Path,
    index: &RepoIndex,
    path: &Path,
    run: impl FnOnce() -> Result<T>,
) -> Result<T> {
    current(root, index)?;
    let key = fingerprint(index);
    let marker = path.with_extension("retry");
    ensure!(
        recent(&marker, &key) != Some(true),
        "fit failed for this index in the last minute, retry with `encoder fit`"
    );
    match run() {
        Err(err) => {
            let _ = record(&marker, &key);
            Err(err)
        }
        ok => ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_repositories_can_train_independently() {
        let a = writer(Path::new("a"));
        let b = writer(Path::new("b"));
        assert!(Arc::ptr_eq(&a, &writer(Path::new("a"))));
        assert!(!Arc::ptr_eq(&a, &b));
        let _lock = a.lock().unwrap();
        assert!(b.try_lock().is_ok());
    }
}
