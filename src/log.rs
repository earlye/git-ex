use std::path::PathBuf;
use std::process::Command;

const FIELD_SEP: char = '\x1f';
const RECORD_SEP: char = '\x1e';

#[derive(Debug, PartialEq)]
enum Kind {
    /// A pull request; `merge` is true when it landed as a merge commit.
    Pr {
        number: u64,
        title: String,
        merge: bool,
    },
    Direct {
        subject: String,
    },
}

#[derive(Debug)]
struct Entry {
    hash: String,
    date: String,
    author: String,
    kind: Kind,
    /// Commits brought in by the PR (merge PRs only), oldest first: (short hash, subject).
    commits: Vec<(String, String)>,
}

pub struct Options {
    pub revision: String,
    pub count: Option<usize>,
    pub details: bool,
    pub remote: bool,
    /// Directory to run git in; the current directory when `None`.
    pub dir: Option<PathBuf>,
}

fn run_git(dir: &Option<PathBuf>, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new("git");
    if let Some(dir) = dir {
        command.arg("-C").arg(dir);
    }
    let output = command
        .args(args)
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Extracts N from `Merge pull request #N from ...`.
fn parse_merge_pr_number(subject: &str) -> Option<u64> {
    let rest = subject.strip_prefix("Merge pull request #")?;
    let (digits, tail) = rest.split_once(' ')?;
    if !tail.starts_with("from ") {
        return None;
    }
    digits.parse().ok()
}

/// Splits a squash-merge subject `Title (#N)` into its title and number.
fn parse_squash_subject(subject: &str) -> Option<(String, u64)> {
    let rest = subject.trim_end().strip_suffix(')')?;
    let (title, digits) = rest.rsplit_once("(#")?;
    let number = digits.parse().ok()?;
    Some((title.trim_end().to_string(), number))
}

fn classify(parent_count: usize, subject: &str, body: &str) -> Kind {
    if parent_count > 1 {
        if let Some(number) = parse_merge_pr_number(subject) {
            let title = body
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or(subject)
                .to_string();
            return Kind::Pr {
                number,
                title,
                merge: true,
            };
        }
    } else if parent_count == 1
        && let Some((title, number)) = parse_squash_subject(subject)
    {
        return Kind::Pr {
            number,
            title,
            merge: false,
        };
    }
    Kind::Direct {
        subject: subject.to_string(),
    }
}

fn parse_log_output(output: &str) -> Result<Vec<(Entry, usize)>, String> {
    let mut entries = Vec::new();
    for record in output.split(RECORD_SEP) {
        let record = record.trim_start_matches('\n');
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split(FIELD_SEP).collect();
        let [hash, parents, date, author, subject, body] = fields[..] else {
            return Err(format!("unexpected git log record: {record:?}"));
        };
        let parent_count = parents.split_whitespace().count();
        entries.push((
            Entry {
                hash: hash.to_string(),
                date: date.to_string(),
                author: author.to_string(),
                kind: classify(parent_count, subject, body),
                commits: Vec::new(),
            },
            parent_count,
        ));
    }
    Ok(entries)
}

fn load_entries(opts: &Options) -> Result<Vec<(Entry, usize)>, String> {
    let format = "--format=%H%x1f%P%x1f%as%x1f%an%x1f%s%x1f%b%x1e";
    let mut args = vec!["log", "--first-parent", format];
    let limit;
    if let Some(n) = opts.count {
        limit = format!("-n{n}");
        args.push(&limit);
    }
    args.push(&opts.revision);
    args.push("--");
    parse_log_output(&run_git(&opts.dir, &args)?)
}

fn merged_commits(dir: &Option<PathBuf>, hash: &str) -> Result<Vec<(String, String)>, String> {
    let range = format!("{hash}^1..{hash}^2");
    let out = run_git(dir, &["log", "--reverse", "--format=%h%x1f%s", &range])?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once(FIELD_SEP))
        .map(|(h, s)| (h.to_string(), s.to_string()))
        .collect())
}

fn is_github_url(url: &str) -> bool {
    url.contains("https://github.com/") || url.contains("git@github.com")
}

/// Extracts (owner, repo) from a GitHub remote URL.
fn parse_owner_repo(url: &str) -> Result<(String, String), String> {
    let url = url.trim();
    let path = url
        .split_once("github.com/")
        .or_else(|| url.split_once("github.com:"))
        .map(|(_, p)| p)
        .ok_or_else(|| format!("cannot find owner/repo in remote URL {url:?}"))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    match path.split('/').collect::<Vec<_>>()[..] {
        [owner, repo] if !owner.is_empty() && !repo.is_empty() => {
            Ok((owner.to_string(), repo.to_string()))
        }
        _ => Err(format!("cannot find owner/repo in remote URL {url:?}")),
    }
}

/// Picks the merged pull request from a `commits/{sha}/pulls` response.
fn parse_pulls_response(json: &str) -> Result<Option<(u64, String)>, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid GitHub API response: {e}"))?;
    let pulls = value
        .as_array()
        .ok_or_else(|| "unexpected GitHub API response: expected a JSON array".to_string())?;
    for pull in pulls {
        if pull.get("merged_at").is_none_or(|m| m.is_null()) {
            continue;
        }
        let number = pull
            .get("number")
            .and_then(|n| n.as_u64())
            .ok_or_else(|| "GitHub API pull request has no number".to_string())?;
        let title = pull
            .get("title")
            .and_then(|t| t.as_str())
            .ok_or_else(|| "GitHub API pull request has no title".to_string())?;
        return Ok(Some((number, title.to_string())));
    }
    Ok(None)
}

fn pick_token(gh_token: Option<String>, github_token: Option<String>) -> Option<String> {
    [gh_token, github_token]
        .into_iter()
        .flatten()
        .find(|t| !t.is_empty())
}

fn fetch_pr(
    owner: &str,
    repo: &str,
    hash: &str,
    token: Option<&str>,
) -> Result<Option<(u64, String)>, String> {
    let url = format!("https://api.github.com/repos/{owner}/{repo}/commits/{hash}/pulls");
    let mut request = ureq::get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", "git-ex");
    if let Some(token) = token {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }
    let mut response = request
        .call()
        .map_err(|e| format!("GitHub API request for {url} failed: {e}"))?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("failed to read GitHub API response for {url}: {e}"))?;
    parse_pulls_response(&body)
}

fn resolve_remote(dir: &Option<PathBuf>, entries: &mut [(Entry, usize)]) -> Result<(), String> {
    let url = run_git(dir, &["remote", "get-url", "origin"])
        .map_err(|e| format!("--remote needs an `origin` remote: {e}"))?;
    let url = url.trim();
    if !is_github_url(url) {
        return Err(format!(
            "--remote only supports GitHub, but origin is {url:?}"
        ));
    }
    let (owner, repo) = parse_owner_repo(url)?;
    let token = pick_token(
        std::env::var("GH_TOKEN").ok(),
        std::env::var("GITHUB_TOKEN").ok(),
    );
    for (entry, _) in entries.iter_mut() {
        if matches!(entry.kind, Kind::Direct { .. })
            && let Some((number, title)) = fetch_pr(&owner, &repo, &entry.hash, token.as_deref())?
        {
            entry.kind = Kind::Pr {
                number,
                title,
                merge: false,
            };
        }
    }
    Ok(())
}

fn format_entries(entries: &[Entry], details: bool) -> String {
    let mut lines = Vec::new();
    for entry in entries {
        let headline = match &entry.kind {
            Kind::Pr { number, title, .. } => format!("#{number}  {title}"),
            Kind::Direct { subject } => subject.clone(),
        };
        lines.push(headline);
        if details {
            let short: String = entry.hash.chars().take(7).collect();
            let summary = match &entry.kind {
                Kind::Pr { merge: true, .. } if !entry.commits.is_empty() => {
                    format!("({} commits)", entry.commits.len())
                }
                Kind::Pr { .. } => "(1 commit)".to_string(),
                Kind::Direct { .. } => "(direct push)".to_string(),
            };
            lines.push(format!(
                "  {short}  {}  {}  {summary}",
                entry.date, entry.author
            ));
            if entry.commits.len() > 1 {
                for (hash, subject) in &entry.commits {
                    lines.push(format!("    {hash} {subject}"));
                }
            }
        }
    }
    lines.join("\n")
}

pub fn log(opts: &Options) -> Result<String, String> {
    let mut entries = load_entries(opts)?;
    if opts.remote {
        resolve_remote(&opts.dir, &mut entries)?;
    }
    let mut entries: Vec<Entry> = entries.into_iter().map(|(e, _)| e).collect();
    if opts.details {
        for entry in &mut entries {
            if matches!(entry.kind, Kind::Pr { merge: true, .. }) {
                entry.commits = merged_commits(&opts.dir, &entry.hash)?;
            }
        }
    }
    Ok(format_entries(&entries, opts.details))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn merge_subject_yields_pr_number() {
        assert_eq!(
            parse_merge_pr_number("Merge pull request #42 from foo/bar"),
            Some(42)
        );
        assert_eq!(parse_merge_pr_number("Merge branch 'x'"), None);
        assert_eq!(
            parse_merge_pr_number("Merge pull request #x from a/b"),
            None
        );
        assert_eq!(parse_merge_pr_number("Merge pull request #4"), None);
    }

    #[test]
    fn squash_subject_yields_title_and_number() {
        assert_eq!(
            parse_squash_subject("Fix the thing (#12)"),
            Some(("Fix the thing".to_string(), 12))
        );
        assert_eq!(parse_squash_subject("Fix the thing"), None);
        assert_eq!(parse_squash_subject("Fix (#ab)"), None);
        assert_eq!(parse_squash_subject("Fix (#12) later"), None);
    }

    #[test]
    fn classify_merge_pr_uses_first_nonempty_body_line() {
        assert_eq!(
            classify(2, "Merge pull request #7 from a/b", "\nMy title\n\nmore"),
            Kind::Pr {
                number: 7,
                title: "My title".into(),
                merge: true
            }
        );
    }

    #[test]
    fn classify_other_merge_is_direct() {
        assert_eq!(
            classify(2, "Merge branch 'x' (#3)", ""),
            Kind::Direct {
                subject: "Merge branch 'x' (#3)".into()
            }
        );
    }

    #[test]
    fn classify_squash_and_direct() {
        assert_eq!(
            classify(1, "Add it (#5)", ""),
            Kind::Pr {
                number: 5,
                title: "Add it".into(),
                merge: false
            }
        );
        assert_eq!(
            classify(1, "Plain", ""),
            Kind::Direct {
                subject: "Plain".into()
            }
        );
        assert_eq!(
            classify(0, "Root (#1)", ""),
            Kind::Direct {
                subject: "Root (#1)".into()
            }
        );
    }

    #[test]
    fn github_urls_are_detected() {
        assert!(is_github_url("https://github.com/o/r.git"));
        assert!(is_github_url("git@github.com:o/r.git"));
        assert!(!is_github_url("https://gitlab.com/o/r.git"));
        assert!(!is_github_url("/some/local/path"));
    }

    #[test]
    fn owner_repo_parses_from_url_forms() {
        let want = Ok(("o".to_string(), "r".to_string()));
        assert_eq!(parse_owner_repo("https://github.com/o/r.git"), want);
        assert_eq!(parse_owner_repo("https://github.com/o/r"), want);
        assert_eq!(parse_owner_repo("https://github.com/o/r/\n"), want);
        assert_eq!(parse_owner_repo("git@github.com:o/r.git"), want);
        assert!(parse_owner_repo("https://github.com/o").is_err());
        assert!(parse_owner_repo("https://github.com/a/b/c").is_err());
        assert!(parse_owner_repo("https://example.com/o/r").is_err());
    }

    #[test]
    fn pulls_response_picks_merged_pr() {
        let json = r#"[
            {"number": 1, "title": "open one", "merged_at": null},
            {"number": 2, "title": "merged one", "merged_at": "2026-01-01T00:00:00Z"}
        ]"#;
        assert_eq!(
            parse_pulls_response(json).unwrap(),
            Some((2, "merged one".to_string()))
        );
    }

    #[test]
    fn pulls_response_without_merged_pr_is_none() {
        assert_eq!(parse_pulls_response("[]").unwrap(), None);
        assert_eq!(
            parse_pulls_response(r#"[{"number":1,"title":"t","merged_at":null}]"#).unwrap(),
            None
        );
    }

    #[test]
    fn pulls_response_rejects_bad_json_and_shapes() {
        assert!(parse_pulls_response("not json").is_err());
        assert!(parse_pulls_response(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_pulls_response(r#"[{"merged_at":"x","title":"t"}]"#).is_err());
    }

    #[test]
    fn token_prefers_gh_token_then_github_token() {
        assert_eq!(
            pick_token(Some("a".into()), Some("b".into())),
            Some("a".into())
        );
        assert_eq!(pick_token(None, Some("b".into())), Some("b".into()));
        assert_eq!(
            pick_token(Some(String::new()), Some("b".into())),
            Some("b".into())
        );
        assert_eq!(pick_token(None, None), None);
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=Tester", "-c", "user.email=t@example.com"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn temp_repo(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "git-ex-log-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        dir
    }

    fn commit(dir: &Path, file: &str, msg: &str) {
        std::fs::write(dir.join(file), msg).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", msg]);
    }

    fn build_history(dir: &Path) {
        commit(dir, "a", "Initial commit");
        git(dir, &["checkout", "-q", "-b", "feature"]);
        commit(dir, "b", "feature one");
        commit(dir, "c", "feature two");
        git(dir, &["checkout", "-q", "main"]);
        git(
            dir,
            &[
                "merge",
                "--no-ff",
                "-q",
                "feature",
                "-m",
                "Merge pull request #1 from o/feature",
                "-m",
                "Add the feature",
            ],
        );
        commit(dir, "d", "Squashed change (#2)");
        commit(dir, "e", "Direct commit");
    }

    fn opts(dir: &Path, details: bool, count: Option<usize>) -> Options {
        Options {
            revision: "HEAD".into(),
            count,
            details,
            remote: false,
            dir: Some(dir.to_path_buf()),
        }
    }

    #[test]
    fn log_shows_one_line_per_entry() {
        let dir = temp_repo("oneline");
        build_history(&dir);
        let out = log(&opts(&dir, false, None)).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(
            out,
            "Direct commit\n#2  Squashed change\n#1  Add the feature\nInitial commit"
        );
    }

    #[test]
    fn log_limits_entries_with_count() {
        let dir = temp_repo("count");
        build_history(&dir);
        let out = log(&opts(&dir, false, Some(2))).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(out, "Direct commit\n#2  Squashed change");
    }

    #[test]
    fn log_details_lists_merged_commits() {
        let dir = temp_repo("details");
        build_history(&dir);
        let out = log(&opts(&dir, true, None)).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "Direct commit");
        assert!(
            lines[1].ends_with("  Tester  (direct push)"),
            "{}",
            lines[1]
        );
        assert_eq!(lines[2], "#2  Squashed change");
        assert!(lines[3].ends_with("  Tester  (1 commit)"), "{}", lines[3]);
        assert_eq!(lines[4], "#1  Add the feature");
        assert!(lines[5].ends_with("  Tester  (2 commits)"), "{}", lines[5]);
        assert!(lines[6].ends_with(" feature one"), "{}", lines[6]);
        assert!(lines[7].ends_with(" feature two"), "{}", lines[7]);
        assert!(lines[6].starts_with("    "));
        // date is YYYY-MM-DD
        let date = lines[1].split_whitespace().nth(1).unwrap();
        assert_eq!(date.len(), 10);
    }

    #[test]
    fn log_remote_errors_without_origin() {
        let dir = temp_repo("noremote");
        build_history(&dir);
        let mut o = opts(&dir, false, None);
        o.remote = true;
        let out = log(&o);
        std::fs::remove_dir_all(&dir).ok();
        assert!(out.unwrap_err().contains("origin"));
    }

    #[test]
    fn log_remote_errors_for_non_github_origin() {
        let dir = temp_repo("gitlab");
        build_history(&dir);
        git(
            &dir,
            &["remote", "add", "origin", "https://gitlab.com/o/r.git"],
        );
        let mut o = opts(&dir, false, None);
        o.remote = true;
        let out = log(&o);
        std::fs::remove_dir_all(&dir).ok();
        assert!(out.unwrap_err().contains("only supports GitHub"));
    }
}
