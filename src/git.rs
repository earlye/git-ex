//! Git queries shared by the interactive commands.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

pub(crate) fn is_git_repo(path: &Path) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

pub(crate) fn is_detached(path: &Path) -> bool {
    // `symbolic-ref -q HEAD` exits non-zero on a detached HEAD.
    !git_cmd_status(path, &["symbolic-ref", "-q", "HEAD"])
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The current branch name, or `<detached-SHORTSHA>` on a detached HEAD.
///
/// The branch name comes from `git symbolic-ref`, which also works on a branch
/// that has no commits yet.
pub(crate) fn branch_display(path: &Path) -> io::Result<String> {
    if is_detached(path) {
        let o = git_c(path, &["rev-parse", "--short", "HEAD"])?;
        if !o.status.success() {
            return Err(io::Error::other("git rev-parse failed"));
        }
        let short = String::from_utf8_lossy(&o.stdout).trim().to_string();
        return Ok(format!("<detached-{}>", short));
    }
    let o = git_c(path, &["symbolic-ref", "--short", "-q", "HEAD"])?;
    if !o.status.success() {
        return Err(io::Error::other("git symbolic-ref failed"));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Creates an empty directory for one test and returns its path.
    fn scratch_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "git-ex-git-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let o = git_c(dir, args).unwrap();
        assert!(
            o.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    #[test]
    fn branch_display_names_the_branch_of_a_repo_with_no_commits() {
        let dir = scratch_dir("unborn");
        git(&dir, &["init", "-q", "-b", "main"]);
        let label = branch_display(&dir);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(label.unwrap(), "main");
    }

    #[test]
    fn branch_display_labels_a_detached_head_with_its_short_hash() {
        let dir = scratch_dir("detached");
        git(&dir, &["init", "-q", "-b", "main"]);
        git(
            &dir,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "first",
            ],
        );
        git(&dir, &["checkout", "-q", "--detach"]);
        let short = git_c(&dir, &["rev-parse", "--short", "HEAD"]).unwrap();
        let short = String::from_utf8_lossy(&short.stdout).trim().to_string();
        let label = branch_display(&dir);
        std::fs::remove_dir_all(&dir).ok();
        assert!(!short.is_empty());
        assert_eq!(label.unwrap(), format!("<detached-{short}>"));
    }
}
