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

git-interactive is also distributed: there is a Homebrew formula
template (`homebrew/git-interactive.rb.template`, installed via
`brew tap earlye/tap` and `brew install git-interactive`) and a GitHub
Actions release workflow (`.github/workflows/release.yml`) that builds
on every push to `main`. git-ex has neither of these yet.

## Open questions

These were not discussed; they need answers before implementation.

- Where the commands land in git-ex's CLI: under one `git-ex
  interactive` group, or as top-level subcommands (`git-ex repos`,
  `git-ex signing-key`, and so on).
- Whether git-ex keeps the `$PATH` plugin discovery that the dispatcher
  provides, or drops it.
- How existing Homebrew users move over: a final git-interactive
  release that points at git-ex, a deprecation notice in the formula,
  or simply removing the formula from `earlye/tap`.
- What "retire" means for the GitHub repo: archive it, or add a README
  pointer to git-ex first.
- Whether git-ex needs its own release workflow and Homebrew formula as
  part of this work, or as a separate issue.

## Relevant files

- `src/main.rs:15` — git-ex's `TopCommand` enum, where new subcommands
  would be added alongside `Worktree`.
- `../git-interactive/README.md` — overview of the plugin architecture
  and the current plugin list.
- `../git-interactive/src/git-interactive*/src/main.rs` — the code to
  port.
- `../git-interactive/homebrew/git-interactive.rb.template` and
  `../git-interactive/.github/workflows/release.yml` — the
  distribution setup that retiring the repo affects.
