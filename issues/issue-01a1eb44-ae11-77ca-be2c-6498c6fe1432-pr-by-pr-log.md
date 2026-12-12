# git-ex log: show history PR-by-PR instead of commit-by-commit

## Context

Add a `git-ex log` subcommand that presents history one pull request at
a time rather than one commit at a time. The goal is to let people read
the history of a branch at the level of "what changes landed" without
needing to squash commits on merge. Squashing makes history readable
but discards the individual commits; a PR-level view would keep the
full commit history while still giving humans a readable summary.

## Relevant files

- `src/main.rs:15` — `TopCommand` enum; a new `Log` subcommand would be
  added here alongside `Worktree`.
- `src/main.rs:147` — command dispatch.

## Grill Log

### 2026-12-11

- Q: How does `git-ex log` decide what a PR is? — A: Local git first, following first parents: a merge commit is a PR (number and title parsed from the merge message), a non-merge commit whose subject ends in `(#N)` is a squash-merged PR, and any other non-merge commit is a direct push shown as its own entry. An opt-in flag fills in gaps (for example rebase-merged PRs) from the GitHub API, but only when the remote is a GitHub repo. GitHub is detected by finding `https://github.com/` or `git@github.com` in the remote definition; for any other remote the API is not there and is not consulted.
- Q: How does `git-ex` talk to GitHub when the flag is given? — A: It calls the REST API directly from Rust with an HTTP client crate. It does not run the `gh` CLI, because the user does not want to need `gh` installed and logged in. A separate issue (`issue-01a266a4-456f-771b-89ba-af205b5f1a22-gh-login-command.md`) tracks a `git-ex gh login` command that obtains the token.

### 2026-12-12

- Q: Where does `git-ex log` get its GitHub token, given that `git-ex gh login` is a separate issue? — A: The GitHub lookup is built in this issue. It reads `GH_TOKEN`, then `GITHUB_TOKEN`, and sends the request without a token if neither is set (public repos still work, at the anonymous rate limit). The token stored by `git-ex gh login` becomes one more source when that command lands. This issue does not wait for it.
- Q: What does one entry look like? — A: The default is one line per entry (PR number and title; direct pushes show the commit subject). `--details` switches to the detailed view: a line with the main-line commit hash, date and author, then the PR's own commits indented beneath it when there is more than one. Newest first, as in `git log`. The flag is `--details` and not `--oneline` because the one-line view is the default.
