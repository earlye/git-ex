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

## Resolved design decisions

- **Matching**: `{worktree name}` is treated as a glob pattern matched against each worktree's
  **branch name** (from the `branch refs/heads/{name}` line of `git worktree list --porcelain`),
  case-sensitive. No implicit wildcards — `foo*` is a glob, `foo` matches only branch `foo`
  exactly (glob with no metacharacters degenerates to exact match).
- **Ambiguous matches**: if multiple worktrees' branches match the glob, silently pick the first
  match in lexicographic order by branch name (no error, no prompt).
- **No matches**: print an error to stderr and exit with a non-zero exit code.
- **Parsing**: shell out to `git worktree list --porcelain` for stable parsing.
- **CLI framework**: `clap` (derive API) for cobra-like subcommand ergonomics.
- **Project scaffolding**: crate name `git-ex`, binary name `git-ex`, repo currently empty of Rust
  source — needs `cargo init`/`cargo new`.
- **Shell integration**: a shell function (not a literal `alias`, since aliases can't take `$@`
  the way needed), e.g.:
  ```zsh
  gcd() { cd "$(/path/to/git-ex worktree cd "$1")" }
  ```
  Only bash and zsh need to work (no fish support).
- **`cd-func` subcommand**: `git-ex worktree cd-func --shell <bash|zsh> --name <name>` prints the
  shell function definition text to stdout, so a shell profile can install it via
  `eval "$(git-ex worktree cd-func --shell zsh)")` (or bare `$(...)` in statement position, which
  has the same effect).
  - `--name` defaults to `gcd`.
  - `--shell` defaults to the basename of `$SHELL` if omitted; if neither `--shell` nor `$SHELL`
    is set/resolvable, error out (no silent default).
  - `--shell` values other than `bash`/`zsh` are rejected with a clear "unsupported shell" error.
  - The emitted function embeds the **absolute path** of the currently-running `git-ex` binary
    (via `current_exe()`) rather than a bare `git-ex` command — this makes the generated function
    correct regardless of `$PATH` state at profile-load time, and supports installing/switching
    between alternate binary versions without regenerating from a specific `$PATH` entry.
  - `bash` and `zsh` currently emit identical function syntax (`name() { ... }` is valid in both);
    the `--shell` flag still validates against the explicit allow-list rather than accepting
    anything, to fail clearly on unsupported shells like fish.

## Next steps

- Scaffold a new Rust binary crate (`cargo init` / `cargo new`) using `clap` for the CLI structure.
- Implement `worktree cd` sub-subcommand per the matching/error behavior above, using
  `git worktree list --porcelain` for parsing.
- Implement `worktree cd-func` sub-subcommand per the behavior above.

## Grill Log

### 2026-07-21

- Q: How is `{worktree name}` matched against worktree entries? — A: As a glob pattern against
  the branch name (not directory basename), case-sensitive.
- Q: What happens on multiple matches? — A: Pick the first match lexicographically by branch
  name; no error.
- Q: What happens on no match? — A: Error to stderr, non-zero exit code.
- Q: Which shells need the integration wrapper? — A: zsh primarily, bash also fine; fish not
  needed.
- Q: Should there be a way to install the shell function automatically? — A: Yes — add a
  `worktree cd-func --shell <bash|zsh> --name <name>` subcommand that prints the function
  definition for `eval`/command-substitution installation in a shell profile.
- Q: Should the emitted function call bare `git-ex` or an embedded absolute path? — A: Embedded
  absolute path (via `current_exe()`), to support alternate installed versions independent of
  `$PATH`.
- Q: Is `--shell` required on `cd-func`? — A: Defaults to basename of `$SHELL` env var if omitted;
  errors if neither `--shell` nor `$SHELL` resolves to a supported shell.
- Q: Should matching be case-insensitive? — A: No, case-sensitive, consistent with git branch
  name semantics.
