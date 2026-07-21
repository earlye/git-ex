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

fn resolve_shell(shell: Option<String>) -> Result<String, String> {
    let raw = match shell {
        Some(s) => s,
        None => {
            let shell_env = std::env::var("SHELL")
                .map_err(|_| "no --shell given and $SHELL is not set".to_string())?;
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

fn worktree_cd_func(shell: Option<String>, name: &str) -> Result<String, String> {
    // bash and zsh accept identical function syntax; resolve_shell exists to reject
    // anything else (e.g. fish) with a clear error rather than emitting broken output.
    resolve_shell(shell)?;
    let exe = std::env::current_exe()
        .map_err(|e| format!("failed to determine current executable path: {e}"))?;
    Ok(format!(
        r#"{name}() {{ cd "$("{}" worktree cd "$1")" }}"#,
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
