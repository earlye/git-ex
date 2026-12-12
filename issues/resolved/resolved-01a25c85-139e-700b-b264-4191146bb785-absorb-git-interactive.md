# Take over git-interactive's subcommands and retire the git-interactive repo

## Context

The user wants git-ex to absorb the subcommands that currently live in
the separate git-interactive repo
(`/Users/earlye/Documents/github.com/earlye/git-interactive`, remote
`git@github.com:earlye/git-interactive.git`), and then to retire that
repo.

git-interactive is a monorepo of separate Rust binaries. A small
dispatcher, `git-interactive`, follows git's own discovery pattern:
`git interactive <name>` runs any `git-interactive-<name>` executable
that it finds on `$PATH`. It currently ships three plugins:

| Plugin | Lines of `main.rs` | What it does |
|---|---|---|
| `git-interactive-signing-key` | 218 | Interactively change the GPG signing key for the current repo, or globally with `--global` |
| `git-interactive-repos` | 572 | List sibling directories as git repos, with branch and dirty state, plus quick actions |
| `git-interactive-repo` | 1860 | Branch and status UI for one repository (optional `PATH`, default `.`) |
| `git-interactive` (dispatcher) | 89 | Finds and runs `git-interactive-*` on `$PATH` |

Each plugin has its own `Cargo.toml`, `Makefile`, and `README.md` under
`src/<name>/`.

## Decisions

- **Command placement:** the commands become top-level git-ex
  subcommands, not a `git-ex interactive` group. Because git runs any
  `git-<name>` on `$PATH` as `git <name>`, this means that
  `git ex signing-key`, `git ex repos`, and `git ex repo` work once this
  issue is done.
- **Dispatcher:** the `git-interactive` dispatcher and its
  `git-interactive-*` plugin discovery are not ported. git's own
  plugin system already finds `git-ex`, so git-ex does not need a
  second layer of discovery.
- **Installation:** `cargo install --path .`, the same as git-ex today.
  The Homebrew formula and release workflow in git-interactive only
  ever had one real user (the repo owner), so no migration path is
  needed for Homebrew users.
- **Retiring the old repo:** update git-interactive's README to point
  at git-ex, then archive the repo on GitHub.
- **Out of scope:** a release workflow or Homebrew formula for git-ex.

## Relevant files

- `src/main.rs:15` — git-ex's `TopCommand` enum, where new subcommands
  would be added alongside `Worktree`.
- `../git-interactive/README.md` — overview of the plugin architecture
  and the current plugin list.
- `../git-interactive/src/git-interactive*/src/main.rs` — the code to
  port.
