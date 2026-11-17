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
