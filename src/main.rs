mod git;
mod log;
mod repo;
mod repos;
mod signing_key;
mod tui;
mod worktree;

use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "git-ex", about = "Git extensions CLI")]
struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Subcommand)]
enum TopCommand {
    /// Show history one pull request at a time
    Log {
        /// Revision to start from
        #[arg(default_value = "HEAD")]
        revision: String,
        /// Limit the number of entries shown
        #[arg(short = 'n', long = "count")]
        count: Option<usize>,
        /// Show hash, date, author and the commits of each pull request
        #[arg(long)]
        details: bool,
        /// Look up pull requests for direct commits through the GitHub API
        #[arg(long)]
        remote: bool,
    },
    /// Worktree-related commands
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Interactively select a GPG signing key for git commits
    SigningKey(signing_key::Args),
    /// List the directories directly under the current directory, with the
    /// branch and dirty state of each git repo
    Repos,
    /// Interactive branch and status for a single git repository
    Repo(repo::Args),
}

#[derive(Subcommand)]
enum WorktreeCommand {
    /// Print the path of the worktree whose branch matches a glob pattern
    Cd {
        /// Glob pattern matched against worktree branch names
        pattern: String,
    },
    /// Print a shell function definition that wraps `worktree cd` for installation in a shell profile
    CdFunc {
        /// Shell to generate the function for: bash or zsh. Defaults to the basename of $SHELL.
        #[arg(long)]
        shell: Option<String>,
        /// Name of the generated shell function
        #[arg(long, default_value = "gcd")]
        name: String,
    },
    /// List worktree branch names, one per line, excluding detached
    /// worktrees (used for shell completion)
    Branches,
}

fn resolve_shell_name(shell: Option<String>, shell_env: Option<String>) -> Result<String, String> {
    let raw = match shell {
        Some(s) => s,
        None => {
            let shell_env =
                shell_env.ok_or_else(|| "no --shell given and $SHELL is not set".to_string())?;
            PathBuf::from(shell_env)
                .file_name()
                .and_then(|f| f.to_str())
                .map(String::from)
                .ok_or_else(|| "could not determine a shell name from $SHELL".to_string())?
        }
    };
    match raw.as_str() {
        "bash" | "zsh" => Ok(raw),
        other => Err(format!(
            "unsupported shell {other:?} (only bash and zsh are supported)"
        )),
    }
}

fn resolve_shell(shell: Option<String>) -> Result<String, String> {
    if shell.is_some() {
        return resolve_shell_name(shell, None);
    }
    match std::env::var("SHELL") {
        Ok(shell_env) => resolve_shell_name(None, Some(shell_env)),
        Err(std::env::VarError::NotPresent) => resolve_shell_name(None, None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("$SHELL is set but is not valid UTF-8".to_string())
        }
    }
}

fn validate_function_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let valid = matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "invalid function name {name:?}: must match [A-Za-z_][A-Za-z0-9_]*"
        ))
    }
}

fn worktree_cd_func(shell: Option<String>, name: &str, exe: &Path) -> Result<String, String> {
    // bash and zsh accept identical function syntax; the completion registration
    // below is currently the only place their syntax diverges.
    let shell = resolve_shell(shell)?;
    validate_function_name(name)?;
    let exe = exe.display();

    let cd_fn = format!(r#"{name}() {{ cd "$("{exe}" worktree cd "$1")"; }}"#);

    let completion = match shell.as_str() {
        // Guarded by $ZSH_VERSION/$BASH_VERSION so that if the shell detected
        // at generation time (via --shell or $SHELL) turns out to differ from
        // the shell this output is actually eval'd in, registration is
        // silently skipped instead of printing errors on every startup.
        "zsh" => format!(
            r#"if [ -n "$ZSH_VERSION" ]; then
_{name}_complete() {{
  (( CURRENT == 2 )) || return
  local -a branches
  branches=(${{(f)"$("{exe}" worktree branches 2>/dev/null)"}})
  (( $#branches )) && compadd -a branches
}}
if (( ! $+functions[compdef] )); then
  autoload -Uz compinit
  compinit -i
fi
(( $+functions[compdef] )) && compdef _{name}_complete {name}
fi"#
        ),
        "bash" => format!(
            r#"if [ -n "$BASH_VERSION" ]; then
_{name}_complete() {{
  COMPREPLY=()
  if (( COMP_CWORD == 1 )); then
    local cur=${{COMP_WORDS[COMP_CWORD]}} line
    while IFS= read -r line; do
      [[ $line == "$cur"* ]] && COMPREPLY+=( "$line" )
    done < <("{exe}" worktree branches 2>/dev/null)
  fi
}}
complete -F _{name}_complete {name}
fi"#
        ),
        other => unreachable!("resolve_shell only returns bash or zsh, got {other:?}"),
    };

    Ok(format!("{cd_fn}\n{completion}"))
}

fn format_branches(branches: Vec<String>) -> String {
    branches.join("\n")
}

/// Runs a worktree subcommand, returning the text to print on stdout.
fn run_worktree(command: WorktreeCommand) -> Result<String, String> {
    match command {
        WorktreeCommand::Cd { pattern } => {
            worktree::find_worktree_path(&pattern).map(|p| p.display().to_string())
        }
        WorktreeCommand::CdFunc { shell, name } => std::env::current_exe()
            .map_err(|e| format!("failed to determine current executable path: {e}"))
            .and_then(|exe| worktree_cd_func(shell, &name, &exe)),
        WorktreeCommand::Branches => worktree::list_branches().map(format_branches),
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // The interactive commands draw their own UI and print their own output,
    // so only the log and worktree commands hand back text to print here.
    let result = match cli.command {
        TopCommand::Log {
            revision,
            count,
            details,
            remote,
        } => log::log(&log::Options {
            revision,
            count,
            details,
            remote,
            dir: None,
        })
        .map(|text| println!("{text}")),
        TopCommand::Worktree { command } => run_worktree(command).map(|text| println!("{text}")),
        TopCommand::SigningKey(args) => signing_key::run(args).map_err(|e| e.to_string()),
        TopCommand::Repos => repos::run().map_err(|e| e.to_string()),
        TopCommand::Repo(args) => repo::run(args).map_err(|e| e.to_string()),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("git-ex: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::Stdio;

    /// A path to stand in for the real `git-ex` binary in tests that only
    /// check the generated script's text, never execute it.
    fn dummy_exe() -> PathBuf {
        PathBuf::from("/usr/local/bin/git-ex")
    }

    /// Writes an executable shell script standing in for `git-ex` in tests
    /// that actually run the generated completion function, so those tests
    /// don't depend on the real binary's path or on real git state.
    fn write_stub_exe(label: &str, script_body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "git-ex-stub-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::write(&path, format!("#!/bin/sh\n{script_body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn resolve_shell_name_accepts_explicit_bash_or_zsh() {
        assert_eq!(
            resolve_shell_name(Some("bash".into()), None).unwrap(),
            "bash"
        );
        assert_eq!(resolve_shell_name(Some("zsh".into()), None).unwrap(), "zsh");
    }

    #[test]
    fn resolve_shell_name_rejects_unsupported_explicit_shell() {
        assert!(resolve_shell_name(Some("fish".into()), None).is_err());
    }

    #[test]
    fn resolve_shell_name_falls_back_to_shell_env_basename() {
        assert_eq!(
            resolve_shell_name(None, Some("/usr/bin/zsh".into())).unwrap(),
            "zsh"
        );
    }

    #[test]
    fn resolve_shell_name_errors_when_shell_env_missing() {
        assert!(resolve_shell_name(None, None).is_err());
    }

    #[test]
    fn resolve_shell_name_errors_when_shell_env_basename_unsupported() {
        assert!(resolve_shell_name(None, Some("/bin/fish".into())).is_err());
    }

    #[test]
    fn cd_func_rejects_unsupported_shell() {
        assert!(worktree_cd_func(Some("fish".to_string()), "gcd", &dummy_exe()).is_err());
    }

    #[test]
    fn cd_func_embeds_name_and_exe_path() {
        let exe = dummy_exe();
        let script = worktree_cd_func(Some("zsh".to_string()), "mycd", &exe).unwrap();
        assert!(script.starts_with("mycd()"));
        assert!(script.contains(&exe.display().to_string()));
    }

    #[test]
    fn cd_func_output_is_valid_bash_syntax() {
        let script = worktree_cd_func(Some("bash".to_string()), "gcd", &dummy_exe()).unwrap();
        let mut child = std::process::Command::new("bash")
            .arg("-n")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn bash");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let status = child.wait().unwrap();
        assert!(status.success(), "not valid bash syntax: {script}");
    }

    #[test]
    fn cd_func_bash_output_registers_completion() {
        let script = worktree_cd_func(Some("bash".to_string()), "mycd", &dummy_exe()).unwrap();
        assert!(script.contains("complete -F _mycd_complete mycd"));
        assert!(script.contains("worktree branches"));
    }

    #[test]
    fn cd_func_zsh_output_registers_completion() {
        let script = worktree_cd_func(Some("zsh".to_string()), "mycd", &dummy_exe()).unwrap();
        assert!(script.contains("compdef _mycd_complete mycd"));
        assert!(script.contains("worktree branches"));
    }

    #[test]
    fn cd_func_output_is_valid_zsh_syntax() {
        let script = worktree_cd_func(Some("zsh".to_string()), "gcd", &dummy_exe()).unwrap();
        let mut child = std::process::Command::new("zsh")
            .arg("-n")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn zsh");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let status = child.wait().unwrap();
        assert!(status.success(), "not valid zsh syntax: {script}");
    }

    #[test]
    fn cd_func_zsh_completion_works_without_preloaded_compinit() {
        let script = worktree_cd_func(Some("zsh".to_string()), "gcd", &dummy_exe()).unwrap();
        let full_script = format!("{script}\ntype compdef >/dev/null || exit 1");
        // `compinit -i` writes a .zcompdump under $HOME; point it at a scratch
        // dir instead of the real one so this test doesn't touch dev machines.
        let mut child = std::process::Command::new("zsh")
            .arg("-f") // skip rc files, so compinit/compdef aren't preloaded
            .env("HOME", std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn zsh");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(full_script.as_bytes())
            .unwrap();
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "compdef not registered without preloaded compinit"
        );
    }

    #[test]
    fn cd_func_rejects_invalid_function_name() {
        assert!(worktree_cd_func(Some("bash".to_string()), "not valid", &dummy_exe()).is_err());
        assert!(worktree_cd_func(Some("bash".to_string()), "1cd", &dummy_exe()).is_err());
    }

    #[test]
    fn validate_function_name_accepts_digits_and_underscore() {
        assert!(validate_function_name("cd_2").is_ok());
        assert!(validate_function_name("_foo").is_ok());
    }

    #[test]
    fn format_branches_joins_with_newline() {
        assert_eq!(
            format_branches(vec!["a".to_string(), "b".to_string()]),
            "a\nb"
        );
    }

    #[test]
    fn cd_func_bash_completion_fires_at_first_argument() {
        let exe = write_stub_exe("gate-positive", "printf 'stubbranch\\n'");
        let script = worktree_cd_func(Some("bash".to_string()), "mycd", &exe).unwrap();
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                r#"{script}
COMP_WORDS=(mycd '')
COMP_CWORD=1
_mycd_complete
printf '%s\n' "${{COMPREPLY[@]}}""#
            ))
            .output()
            .expect("failed to run bash");
        std::fs::remove_file(&exe).ok();
        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("stubbranch"),
            "expected the stub branch to be offered at the first argument"
        );
    }

    #[test]
    fn cd_func_bash_completion_filters_by_prefix() {
        let exe = write_stub_exe("prefix", "printf 'stubbranch\\notherbranch\\n'");
        let script = worktree_cd_func(Some("bash".to_string()), "mycd", &exe).unwrap();
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                r#"{script}
COMP_WORDS=(mycd stub)
COMP_CWORD=1
_mycd_complete
printf '%s\n' "${{COMPREPLY[@]}}""#
            ))
            .output()
            .expect("failed to run bash");
        std::fs::remove_file(&exe).ok();
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("stubbranch"), "got: {stdout:?}");
        assert!(!stdout.contains("otherbranch"), "got: {stdout:?}");
    }

    #[test]
    fn cd_func_bash_completion_does_not_execute_command_substitution_in_branch_names() {
        // Git ref names may contain `$`, backticks, and parens, so a branch
        // name is not safe to pass through anything that re-expands it
        // (e.g. `compgen -W "$(...)"`) — verify it's treated as a literal.
        let marker = std::env::temp_dir().join(format!("git-ex-test-pwned-{}", std::process::id()));
        std::fs::remove_file(&marker).ok();
        let malicious = format!("x$(touch {})y", marker.display());
        let exe = write_stub_exe("injection", &format!("printf '%s\\n' '{malicious}'"));
        let script = worktree_cd_func(Some("bash".to_string()), "mycd", &exe).unwrap();
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                r#"{script}
COMP_WORDS=(mycd '')
COMP_CWORD=1
_mycd_complete
printf '%s\n' "${{COMPREPLY[@]}}""#
            ))
            .output()
            .expect("failed to run bash");
        std::fs::remove_file(&exe).ok();
        let marker_created = marker.exists();
        std::fs::remove_file(&marker).ok();
        assert!(
            !marker_created,
            "branch name command substitution executed during completion"
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&malicious),
            "expected the literal branch name to be offered unexpanded"
        );
    }

    #[test]
    fn cd_func_bash_completion_only_fires_at_first_argument() {
        let exe = write_stub_exe("gate-negative", "printf 'stubbranch\\n'");
        let script = worktree_cd_func(Some("bash".to_string()), "mycd", &exe).unwrap();
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                r#"{script}
COMP_WORDS=(mycd foo '')
COMP_CWORD=2
_mycd_complete
printf '%s\n' "${{COMPREPLY[@]}}""#
            ))
            .output()
            .expect("failed to run bash");
        std::fs::remove_file(&exe).ok();
        assert!(output.status.success());
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("stubbranch"),
            "expected no completions past the first argument, got: {:?}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn cd_func_bash_completion_is_silent_when_the_helper_fails() {
        let exe = write_stub_exe("fail", "echo 'stub: not a git repository' >&2; exit 1");
        let script = worktree_cd_func(Some("bash".to_string()), "mycd", &exe).unwrap();
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                r#"{script}
COMP_WORDS=(mycd '')
COMP_CWORD=1
_mycd_complete
printf '%s\n' "${{COMPREPLY[@]}}""#
            ))
            .output()
            .expect("failed to run bash");
        std::fs::remove_file(&exe).ok();
        assert!(output.status.success());
        assert!(
            output.stderr.is_empty(),
            "expected no stderr output when the completion helper fails, got: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.stdout.iter().all(u8::is_ascii_whitespace),
            "expected no completions when the completion helper fails"
        );
    }

    #[test]
    fn cli_parses_worktree_branches_subcommand() {
        let cli = Cli::try_parse_from(["git-ex", "worktree", "branches"]).unwrap();
        assert!(matches!(
            cli.command,
            TopCommand::Worktree {
                command: WorktreeCommand::Branches
            }
        ));
    }

    #[test]
    fn cli_parses_signing_key_subcommand_and_its_flags() {
        let cli = Cli::try_parse_from(["git-ex", "signing-key"]).unwrap();
        assert!(matches!(cli.command, TopCommand::SigningKey(_)));
        assert!(Cli::try_parse_from(["git-ex", "signing-key", "--global"]).is_ok());
        assert!(Cli::try_parse_from(["git-ex", "signing-key", "--local"]).is_ok());
        assert!(Cli::try_parse_from(["git-ex", "signing-key", "--global", "--local"]).is_err());
    }

    #[test]
    fn cli_parses_repos_subcommand() {
        let cli = Cli::try_parse_from(["git-ex", "repos"]).unwrap();
        assert!(matches!(cli.command, TopCommand::Repos));
    }

    #[test]
    fn cli_parses_repo_subcommand_with_optional_path() {
        let cli = Cli::try_parse_from(["git-ex", "repo"]).unwrap();
        assert!(matches!(cli.command, TopCommand::Repo(_)));
        assert!(Cli::try_parse_from(["git-ex", "repo", "some/path"]).is_ok());
        assert!(Cli::try_parse_from(["git-ex", "repo", "a", "b"]).is_err());
    }

    #[test]
    fn validate_function_name_rejects_empty_and_non_ascii() {
        assert!(validate_function_name("").is_err());
        assert!(validate_function_name("café").is_err());
    }

    /// Runs `script` (a completion function plus a `compadd` stub that
    /// records its invocations) in a zsh with no rc files, and returns
    /// whether `compadd` was called.
    fn zsh_compadd_was_called(script: &str, current: u32) -> bool {
        let full_script = format!(
            r#"{script}
compadd() {{ printf 'COMPADD\n'; }}
CURRENT={current}
_mycd_complete"#
        );
        let mut child = std::process::Command::new("zsh")
            .arg("-f") // skip rc files, so compinit/compdef aren't preloaded
            .env("HOME", std::env::temp_dir()) // keep compinit's .zcompdump out of the real $HOME
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn zsh");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(full_script.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        String::from_utf8_lossy(&output.stdout).contains("COMPADD")
    }

    #[test]
    fn cd_func_zsh_completion_only_fires_at_first_position() {
        let exe = write_stub_exe("zsh-gate", "printf 'stubbranch\\n'");
        let script = worktree_cd_func(Some("zsh".to_string()), "mycd", &exe).unwrap();
        let fires_at_first = zsh_compadd_was_called(&script, 2);
        let fires_past_first = zsh_compadd_was_called(&script, 3);
        std::fs::remove_file(&exe).ok();
        assert!(fires_at_first, "expected compadd to be called at CURRENT=2");
        assert!(
            !fires_past_first,
            "expected compadd not to be called at CURRENT=3"
        );
    }

    #[test]
    fn cd_func_zsh_completion_is_silent_when_the_helper_fails() {
        let exe = write_stub_exe("zsh-fail", "echo 'stub: not a git repository' >&2; exit 1");
        let script = worktree_cd_func(Some("zsh".to_string()), "mycd", &exe).unwrap();
        let full_script = format!(
            r#"{script}
compadd() {{ printf 'COMPADD\n'; }}
CURRENT=2
_mycd_complete"#
        );
        let mut child = std::process::Command::new("zsh")
            .arg("-f")
            .env("HOME", std::env::temp_dir()) // keep compinit's .zcompdump out of the real $HOME
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn zsh");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(full_script.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        std::fs::remove_file(&exe).ok();
        assert!(
            output.stderr.is_empty(),
            "expected no stderr output when the completion helper fails, got: {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
