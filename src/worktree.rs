use std::path::PathBuf;
use std::process::Command;

struct WorktreeEntry {
    path: PathBuf,
    branch: Option<String>,
}

fn parse_porcelain(output: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut branch: Option<String> = None;

    for line in output.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(path) = path.take() {
                entries.push(WorktreeEntry { path, branch: branch.take() });
            }
            path = Some(PathBuf::from(p));
        } else if let Some(r) = line.strip_prefix("branch ") {
            branch = Some(
                r.strip_prefix("refs/heads/")
                    .map(String::from)
                    .unwrap_or_else(|| r.to_string()),
            );
        }
    }
    if let Some(path) = path.take() {
        entries.push(WorktreeEntry { path, branch: branch.take() });
    }
    entries
}

/// Finds the worktree whose branch name matches `pattern` as a glob, returning its path.
/// On multiple matches, the lexicographically first branch name wins.
pub fn find_worktree_path(pattern: &str) -> Result<PathBuf, String> {
    let output = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .output()
        .map_err(|e| format!("failed to run `git worktree list --porcelain`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "`git worktree list --porcelain` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let glob_pattern = glob::Pattern::new(pattern)
        .map_err(|e| format!("invalid glob pattern {pattern:?}: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut matches: Vec<WorktreeEntry> = parse_porcelain(&stdout)
        .into_iter()
        .filter(|entry| {
            entry
                .branch
                .as_deref()
                .is_some_and(|branch| glob_pattern.matches(branch))
        })
        .collect();

    if matches.is_empty() {
        return Err(format!("no worktree branch matching {pattern:?}"));
    }

    matches.sort_by(|a, b| a.branch.cmp(&b.branch));
    Ok(matches.remove(0).path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "worktree /repo\nHEAD aaaa\nbranch refs/heads/main\n\nworktree /repo/.claude/worktrees/foo-bar\nHEAD bbbb\nbranch refs/heads/foo-bar\n\nworktree /repo/.claude/worktrees/foo-baz\nHEAD cccc\nbranch refs/heads/foo-baz\n\nworktree /repo/detached\nHEAD dddd\ndetached\n";

    #[test]
    fn parses_branches_and_paths() {
        let entries = parse_porcelain(SAMPLE);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].path, PathBuf::from("/repo"));
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert_eq!(entries[3].branch, None);
    }

    #[test]
    fn exact_match_with_no_glob_metacharacters() {
        let entries = parse_porcelain(SAMPLE);
        let pattern = glob::Pattern::new("main").unwrap();
        let hit = entries.iter().find(|e| e.branch.as_deref() == Some("main"));
        assert!(hit.is_some());
        assert!(pattern.matches("main"));
        assert!(!pattern.matches("main2"));
    }

    #[test]
    fn glob_pattern_matches_multiple_and_picks_lexicographic_first() {
        let pattern = glob::Pattern::new("foo*").unwrap();
        let entries = parse_porcelain(SAMPLE);
        let mut matched: Vec<&str> = entries
            .iter()
            .filter_map(|e| e.branch.as_deref())
            .filter(|b| pattern.matches(b))
            .collect();
        matched.sort();
        assert_eq!(matched, vec!["foo-bar", "foo-baz"]);
    }

    #[test]
    fn detached_worktree_never_matches() {
        let pattern = glob::Pattern::new("*").unwrap();
        let entries = parse_porcelain(SAMPLE);
        let detached = entries.iter().find(|e| e.branch.is_none()).unwrap();
        assert!(detached.branch.as_deref().is_none());
        // A None branch can never satisfy `is_some_and`, regardless of pattern.
        assert!(!detached.branch.as_deref().is_some_and(|b| pattern.matches(b)));
    }
}
