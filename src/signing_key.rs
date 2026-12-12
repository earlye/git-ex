//! `git-ex signing-key` — interactively select a GPG signing key for git commits.

use std::io::{self, stdout};
use std::process::{Command, Stdio};

use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    TerminalOptions, Viewport,
    prelude::*,
    widgets::{List, ListItem, ListState},
};

#[derive(clap::Args)]
pub struct Args {
    /// Write to global git config instead of local (signing key, commit signing, and user.email)
    #[arg(long, conflicts_with = "local")]
    global: bool,

    /// Write to local git config (default)
    #[arg(long)]
    local: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct GpgKey {
    key_id: String,
    uid: String,
}

fn get_gpg_keys() -> io::Result<Vec<GpgKey>> {
    let output = Command::new("gpg")
        .args(["--list-secret-keys", "--keyid-format", "long"])
        .output()
        .map_err(|e| io::Error::new(e.kind(), format!("failed to run gpg: {e}")))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "gpg --list-secret-keys failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(parse_gpg_keys(&String::from_utf8_lossy(&output.stdout)))
}

/// Parses `gpg --list-secret-keys --keyid-format long` output into one entry
/// per secret key, with the first uid of that key.
fn parse_gpg_keys(stdout: &str) -> Vec<GpgKey> {
    let mut keys = Vec::new();
    let mut current_key_id: Option<String> = None;

    for line in stdout.lines() {
        // Lines like: "sec   rsa4096/ABCD1234EFGH5678 2023-01-01 [SC]"
        if line.starts_with("sec")
            && let Some(key_part) = line.split_whitespace().nth(1)
            && let Some(key_id) = key_part.split('/').nth(1)
        {
            current_key_id = Some(key_id.to_string());
        }
        // Lines like: "uid           [ultimate] John Doe <john@example.com>"
        if line.contains("uid")
            && line.contains("[")
            && let Some(key_id) = current_key_id.take()
        {
            let uid = line
                .split_once(']')
                .map(|(_, rest)| rest.trim().to_string())
                .unwrap_or_default();
            keys.push(GpgKey { key_id, uid });
        }
    }

    keys
}

fn get_current_signing_key(global: bool) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.args(["config"]);
    if global {
        cmd.arg("--global");
    }
    cmd.arg("user.signingkey");

    let output = cmd.output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        None
    }
}

/// Returns the email address in the `<...>` of a gpg uid such as `Ada <ada@example.com>`.
fn email_from_uid(uid: &str) -> Option<&str> {
    let (_, rest) = uid.rsplit_once('<')?;
    let (email, _) = rest.split_once('>')?;
    let email = email.trim();
    (!email.is_empty()).then_some(email)
}

fn set_git_config(name: &str, value: &str, global: bool) -> io::Result<()> {
    let mut cmd = Command::new("git");
    cmd.args(["config"]);
    if global {
        cmd.arg("--global");
    }
    cmd.args([name, value]);

    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| io::Error::new(e.kind(), format!("failed to run git: {e}")))?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "git config {name} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Points git at `key`: sets the signing key, turns on commit signing, and sets `user.email` to
/// the key's email so that signatures match the commit author.
/// Each setting is reported as soon as it is written, so a later failure still shows what changed.
fn apply_key(key: &GpgKey, global: bool) -> io::Result<()> {
    let scope = if global { "global" } else { "local" };
    set_git_config("user.signingkey", &key.key_id, global)?;
    println!("Set {scope} user.signingkey to {}", key.key_id);
    set_git_config("commit.gpgsign", "true", global)?;
    println!("Set {scope} commit.gpgsign to true");
    match email_from_uid(&key.uid) {
        Some(email) => {
            set_git_config("user.email", email, global)?;
            println!("Set {scope} user.email to {email}");
        }
        None => println!("Key has no email in its uid; user.email left unchanged"),
    }
    Ok(())
}

pub fn run(args: Args) -> io::Result<()> {
    let keys = get_gpg_keys()?;
    if keys.is_empty() {
        return Err(io::Error::other("No GPG secret keys found."));
    }

    let current_key = get_current_signing_key(args.global);

    let initial_index = current_key
        .as_ref()
        .and_then(|ck| keys.iter().position(|k| k.key_id == *ck))
        .unwrap_or(0);

    enable_raw_mode()?;
    let backend = CrosstermBackend::new(stdout());
    let options = TerminalOptions {
        viewport: Viewport::Inline(keys.len() as u16),
    };
    let mut terminal = Terminal::with_options(backend, options)?;

    let mut list_state = ListState::default();
    list_state.select(Some(initial_index));

    let result = run_app(&mut terminal, &keys, &mut list_state, &current_key);

    terminal.clear()?;
    disable_raw_mode()?;

    match result {
        Ok(Some(selected_index)) => {
            let selected_key = &keys[selected_index];
            apply_key(selected_key, args.global)?;
        }
        Ok(None) => {
            println!("Cancelled.");
        }
        Err(e) => return Err(e),
    }

    Ok(())
}

fn run_app(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    keys: &[GpgKey],
    list_state: &mut ListState,
    current_key: &Option<String>,
) -> io::Result<Option<usize>> {
    loop {
        terminal.draw(|frame| {
            let area = frame.area();

            let items: Vec<ListItem> = keys
                .iter()
                .map(|key| {
                    let is_current = current_key.as_ref() == Some(&key.key_id);
                    let marker = if is_current { " ← current" } else { "" };
                    let content = format!("{} {}{}", key.key_id, key.uid, marker);
                    ListItem::new(content)
                })
                .collect();

            let list = List::new(items)
                .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
                .highlight_symbol("> ");

            frame.render_stateful_widget(list, area, list_state);
        })?;

        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => return Ok(None),
                KeyCode::Char('c') if key.modifiers.contains(event::KeyModifiers::CONTROL) => {
                    return Ok(None);
                }
                KeyCode::Up => {
                    let i = list_state.selected().unwrap_or(0);
                    let new_i = if i == 0 { keys.len() - 1 } else { i - 1 };
                    list_state.select(Some(new_i));
                }
                KeyCode::Down => {
                    let i = list_state.selected().unwrap_or(0);
                    let new_i = if i >= keys.len() - 1 { 0 } else { i + 1 };
                    list_state.select(Some(new_i));
                }
                KeyCode::Enter => {
                    return Ok(list_state.selected());
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key_id: &str, uid: &str) -> GpgKey {
        GpgKey {
            key_id: key_id.to_string(),
            uid: uid.to_string(),
        }
    }

    #[test]
    fn parses_two_keys() {
        let out = "\
/home/me/.gnupg/pubring.kbx
---------------------------
sec   rsa4096/AAAA1111BBBB2222 2023-01-01 [SC]
      0123456789ABCDEF0123456789ABCDEFAAAA1111
uid                 [ultimate] Ada Example <ada@example.com>
ssb   rsa4096/CCCC3333DDDD4444 2023-01-01 [E]

sec   ed25519/EEEE5555FFFF6666 2024-02-02 [SC]
      FEDCBA9876543210FEDCBA9876543210EEEE5555
uid                 [ unknown] Bob Example <bob@example.com>
";
        assert_eq!(
            parse_gpg_keys(out),
            vec![
                key("AAAA1111BBBB2222", "Ada Example <ada@example.com>"),
                key("EEEE5555FFFF6666", "Bob Example <bob@example.com>"),
            ]
        );
    }

    #[test]
    fn a_key_with_two_uids_is_listed_once_with_its_first_uid() {
        let out = "\
sec   rsa4096/AAAA1111BBBB2222 2023-01-01 [SC]
      0123456789ABCDEF0123456789ABCDEFAAAA1111
uid                 [ultimate] Ada Example <ada@example.com>
uid                 [ultimate] Ada Example <ada@work.example.com>
ssb   rsa4096/CCCC3333DDDD4444 2023-01-01 [E]
";
        assert_eq!(
            parse_gpg_keys(out),
            vec![key("AAAA1111BBBB2222", "Ada Example <ada@example.com>")]
        );
    }

    #[test]
    fn parses_a_sec_line_with_an_expiry_date() {
        let out = "\
sec   rsa4096/AAAA1111BBBB2222 2023-01-01 [SC] [expires: 2027-01-01]
      0123456789ABCDEF0123456789ABCDEFAAAA1111
uid                 [ultimate] Ada Example <ada@example.com>
";
        assert_eq!(
            parse_gpg_keys(out),
            vec![key("AAAA1111BBBB2222", "Ada Example <ada@example.com>")]
        );
    }

    #[test]
    fn a_uid_that_contains_a_closing_bracket_is_kept_whole() {
        let out = "\
sec   rsa4096/AAAA1111BBBB2222 2023-01-01 [SC]
      0123456789ABCDEF0123456789ABCDEFAAAA1111
uid                 [ultimate] Ada [Work] <ada@example.com>
";
        assert_eq!(
            parse_gpg_keys(out),
            vec![key("AAAA1111BBBB2222", "Ada [Work] <ada@example.com>")]
        );
    }

    #[test]
    fn parses_sec_lines_that_mark_an_offline_or_smartcard_key() {
        let out = "\
sec#  rsa4096/AAAA1111BBBB2222 2023-01-01 [SC]
      0123456789ABCDEF0123456789ABCDEFAAAA1111
uid                 [ultimate] Ada Example <ada@example.com>
ssb   rsa4096/CCCC3333DDDD4444 2023-01-01 [E]

sec>  ed25519/EEEE5555FFFF6666 2024-02-02 [SC]
      FEDCBA9876543210FEDCBA9876543210EEEE5555
      Card serial no. = 0006 12345678
uid                 [ultimate] Bob Example <bob@example.com>
";
        assert_eq!(
            parse_gpg_keys(out),
            vec![
                key("AAAA1111BBBB2222", "Ada Example <ada@example.com>"),
                key("EEEE5555FFFF6666", "Bob Example <bob@example.com>"),
            ]
        );
    }

    #[test]
    fn extracts_the_email_from_a_uid() {
        assert_eq!(
            email_from_uid("Early Ehlinger <earlye@gmail.com>"),
            Some("earlye@gmail.com")
        );
        assert_eq!(email_from_uid("Ada (work) <a@b.c> "), Some("a@b.c"));
        assert_eq!(email_from_uid("No Email"), None);
        assert_eq!(email_from_uid("Empty <>"), None);
    }

    #[test]
    fn empty_output_has_no_keys() {
        assert_eq!(parse_gpg_keys(""), Vec::new());
    }
}
