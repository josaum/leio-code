use anyhow::{Context, Result, bail};
use fs2::FileExt;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, Serialize)]
pub struct WorktreeResult {
    pub action: String,
    pub repo_root: String,
    pub worktree_path: String,
    pub branch: Option<String>,
}

/// Exclusive use of a repository's worktree registry (`.git/worktrees`).
///
/// Git does not serialize `worktree add` against `worktree remove`: removing the
/// last worktree deletes the registry directory, and an `add` running at that
/// moment fails with "could not create directory". Parallel lanes, in this or
/// another harness process, do exactly that.
pub(crate) struct RegistryLock(File);

impl RegistryLock {
    pub(crate) fn acquire(repo_root: &Path) -> Result<Self> {
        let common = git(repo_root, &["rev-parse", "--git-common-dir"])?;
        // Relative to `repo_root` unless Git printed an absolute path.
        let common = repo_root.join(common.trim_end_matches(['\r', '\n']));
        let file = open_lock(&common)?;
        FileExt::lock_exclusive(&file).context("lock worktree registry")?;
        Ok(Self(file))
    }
}

/// Open the lock file, creating it if needed.
///
/// Exactly those who may write the Git directory can open it, whatever the umask
/// of the user who created it. Read access alone would let someone who cannot
/// change the repository hold the lock and block everyone who can. In a group-writable directory the name can
/// also be planted as a symlink, so it is never followed, and permissions are
/// set only on a file this call has just created.
fn open_lock(common: &Path) -> Result<File> {
    let path = common.join("leio-harness-worktrees.lock");
    let mut existing = OpenOptions::new();
    existing.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        existing.custom_flags(nix::libc::O_NOFOLLOW);
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match existing.open(&path) {
            Ok(file) => return Ok(file),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            // Another user may have created it an instant ago and not have
            // widened its permissions yet.
            Err(e) if e.kind() == ErrorKind::PermissionDenied && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(e) => return Err(e).with_context(|| format!("open {}", path.display())),
        }
        // `create_new` never opens or follows anything that already exists.
        let mut new = OpenOptions::new();
        new.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            new.mode(0o600);
        }
        match new.open(&path) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let writers = std::fs::metadata(common)?.permissions().mode() & 0o222;
                    let mode = writers | (writers << 1);
                    file.set_permissions(std::fs::Permissions::from_mode(mode))?;
                }
                return Ok(file);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("create {}", path.display())),
        }
    }
}

impl Drop for RegistryLock {
    fn drop(&mut self) {
        // Explicit: a child being spawned on another thread may briefly share
        // the descriptor, and closing ours alone would not release the lock.
        let _ = FileExt::unlock(&self.0);
    }
}

pub fn create(
    repo_root: &Path,
    worktree_root: &Path,
    worktree_path: &Path,
    branch: &str,
    base_ref: Option<&str>,
) -> Result<WorktreeResult> {
    let repo_root = canonical_repo_root(repo_root)?;
    let worktree_root = normalize_absolute(worktree_root)?;
    let worktree_path = normalize_absolute(worktree_path)?;
    assert_within(&worktree_path, &worktree_root)?;
    if worktree_path.exists() {
        bail!("worktree path already exists: {}", worktree_path.display());
    }
    validate_branch(branch)?;
    // Before the source check, so that it still holds when the lock is ours.
    let _registry = RegistryLock::acquire(&repo_root)?;
    let source_status = git(
        &repo_root,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    )?;
    let dirty = source_status.lines().any(|line| !is_tool_cache_entry(line));
    if dirty {
        bail!("source repository is dirty; refusing worktree creation");
    }
    let branch_ref = format!("refs/heads/{branch}");
    let exists = git_status(
        &repo_root,
        &["show-ref", "--verify", "--quiet", &branch_ref],
    )?;
    let worktree_string = worktree_path.to_string_lossy().into_owned();
    if exists {
        git(&repo_root, &["worktree", "add", &worktree_string, branch])?;
    } else {
        git(
            &repo_root,
            &[
                "worktree",
                "add",
                "-b",
                branch,
                &worktree_string,
                base_ref.unwrap_or("HEAD"),
            ],
        )?;
    }
    Ok(WorktreeResult {
        action: "create".to_owned(),
        repo_root: repo_root.display().to_string(),
        worktree_path: worktree_path.display().to_string(),
        branch: Some(branch.to_owned()),
    })
}

/// Stage lane edits (except `.leio-code`) and commit if anything remains.
/// Returns true when a commit was created.
pub fn commit_lane(worktree_path: &Path, message: &str) -> Result<bool> {
    let worktree_path = if worktree_path.exists() {
        std::fs::canonicalize(worktree_path)?
    } else {
        bail!("worktree path does not exist: {}", worktree_path.display());
    };
    git(&worktree_path, &["add", "-A"])?;
    let _ = git(&worktree_path, &["reset", "-q", "--", ".leio-code"]);
    let status = git(
        &worktree_path,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    )?;
    if !status.lines().any(|line| !is_tool_cache_entry(line)) {
        return Ok(false);
    }
    let msg = if message.trim().is_empty() {
        "leio-harness: lane changes".to_owned()
    } else {
        message.chars().take(72).collect()
    };
    git(
        &worktree_path,
        &[
            "-c",
            "user.name=leio-harness",
            "-c",
            "user.email=leio-harness@local",
            "commit",
            "-m",
            &msg,
        ],
    )?;
    Ok(true)
}

pub fn retire(
    repo_root: &Path,
    worktree_root: &Path,
    worktree_path: &Path,
) -> Result<WorktreeResult> {
    let repo_root = canonical_repo_root(repo_root)?;
    let worktree_root = normalize_absolute(worktree_root)?;
    let worktree_path = normalize_absolute(worktree_path)?;
    assert_within(&worktree_path, &worktree_root)?;
    // Before the dirty check: an edit made while waiting for the lock must
    // still stop the forced removal below.
    let _registry = RegistryLock::acquire(&repo_root)?;
    let status = git(
        &worktree_path,
        &["status", "--porcelain=v1", "--untracked-files=all"],
    )?;
    if status.lines().any(|line| !is_tool_cache_entry(line)) {
        bail!("worktree is dirty; refusing retirement");
    }
    let worktree_string = worktree_path.to_string_lossy().into_owned();
    // `.leio-code/` is untracked tool cache: `worktree remove` still refuses
    // without --force even when our dirty check ignores it.
    git(
        &repo_root,
        &["worktree", "remove", "--force", &worktree_string],
    )?;
    Ok(WorktreeResult {
        action: "retire".to_owned(),
        repo_root: repo_root.display().to_string(),
        worktree_path: worktree_path.display().to_string(),
        branch: None,
    })
}

fn canonical_repo_root(path: &Path) -> Result<PathBuf> {
    let expected = crate::process::clean_canonicalize(path)
        .with_context(|| format!("canonicalize {}", path.display()))?;
    let actual = git(&expected, &["rev-parse", "--show-toplevel"])?;
    let actual = crate::process::clean_canonicalize(actual.trim())?;
    if expected != actual {
        bail!(
            "repository root mismatch: expected {}, got {}",
            expected.display(),
            actual.display()
        );
    }
    Ok(expected)
}

fn normalize_absolute(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        return Ok(crate::process::clean_canonicalize(path)?);
    }
    let parent = path.parent().context("path has no parent")?;
    let parent = crate::process::clean_canonicalize(parent)?;
    Ok(parent.join(path.file_name().context("path has no file name")?))
}

fn assert_within(child: &Path, root: &Path) -> Result<()> {
    if child == root || child.starts_with(root) {
        Ok(())
    } else {
        bail!("worktree path escapes configured root")
    }
}

fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.contains("..")
        || branch
            .chars()
            .any(|value| value.is_whitespace() || "~^:?*[\\".contains(value))
    {
        bail!("unsafe branch name: {branch}");
    }
    Ok(())
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn git_status(repo: &Path, args: &[&str]) -> Result<bool> {
    Ok(Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .status()?
        .success())
}

/// leio-code writes `.leio-code/` (index.json, search.arrow) into the repo, and
/// Claude Code nests its own git worktrees under `.claude/worktrees/`, which
/// surface as untracked entries in the parent. Those are tool caches, not user
/// work — ignore them in dirty checks. The rest of `.claude/` (settings, skills)
/// *is* user work and stays dirty-relevant.
fn is_tool_cache_entry(line: &str) -> bool {
    let path_part = line.trim_start_matches('?').trim();
    for prefix in [".leio-code", ".claude/worktrees"] {
        if path_part == prefix || path_part.starts_with(&format!("{prefix}/")) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_cache_is_not_dirty() {
        assert!(is_tool_cache_entry("?? .leio-code/"));
        assert!(is_tool_cache_entry("?? .leio-code/index.json"));
        assert!(!is_tool_cache_entry("?? .leio-code-2/"));
        assert!(!is_tool_cache_entry(" M src/main.rs"));
    }

    /// Claude Code nests worktrees under `.claude/worktrees/`; git reports each
    /// as one untracked entry in the parent. Ignoring them keeps a repo that
    /// hosts another agent's worktrees usable as a harness source.
    #[test]
    fn nested_agent_worktrees_are_not_dirty() {
        assert!(is_tool_cache_entry("?? .claude/worktrees/"));
        assert!(is_tool_cache_entry(
            "?? .claude/worktrees/wf_077e3050-b9f-1/"
        ));
        // The rest of `.claude/` is user work, not a cache.
        assert!(!is_tool_cache_entry("?? .claude/"));
        assert!(!is_tool_cache_entry("?? .claude/settings.json"));
        assert!(!is_tool_cache_entry("?? .claude-worktrees/"));
    }

    fn committed_repo(root: &Path) -> PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-qb", "main"]).unwrap();
        git(&repo, &["config", "user.email", "t@t"]).unwrap();
        git(&repo, &["config", "user.name", "t"]).unwrap();
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]).unwrap();
        repo
    }

    #[test]
    fn edit_made_while_waiting_for_the_registry_stops_retirement() {
        let root = tempfile::tempdir().unwrap();
        let repo = committed_repo(root.path());
        let worktrees = root.path().join("worktrees");
        std::fs::create_dir(&worktrees).unwrap();
        let lane = worktrees.join("lane");
        create(&repo, &worktrees, &lane, "agents/lane", None).unwrap();
        let held = RegistryLock::acquire(&repo).unwrap();
        let retiring = {
            let (repo, worktrees, lane) = (repo.clone(), worktrees.clone(), lane.clone());
            std::thread::spawn(move || retire(&repo, &worktrees, &lane))
        };
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(lane.join("late.txt"), "work").unwrap();
        drop(held);
        assert!(retiring.join().unwrap().is_err());
        assert!(lane.join("late.txt").exists());
    }

    #[test]
    fn source_edit_made_while_waiting_for_the_registry_stops_creation() {
        let root = tempfile::tempdir().unwrap();
        let repo = committed_repo(root.path());
        let worktrees = root.path().join("worktrees");
        std::fs::create_dir(&worktrees).unwrap();
        let lane = worktrees.join("lane");
        let held = RegistryLock::acquire(&repo).unwrap();
        let creating = {
            let (repo, lane) = (repo.clone(), lane.clone());
            std::thread::spawn(move || create(&repo, &worktrees, &lane, "agents/lane", None))
        };
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(repo.join("late.txt"), "work").unwrap();
        drop(held);
        assert!(creating.join().unwrap().is_err());
        assert!(!lane.exists());
    }

    #[cfg(unix)]
    #[test]
    fn registry_lock_never_follows_a_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let repo = committed_repo(root.path());
        let private = root.path().join("private");
        std::fs::write(&private, "secret").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        let lock = repo.join(".git/leio-harness-worktrees.lock");
        std::os::unix::fs::symlink(&private, &lock).unwrap();
        assert!(RegistryLock::acquire(&repo).is_err());
        let mode = std::fs::metadata(&private).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn registry_lock_opens_only_for_writers_of_the_git_directory() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let repo = committed_repo(root.path());
        let common = repo.join(".git");
        let path = common.join("leio-harness-worktrees.lock");
        for (directory, expected) in [(0o755, 0o600), (0o775, 0o660), (0o770, 0o660)] {
            std::fs::set_permissions(&common, std::fs::Permissions::from_mode(directory)).unwrap();
            drop(RegistryLock::acquire(&repo).unwrap());
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, expected, "directory mode {directory:o}");
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn commit_lane_skips_clean_tree() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-qb", "main"]).unwrap();
        git(&repo, &["config", "user.email", "t@t"]).unwrap();
        git(&repo, &["config", "user.name", "t"]).unwrap();
        std::fs::write(repo.join("a.txt"), "a").unwrap();
        git(&repo, &["add", "a.txt"]).unwrap();
        git(&repo, &["commit", "-m", "init"]).unwrap();
        assert!(!commit_lane(&repo, "noop").unwrap());
        std::fs::write(repo.join("b.txt"), "b").unwrap();
        assert!(commit_lane(&repo, "add b").unwrap());
    }
}
