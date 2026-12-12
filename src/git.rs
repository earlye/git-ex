//! Git queries shared by the interactive commands.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn is_git_repo(path: &Path) -> bool {
    git_c(path, &["rev-parse", "--is-inside-work-tree"])
        .map(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

/// The top-level directory of the working tree that contains `path`, with symlinks resolved.
///
/// `git status --porcelain` prints paths relative to this directory, so git commands that take
/// those paths must run here and not in a subdirectory.
pub(crate) fn repo_toplevel(path: &Path) -> io::Result<PathBuf> {
    let o = git_c(path, &["rev-parse", "--show-toplevel"])?;
    if !o.status.success() {
        return Err(io::Error::other(format!(
            "git rev-parse --show-toplevel failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )));
    }
    let top = String::from_utf8(o.stdout)
        .map_err(|_| io::Error::other("the path of the repository is not valid UTF-8"))?;
    Ok(PathBuf::from(top.trim_end_matches(['\n', '\r'])))
}

/// The name of the branch that HEAD points to, or `None` on a detached HEAD.
///
/// The name comes from `git symbolic-ref` without `--short`, which also works on a branch that
/// has no commits yet and, unlike `--short`, does not print `heads/main` when a tag is also
/// named `main`.
pub(crate) fn current_branch(path: &Path) -> io::Result<Option<String>> {
    let o = git_c(path, &["symbolic-ref", "-q", "HEAD"])?;
    match o.status.code() {
        Some(0) => {
            let full = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let name = full.strip_prefix("refs/heads/").unwrap_or(&full);
            Ok(Some(name.to_string()))
        }
        // `symbolic-ref -q` exits 1 without a message when HEAD is detached.
        Some(1) => Ok(None),
        _ => Err(io::Error::other(format!(
            "git symbolic-ref HEAD failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ))),
    }
}

/// The current branch name, or `<detached-SHORTSHA>` on a detached HEAD.
pub(crate) fn branch_display(path: &Path) -> io::Result<String> {
    if let Some(branch) = current_branch(path)? {
        return Ok(branch);
    }
    let o = git_c(path, &["rev-parse", "--short", "HEAD"])?;
    if !o.status.success() {
        return Err(io::Error::other("git rev-parse failed"));
    }
    let short = String::from_utf8_lossy(&o.stdout).trim().to_string();
    Ok(format!("<detached-{}>", short))
}

/// Run `git -C path ...`, capturing stdout/stderr (nothing printed to the terminal).
pub(crate) fn git_c(path: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
}

/// Exit status only; discard all git output so nothing leaks onto the alternate screen.
pub(crate) fn git_cmd_status(path: &Path, args: &[&str]) -> io::Result<std::process::ExitStatus> {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
}

pub(crate) fn is_dirty(path: &Path) -> io::Result<bool> {
    let o = git_c(path, &["status", "--porcelain"])?;
    if !o.status.success() {
        return Err(io::Error::other("git status failed"));
    }
    Ok(!o.stdout.is_empty())
}

/// Helpers for tests that run real git in a scratch directory.
#[cfg(test)]
pub(crate) mod test_support {
    use super::git_c;
    use std::path::{Path, PathBuf};

    /// An empty directory for one test. The directory is removed when the value is dropped,
    /// which also happens when the test panics.
    pub(crate) struct ScratchDir {
        path: PathBuf,
    }

    impl ScratchDir {
        pub(crate) fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "git-ex-test-{label}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::remove_dir_all(&path).ok();
            std::fs::create_dir_all(&path).unwrap();
            ScratchDir { path }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.path).ok();
        }
    }

    /// Runs `git -C dir args`, panics if git fails, and returns what git wrote to stdout.
    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let o = git_c(dir, args).unwrap();
        assert!(
            o.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    /// Creates a scratch directory that holds a new repository on branch `main`.
    ///
    /// The local config gives commits an author, turns signing off, disables hooks, and fixes
    /// `status.renames` (`true`, git's default) and `status.showUntrackedFiles` (`all`), so that
    /// settings in the user's own git config do not change what the tests see. Configuration
    /// passed through the environment (`GIT_CONFIG_COUNT`) still takes precedence over the
    /// local config.
    ///
    /// Panics before it runs git when the environment names a repository or a config file,
    /// because git would then commit and write config there and not in the scratch directory.
    pub(crate) fn init_repo(label: &str) -> ScratchDir {
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_CONFIG",
        ] {
            assert!(
                std::env::var_os(var).is_none(),
                "{var} is set; unset it to run the tests that use a scratch repository"
            );
        }
        let dir = ScratchDir::new(label);
        git(dir.path(), &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", "/dev/null"),
            ("status.renames", "true"),
            ("status.showUntrackedFiles", "all"),
        ] {
            git(dir.path(), &["config", key, value]);
        }
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{ScratchDir, git, init_repo};
    use super::*;

    #[test]
    fn branch_display_names_the_branch_of_a_repo_with_no_commits() {
        let repo = init_repo("unborn");
        assert_eq!(
            current_branch(repo.path()).unwrap().as_deref(),
            Some("main")
        );
        assert_eq!(branch_display(repo.path()).unwrap(), "main");
    }

    #[test]
    fn current_branch_ignores_a_tag_with_the_same_name() {
        let repo = init_repo("tag-named-main");
        git(
            repo.path(),
            &["commit", "-q", "--allow-empty", "-m", "first"],
        );
        git(repo.path(), &["tag", "main"]);
        assert_eq!(
            current_branch(repo.path()).unwrap().as_deref(),
            Some("main")
        );
    }

    #[test]
    fn branch_display_labels_a_detached_head_with_its_short_hash() {
        let repo = init_repo("detached");
        git(
            repo.path(),
            &["commit", "-q", "--allow-empty", "-m", "first"],
        );
        git(repo.path(), &["checkout", "-q", "--detach"]);
        let short = git(repo.path(), &["rev-parse", "--short", "HEAD"]);
        let short = short.trim();
        assert!(!short.is_empty());
        assert_eq!(current_branch(repo.path()).unwrap(), None);
        assert_eq!(
            branch_display(repo.path()).unwrap(),
            format!("<detached-{short}>")
        );
    }

    #[test]
    fn a_failed_branch_lookup_is_an_error_that_carries_the_message_from_git() {
        let dir = ScratchDir::new("no-such-dir");
        let missing = dir.path().join("missing");
        let err = current_branch(&missing).unwrap_err().to_string();
        let detail = err.strip_prefix("git symbolic-ref HEAD failed: ");
        assert!(detail.is_some_and(|d| !d.is_empty()), "{err}");
        assert!(branch_display(&missing).is_err());
    }

    #[test]
    fn repo_toplevel_of_a_subdirectory_is_the_root_of_the_working_tree() {
        let repo = init_repo("toplevel");
        let sub = repo.path().join("a").join("b");
        std::fs::create_dir_all(&sub).unwrap();
        let root = std::fs::canonicalize(repo.path()).unwrap();
        assert_eq!(repo_toplevel(&sub).unwrap(), root);
        assert_eq!(repo_toplevel(repo.path()).unwrap(), root);
    }
}
