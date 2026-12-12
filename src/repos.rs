//! `git-ex repos` — list the immediate subdirectories of the current directory,
//! with the branch and dirty state of each one that is a git repo.

use std::io::{self, stdout};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::Rect;
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, List, ListItem, ListState};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::git::{branch_display, is_dirty, is_git_repo};
use crate::tui::truncate_to_width;

#[derive(Clone, Debug)]
enum Row {
    Scanning {
        name: String,
    },
    NotGit {
        name: String,
    },
    Git {
        name: String,
        path: PathBuf,
        branch_label: String,
        dirty: bool,
    },
}

enum AppMode {
    TopLevel { list_state: ListState },
}

struct App {
    rows: Vec<Row>,
    mode: AppMode,
    /// Updates from background probes: (index, new row).
    rx: mpsc::Receiver<(usize, Row)>,
}

pub fn run() -> io::Result<()> {
    let cwd = std::env::current_dir()?;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&cwd)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.path())
        .collect();
    entries.sort();

    if entries.is_empty() {
        println!("No subdirectories in {}.", cwd.display());
        return Ok(());
    }

    let (tw, _) = crossterm::terminal::size()?;
    // inner list width ≈ tw − border; content column ≈ inner − 1 for `>` highlight prefix
    let min_content = tw.saturating_sub(2).saturating_sub(1);
    if min_content < 1 {
        return Err(io::Error::other("Terminal isn't wide enough to display."));
    }

    let (tx, rx) = mpsc::channel::<(usize, Row)>();
    for (idx, path) in entries.iter().enumerate() {
        let tx = tx.clone();
        let path = path.clone();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        std::thread::spawn(move || {
            let row = probe_repo(name, path);
            let _ = tx.send((idx, row));
        });
    }
    drop(tx);

    let rows: Vec<Row> = entries
        .iter()
        .map(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            Row::Scanning { name }
        })
        .collect();

    let mut list_state = ListState::default();
    if !rows.is_empty() {
        list_state.select(Some(0));
    }

    let mut app = App {
        rows,
        mode: AppMode::TopLevel { list_state },
        rx,
    };

    enable_raw_mode()?;
    // Use the alternate screen. An inline viewport writes newlines into the shell scrollback.
    execute!(stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;

    let result = run_app(&mut terminal, &mut app);

    let cleared = terminal.clear();
    let left = execute!(stdout(), LeaveAlternateScreen);
    let cooked = disable_raw_mode();

    result?;
    cleared?;
    left?;
    cooked
}

/// Minimum display width for middle elision (`a…b`); below this, use prefix-only [`truncate_to_width`].
const MIN_MIDDLE_ELISION_WIDTH: u16 = 5;

fn display_width_str(s: &str) -> usize {
    s.width()
}

/// Pad on the right with ASCII spaces until display width is `target_width` (for fixed columns).
fn pad_right_to_width(s: &str, target_width: u16) -> String {
    let tw = target_width as usize;
    let mut out = s.to_string();
    let mut w = display_width_str(&out);
    while w < tw {
        out.push(' ');
        w += 1;
    }
    out
}

/// Fit `s` into `max_width` display columns: middle elision (`…`) when wide enough, else prefix truncate.
fn fit_width(s: &str, max_width: u16) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width_str(s) <= max_width as usize {
        return s.to_string();
    }
    if max_width < MIN_MIDDLE_ELISION_WIDTH {
        return truncate_to_width(s, max_width);
    }
    elide_middle(s, max_width)
}

/// `left…right` by display width; falls back to [`truncate_to_width`] if pieces would overlap.
fn elide_middle(s: &str, max_width: u16) -> String {
    let w = max_width as usize;
    let sw = display_width_str(s);
    if sw <= w {
        return s.to_string();
    }
    const ELL: char = '…';
    let ell_w = UnicodeWidthChar::width(ELL).unwrap_or(1);
    if w <= ell_w {
        return truncate_to_width(s, max_width);
    }
    let inner = w - ell_w;
    let left_w = inner / 2;
    let right_w = inner - left_w;

    let chars: Vec<char> = s.chars().collect();
    let mut acc = 0usize;
    let mut left_end = 0usize;
    for (i, ch) in chars.iter().enumerate() {
        let cw = UnicodeWidthChar::width(*ch).unwrap_or(0);
        if acc + cw > left_w {
            break;
        }
        acc += cw;
        left_end = i + 1;
    }
    let mut acc = 0usize;
    let mut right_start = chars.len();
    for i in (0..chars.len()).rev() {
        let ch = chars[i];
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if acc + cw > right_w {
            break;
        }
        acc += cw;
        right_start = i;
    }
    if left_end >= right_start {
        return truncate_to_width(s, max_width);
    }
    let left: String = chars[..left_end].iter().collect();
    let right: String = chars[right_start..].iter().collect();
    format!("{}{}{}", left, ELL, right)
}

/// Two-char status prefix, then elided name, space, elided branch/status text.
fn format_top_level_row(row: &Row, content_w: u16) -> String {
    let status = match row {
        Row::Scanning { .. } => "% ",
        Row::NotGit { .. } => "! ",
        Row::Git { dirty, .. } => {
            if *dirty {
                "* "
            } else {
                "  "
            }
        }
    };
    let (name_src, branch_src) = match row {
        Row::Scanning { name, .. } => (name.as_str(), "<scanning>"),
        Row::NotGit { name, .. } => (name.as_str(), "<not-git>"),
        Row::Git {
            name, branch_label, ..
        } => (name.as_str(), branch_label.as_str()),
    };

    // After 2-char status: name + one space + branch; total display width = content_w.
    let usable = content_w.saturating_sub(2);
    if usable < 1 {
        return truncate_to_width(&format!("{}{}", status, name_src), content_w);
    }
    // `inner` = display width for name + branch (one space gap is inside `usable`).
    let inner = usable.saturating_sub(1);
    if inner == 0 {
        return truncate_to_width(&format!("{}{}", status, name_src), content_w);
    }
    let name_max = ((inner as u32 * 60 / 100) as u16)
        .max(1)
        .min(inner.saturating_sub(1).max(1));
    let branch_max = inner.saturating_sub(name_max);
    let name_fit = fit_width(name_src, name_max);
    let name_padded = pad_right_to_width(&name_fit, name_max);
    let branch_fit = if branch_max == 0 {
        String::new()
    } else {
        fit_width(branch_src, branch_max)
    };
    if branch_fit.is_empty() {
        format!("{}{}", status, name_padded)
    } else {
        format!("{}{} {}", status, name_padded, branch_fit)
    }
}

fn run_app(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> io::Result<()> {
    let mut needs_draw = true;
    loop {
        while let Ok((idx, row)) = app.rx.try_recv() {
            if idx < app.rows.len() {
                app.rows[idx] = row;
                needs_draw = true;
            }
        }

        if needs_draw {
            terminal.draw(|frame| {
                let area = frame.area();
                draw(frame, area, app);
            })?;
            needs_draw = false;
        }

        if !event::poll(Duration::from_millis(50))? {
            continue;
        }

        match event::read()? {
            Event::Resize(_, _) => {
                needs_draw = true;
                continue;
            }
            Event::Key(key) => {
                if key.kind != KeyEventKind::Press {
                    continue;
                }

                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    return Ok(());
                }

                let App { mode, rows, rx: _ } = app;

                match mode {
                    AppMode::TopLevel { list_state } => match key.code {
                        KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                        KeyCode::Up => {
                            move_selection(list_state, rows.len(), -1);
                        }
                        KeyCode::Down => {
                            move_selection(list_state, rows.len(), 1);
                        }
                        KeyCode::Enter => {
                            let Some(i) = list_state.selected() else {
                                continue;
                            };
                            match &rows[i] {
                                Row::Scanning { .. } | Row::NotGit { .. } => {}
                                Row::Git { path, .. } => {
                                    let path = path.clone();
                                    suspend_tui_run_repo(terminal, &path)?;
                                    if let Some(r) = rows.get_mut(i)
                                        && let Ok(new_row) = refresh_git_row(r)
                                    {
                                        *r = new_row;
                                    }
                                }
                            }
                        }
                        _ => {}
                    },
                }
                needs_draw = true;
            }
            _ => {}
        }
    }
}

fn move_selection(list_state: &mut ListState, len: usize, delta: i32) {
    if len == 0 {
        return;
    }
    let i = list_state.selected().unwrap_or(0);
    let new_i = if delta < 0 {
        if i == 0 { len - 1 } else { i - 1 }
    } else if i >= len - 1 {
        0
    } else {
        i + 1
    };
    list_state.select(Some(new_i));
}

fn probe_repo(name: String, path: PathBuf) -> Row {
    if !is_git_repo(&path) {
        return Row::NotGit { name };
    }
    let branch_label = match branch_display(&path) {
        Ok(s) => s,
        Err(_) => "<error>".to_string(),
    };
    let dirty = is_dirty(&path).unwrap_or(false);
    Row::Git {
        name,
        path,
        branch_label,
        dirty,
    }
}

fn refresh_git_row(row: &Row) -> io::Result<Row> {
    match row {
        Row::Git {
            name,
            path,
            branch_label: _,
            dirty: _,
        } => {
            let branch_label = branch_display(path).unwrap_or_else(|_| "<error>".to_string());
            let dirty = is_dirty(path).unwrap_or(false);
            Ok(Row::Git {
                name: name.clone(),
                path: path.clone(),
                branch_label,
                dirty,
            })
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a git row")),
    }
}

/// Runs `git-ex repo <repo_path>` as a child process (this same executable), with the
/// parent TUI suspended while the child owns the terminal.
///
/// Returns an error when the child cannot be started or the parent TUI cannot be restored.
/// When both fail, the error is the one from starting the child. The exit status of a child
/// that did run is not checked.
fn suspend_tui_run_repo(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    repo_path: &Path,
) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    execute!(stdout(), LeaveAlternateScreen)?;
    disable_raw_mode()?;
    let child = Command::new(&exe).arg("repo").arg(repo_path).status();
    let restored = restore_tui(terminal);
    child.map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("failed to run {} repo: {e}", exe.display()),
        )
    })?;
    restored
}

fn restore_tui(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> io::Result<()> {
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen)?;
    terminal.clear()
}

fn draw(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let AppMode::TopLevel { list_state } = &mut app.mode;
    draw_top_level(frame, area, &app.rows, list_state);
}

fn draw_top_level(frame: &mut Frame<'_>, area: Rect, rows: &[Row], list_state: &mut ListState) {
    let block = Block::default().borders(Borders::ALL).title("git-ex repos");
    let inner = block.inner(area);
    // One column for `>` highlight prefix; content holds status + name + branch.
    let content_w = inner.width.saturating_sub(1).max(1);

    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| {
            let line = format_top_level_row(row, content_w);
            ListItem::new(truncate_to_width(&line, content_w))
        })
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">");

    frame.render_stateful_widget(list, area, list_state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_width_keeps_a_string_that_fits() {
        assert_eq!(fit_width("abc", 3), "abc");
        assert_eq!(fit_width("abc", 0), "");
    }

    #[test]
    fn fit_width_elides_the_middle_when_there_is_room() {
        assert_eq!(fit_width("abcdefghij", 5), "ab…ij");
        assert_eq!(fit_width("abcdefghij", 6), "ab…hij");
    }

    #[test]
    fn fit_width_keeps_a_prefix_when_too_narrow_for_middle_elision() {
        assert_eq!(fit_width("abcdefghij", 4), "abc…");
        assert_eq!(fit_width("abcdefghij", 1), "…");
    }

    #[test]
    fn fit_width_never_exceeds_the_maximum() {
        for s in ["abcdefghijklmnop", "日本語のテキストです", "a日b本c語d"] {
            for max in 0..=20u16 {
                let out = fit_width(s, max);
                assert!(
                    out.width() <= max as usize,
                    "width {} > {max} for {out:?}",
                    out.width()
                );
            }
        }
    }

    #[test]
    fn elide_middle_keeps_both_ends() {
        assert_eq!(elide_middle("abc", 5), "abc");
        assert_eq!(elide_middle("abcdefghij", 7), "abc…hij");
        assert_eq!(elide_middle("abcdefghij", 2), "…j");
    }

    #[test]
    fn top_level_row_shows_status_name_and_branch() {
        let git = |dirty| Row::Git {
            name: "app".to_string(),
            path: PathBuf::from("/work/app"),
            branch_label: "main".to_string(),
            dirty,
        };
        // 2 status columns, the name padded to 60% of the remaining 17, a space, the branch.
        assert_eq!(format_top_level_row(&git(false), 20), "  app        main");
        assert_eq!(format_top_level_row(&git(true), 20), "* app        main");
        let scanning = Row::Scanning {
            name: "app".to_string(),
        };
        assert_eq!(format_top_level_row(&scanning, 20), "% app        <sc…ng>");
        let not_git = Row::NotGit {
            name: "app".to_string(),
        };
        assert_eq!(format_top_level_row(&not_git, 20), "! app        <no…it>");
    }

    #[test]
    fn top_level_row_never_exceeds_the_requested_width() {
        let rows = [
            Row::Scanning {
                name: "a-directory-with-a-long-name".to_string(),
            },
            Row::NotGit {
                name: "日本語のディレクトリ".to_string(),
            },
            Row::Git {
                name: "a-directory-with-a-long-name".to_string(),
                path: PathBuf::from("/work/a-directory-with-a-long-name"),
                branch_label: "feature/a-branch-with-a-long-name".to_string(),
                dirty: true,
            },
            Row::Git {
                name: "日本語のディレクトリ".to_string(),
                path: PathBuf::from("/work/x"),
                branch_label: "機能/長い名前のブランチ".to_string(),
                dirty: false,
            },
        ];
        for row in &rows {
            for width in 0..=12u16 {
                let line = format_top_level_row(row, width);
                assert!(
                    line.width() <= width as usize,
                    "width {} > {width} for {line:?}",
                    line.width()
                );
            }
        }
    }
}
