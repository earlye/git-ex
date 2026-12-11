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
