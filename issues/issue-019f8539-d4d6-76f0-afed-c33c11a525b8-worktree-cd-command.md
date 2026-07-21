# git-ex: `worktree cd` command (first command in a new Rust git-extensions CLI)

## Context

The user wants to build a new home for git extensions in Rust, structured as a cobra-like CLI
(subcommand-based, similar in spirit to the Go `cobra` library's command tree/UX). The project
does not appear to exist yet in this worktree (`git-ex` repo currently has no tracked code beyond
this issue).

The first command to implement is:

```
git-ex worktree cd {worktree name}
```

Behavior:
1. Run `git worktree list` (presumably via shelling out or using a git library).
2. Find the entry whose worktree matches `{worktree name}`.
3. Echo `cd {worktree directory}` to stdout (i.e. the command prints a `cd` line rather than
   changing directory itself, since a child process cannot change the parent shell's directory).

Intended usage: wrap it in a shell alias/function, e.g.

```
alias gwt=$(git-ex worktree cd "$@")
```

so that running the alias jumps the current shell into the matching worktree's directory. Note:
as written this alias evaluates `git-ex worktree cd "$@"` once at alias-definition time — the user
will likely want a shell function (e.g. `gwt() { cd "$($HOME/.../git-ex worktree cd "$1")"; }` or
similar `eval`/command-substitution wrapper) rather than a literal `alias`, since aliases don't
take `$@` context the way described. Worth confirming the exact shell integration shape when
implementing.

## Open questions / details to nail down during implementation

- How is "`{worktree name}`" matched against `git worktree list` entries — by directory basename,
  by branch name, substring match, or exact match? `git worktree list` output lines look like:
  `/path/to/worktree  abcd123 [branch-name]`.
- What should happen on no match / multiple matches (error message, exit code)?
- Whether to shell out to `git worktree list --porcelain` (more stable to parse) vs. plain output.
- Overall CLI framework choice in Rust (e.g. `clap` with derive API, to get cobra-like
  subcommand ergonomics).
- Project scaffolding: crate name `git-ex`, binary name `git-ex`, repo currently empty of Rust
  source.

## Next steps

- Scaffold a new Rust binary crate (`cargo init` / `cargo new`) using `clap` for the CLI structure.
- Implement `worktree` subcommand with a `cd` sub-subcommand per the behavior above, using
  `git worktree list --porcelain` for reliable parsing.
- Decide and document the shell-integration wrapper (function vs. alias) needed to actually change
  the parent shell's directory.
