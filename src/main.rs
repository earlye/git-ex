mod worktree;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "git-ex", about = "Git extensions CLI")]
struct Cli {
    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Subcommand)]
enum TopCommand {
    /// Worktree-related commands
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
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

fn worktree_cd_func(shell: Option<String>, name: &str) -> Result<String, String> {
    // bash and zsh accept identical function syntax; resolve_shell exists to reject
    // anything else (e.g. fish) with a clear error rather than emitting broken output.
    resolve_shell(shell)?;
    let exe = std::env::current_exe()
        .map_err(|e| format!("failed to determine current executable path: {e}"))?;
    Ok(format!(
        r#"{name}() {{ cd "$("{}" worktree cd "$1")"; }}"#,
        exe.display()
    ))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        TopCommand::Worktree { command } => match command {
            WorktreeCommand::Cd { pattern } => {
                worktree::find_worktree_path(&pattern).map(|p| p.display().to_string())
            }
            WorktreeCommand::CdFunc { shell, name } => worktree_cd_func(shell, &name),
        },
    };

    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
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
        assert!(worktree_cd_func(Some("fish".to_string()), "gcd").is_err());
    }

    #[test]
    fn cd_func_embeds_name_and_exe_path() {
        let script = worktree_cd_func(Some("zsh".to_string()), "mycd").unwrap();
        assert!(script.starts_with("mycd()"));
        let exe = std::env::current_exe().unwrap();
        assert!(script.contains(&exe.display().to_string()));
    }

    #[test]
    fn cd_func_output_is_valid_bash_syntax() {
        let script = worktree_cd_func(Some("bash".to_string()), "gcd").unwrap();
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
}
