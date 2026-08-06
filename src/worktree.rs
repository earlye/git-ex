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
                entries.push(WorktreeEntry {
                    path,
                    branch: branch.take(),
                });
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
        entries.push(WorktreeEntry {
            path,
            branch: branch.take(),
        });
    }
    entries
}

/// Picks the worktree whose branch name matches `pattern`, returning its path.
/// On multiple matches, the lexicographically first branch name wins.
fn select_worktree(
    entries: Vec<WorktreeEntry>,
    pattern_str: &str,
    pattern: &glob::Pattern,
) -> Result<PathBuf, String> {
    let mut matches: Vec<WorktreeEntry> = entries
        .into_iter()
        .filter(|entry| {
            entry
                .branch
                .as_deref()
                .is_some_and(|branch| pattern.matches(branch))
        })
        .collect();

    if matches.is_empty() {
        return Err(format!("no worktree branch matching {pattern_str:?}"));
    }

    matches.sort_by(|a, b| a.branch.cmp(&b.branch));
    Ok(matches.remove(0).path)
}

fn list_worktree_entries() -> Result<Vec<WorktreeEntry>, String> {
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

    let stdout = String::from_utf8(output.stdout)
        .map_err(|e| format!("`git worktree list --porcelain` produced non-UTF-8 output: {e}"))?;

    Ok(parse_porcelain(&stdout))
}

/// Finds the worktree whose branch name matches `pattern` as a glob, returning its path.
/// On multiple matches, the lexicographically first branch name wins.
pub fn find_worktree_path(pattern: &str) -> Result<PathBuf, String> {
    let glob_pattern = glob::Pattern::new(pattern)
        .map_err(|e| format!("invalid glob pattern {pattern:?}: {e}"))?;

    select_worktree(list_worktree_entries()?, pattern, &glob_pattern)
}

fn branch_names(entries: Vec<WorktreeEntry>) -> Vec<String> {
    entries
        .into_iter()
        .filter_map(|entry| entry.branch)
        .collect()
}

/// Lists the branch names of all worktrees, excluding worktrees with no
/// checked-out branch (detached HEAD, bare worktrees), for shell completion.
pub fn list_branches() -> Result<Vec<String>, String> {
    Ok(branch_names(list_worktree_entries()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "worktree /repo\nHEAD aaaa\nbranch refs/heads/main\n\nworktree /repo/.claude/worktrees/foo-bar\nHEAD bbbb\nbranch refs/heads/foo-bar\n\nworktree /repo/.claude/worktrees/foo-baz\nHEAD cccc\nbranch refs/heads/foo-baz\n\nworktree /repo/detached\nHEAD dddd\ndetached\n";

    #[test]
    fn branch_filter_excludes_detached_worktrees() {
        let branches = branch_names(parse_porcelain(SAMPLE));
        assert_eq!(branches, vec!["main", "foo-bar", "foo-baz"]);
    }

    #[test]
    fn branch_names_of_no_worktrees_is_empty() {
        assert_eq!(branch_names(Vec::new()), Vec::<String>::new());
    }

    #[test]
    fn parses_branches_and_paths() {
        let entries = parse_porcelain(SAMPLE);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].path, PathBuf::from("/repo"));
        assert_eq!(entries[0].branch.as_deref(), Some("main"));
        assert_eq!(entries[3].branch, None);
    }

    #[test]
    fn select_worktree_matches_exact_branch_with_no_glob_metacharacters() {
        let entries = parse_porcelain(SAMPLE);
        let pattern = glob::Pattern::new("main").unwrap();
        let path = select_worktree(entries, "main", &pattern).unwrap();
        assert_eq!(path, PathBuf::from("/repo"));
    }

    #[test]
    fn select_worktree_picks_lexicographically_first_path_on_ambiguous_match() {
        let entries = parse_porcelain(SAMPLE);
        let pattern = glob::Pattern::new("foo*").unwrap();
        let path = select_worktree(entries, "foo*", &pattern).unwrap();
        assert_eq!(path, PathBuf::from("/repo/.claude/worktrees/foo-bar"));
    }

    #[test]
    fn select_worktree_errors_on_no_match() {
        let entries = parse_porcelain(SAMPLE);
        let pattern = glob::Pattern::new("nonexistent*").unwrap();
        assert!(select_worktree(entries, "nonexistent*", &pattern).is_err());
    }

    #[test]
    fn select_worktree_never_matches_a_detached_worktree() {
        let entries = parse_porcelain(SAMPLE);
        let pattern = glob::Pattern::new("*").unwrap();
        let path = select_worktree(entries, "*", &pattern).unwrap();
        assert_ne!(path, PathBuf::from("/repo/detached"));
    }

    #[test]
    fn invalid_glob_pattern_is_rejected() {
        assert!(glob::Pattern::new("[").is_err());
    }
}
