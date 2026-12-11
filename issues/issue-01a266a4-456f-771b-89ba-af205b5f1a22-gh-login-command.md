# git-ex gh login: log in to GitHub

## Context

Add a `git-ex gh login` command that logs the user in to GitHub, so
that `git-ex` holds its own GitHub credentials.

This came out of the grill of the `pr-by-pr-log` issue
(`issue-01a1eb44-ae11-77ca-be2c-6498c6fe1432-pr-by-pr-log.md`). That
grill decided that `git-ex log` calls the GitHub REST API directly from
Rust with an HTTP client crate, instead of running the `gh` CLI as a
child process. The user's reason: they never liked having to have `gh`
installed and logged in. Without `gh`, `git-ex` needs its own way to
obtain a GitHub token and store it.

## Relevant files

- `src/main.rs:15` — `TopCommand` enum; a new `Gh` subcommand with a
  `Login` child would be added here alongside `Worktree`.

## Blocking

- `issue-01a1eb44-ae11-77ca-be2c-6498c6fe1432-pr-by-pr-log.md` — only
  its opt-in GitHub lookup needs a token. Whether that lookup waits for
  this command, or reads a token from the environment in the meantime,
  has not been decided.
