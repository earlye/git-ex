//! `git-ex repo` — branch and status UI for a single git repository.

use std::io::{self, Write, stdout};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::prelude::*;
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};

use crate::git::{
    branch_display, current_branch, git_c, git_cmd_status, is_dirty, is_git_repo, repo_toplevel,
};
use crate::tui::truncate_to_width;

#[derive(clap::Args)]
pub struct Args {
    /// Path to the repository (default: current directory)
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
enum Row {
    Git {
        name: String,
        path: PathBuf,
        branch_label: String,
        dirty: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusField {
    Branch,
    Status,
}

impl FocusField {
    fn next(self) -> Self {
        match self {
            FocusField::Branch => FocusField::Status,
            FocusField::Status => FocusField::Branch,
        }
    }

    fn prev(self) -> Self {
        self.next()
    }
}

enum AppMode {
    RepoDetail {
        repo_idx: usize,
        focus: FocusField,
        branches: Vec<String>,
        /// Substring filter (case-insensitive); only applied while `focus == Branch`.
        filter: String,
        branch_list_state: ListState,
        /// First visible line of porcelain in the status panel (viewport offset).
        status_scroll: usize,
        /// Selected line index in full `git status --porcelain` output (like branch list).
        status_selected_line: usize,
    },
    ConfirmReset {
        repo_idx: usize,
    },
    /// Confirm `git restore --source=HEAD` for a single path (destructive).
    ConfirmFileReset {
        repo_idx: usize,
        rel_path: String,
    },
    /// Confirm `git commit` when the current branch is `main` or could not be determined.
    ConfirmCommitMain {
        repo_idx: usize,
    },
    /// Nothing in the index to commit (`git diff --cached` empty).
    NothingStagedWarning {
        repo_idx: usize,
    },
    /// Append a line to `.gitignore` (buffer is the pattern text).
    GitignoreEdit {
        repo_idx: usize,
        buffer: String,
        /// Character index of the caret in `buffer`.
        cursor_char: usize,
        /// macOS: Option+i / nearby Option chords can enqueue stray symbols (`ˆ`, `¨`, …); skip until real input.
        suppress_macos_option_i_ghost: bool,
    },
    /// Status-column hotkey help (Esc or q dismisses).
    StatusHelp {
        repo_idx: usize,
    },
    /// Create branch from current HEAD (`git switch -c`); opened from branch panel Alt+b.
    BranchCreateEdit {
        repo_idx: usize,
        buffer: String,
        cursor_char: usize,
        /// macOS: Option+b can emit a stray symbol after the chord.
        suppress_macos_option_b_ghost: bool,
    },
}

struct App {
    rows: Vec<Row>,
    mode: AppMode,
    /// Last `frame.area()` from [`Terminal::draw`], for status scroll viewport math.
    last_area: Rect,
    /// Deferred `AppMode` switch (avoids borrowing `mode` while `RepoDetail` fields are borrowed).
    pending_mode: Option<AppMode>,
}

pub fn run(args: Args) -> io::Result<()> {
    let raw_path = args.path.unwrap_or_else(|| PathBuf::from("."));
    let path = std::fs::canonicalize(&raw_path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {}", raw_path.display(), e)))?;

    if !is_git_repo(&path) {
        return Err(io::Error::other(format!(
            "Not a git repository: {}",
            path.display()
        )));
    }

    // The UI works from the top of the working tree, because `git status --porcelain` prints
    // paths relative to it. The repo name on screen is the name of that directory.
    let path = repo_toplevel(&path)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let row = probe_repo(name, path);

    let (tw, _) = crossterm::terminal::size()?;
    // Refuse to start on a terminal too narrow to draw.
    let min_content = tw.saturating_sub(2).saturating_sub(1);
    if min_content < 1 {
        return Err(io::Error::other("Terminal isn't wide enough to display."));
    }

    let rows = vec![row];
    let mode = load_repo_detail(0, FocusField::Branch, rows.as_slice());
    let mut app = App {
        rows,
        mode,
        last_area: Rect::default(),
        pending_mode: None,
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

fn truncate_lines(s: &str, max_width: u16) -> String {
    s.lines()
        .map(|ln| truncate_to_width(ln, max_width))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Inner line count for the status panel: horizontal layout chunk height equals `area.height`; block removes two border rows.
fn status_viewport_lines(area_height: u16) -> usize {
    (area_height as usize).saturating_sub(2).max(1)
}

fn status_scroll_viewport_lines_disjoint(last_area: Rect) -> usize {
    let h = if last_area.height > 0 {
        last_area.height
    } else {
        crossterm::terminal::size().map(|(_, h)| h).unwrap_or(24)
    };
    status_viewport_lines(h)
}

fn status_max_scroll(total_lines: usize, viewport_lines: usize) -> usize {
    total_lines.saturating_sub(viewport_lines)
}

fn status_selection_move_up(sel: usize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    if sel == 0 { total - 1 } else { sel - 1 }
}

fn status_selection_move_down(sel: usize, total: usize) -> usize {
    if total == 0 {
        return 0;
    }
    if sel >= total - 1 { 0 } else { sel + 1 }
}

fn ensure_status_scroll_visible(
    scroll: &mut usize,
    selected: usize,
    viewport: usize,
    total: usize,
) {
    if total == 0 || viewport == 0 {
        *scroll = 0;
        return;
    }
    let max_scroll = status_max_scroll(total, viewport);
    if selected < *scroll {
        *scroll = selected;
    } else if selected >= (*scroll).saturating_add(viewport) {
        *scroll = selected + 1 - viewport;
    }
    *scroll = (*scroll).min(max_scroll);
}

fn run_app(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> io::Result<()> {
    let mut needs_draw = true;
    loop {
        if needs_draw {
            terminal.draw(|frame| {
                let area = frame.area();
                app.last_area = area;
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

                let App {
                    mode,
                    rows,
                    last_area,
                    pending_mode,
                } = app;
                let status_viewport = status_scroll_viewport_lines_disjoint(*last_area);

                match mode {
                    AppMode::RepoDetail {
                        repo_idx,
                        focus,
                        branches,
                        filter,
                        branch_list_state,
                        status_scroll,
                        status_selected_line,
                    } => {
                        let filtered_indices: Vec<usize> = branches
                            .iter()
                            .enumerate()
                            .filter(|(_, b)| branch_matches_filter(b, filter))
                            .map(|(i, _)| i)
                            .collect();
                        let nf = filtered_indices.len();

                        let mut alt_status_handled = false;
                        if *focus == FocusField::Status && key.modifiers.contains(KeyModifiers::ALT)
                        {
                            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
                            match key.code {
                                KeyCode::Char('?') => {
                                    *pending_mode = Some(AppMode::StatusHelp {
                                        repo_idx: *repo_idx,
                                    });
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('r') if !shift => {
                                    if let Some(rel) =
                                        rows.get(*repo_idx).and_then(|r| r.path()).and_then(|p| {
                                            selected_porcelain_rel_path(p, *status_selected_line)
                                        })
                                    {
                                        *pending_mode = Some(AppMode::ConfirmFileReset {
                                            repo_idx: *repo_idx,
                                            rel_path: rel,
                                        });
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('r') | KeyCode::Char('R') if shift => {
                                    if let Some(Row::Git { dirty: true, .. }) = rows.get(*repo_idx)
                                    {
                                        *pending_mode = Some(AppMode::ConfirmReset {
                                            repo_idx: *repo_idx,
                                        });
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('a') if !shift => {
                                    if let (Some(p), Some(rel)) = (
                                        rows.get(*repo_idx).and_then(|r| r.path()),
                                        rows.get(*repo_idx).and_then(|r| r.path()).and_then(|p| {
                                            selected_porcelain_rel_path(p, *status_selected_line)
                                        }),
                                    ) {
                                        let _ = git_add_path(p, &rel);
                                        if let Some(r) = rows.get_mut(*repo_idx)
                                            && let Ok(new_row) = refresh_git_row(r)
                                        {
                                            *r = new_row;
                                        }
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('u') if !shift => {
                                    if let (Some(p), Some(rel)) = (
                                        rows.get(*repo_idx).and_then(|r| r.path()),
                                        rows.get(*repo_idx).and_then(|r| r.path()).and_then(|p| {
                                            selected_porcelain_rel_path(p, *status_selected_line)
                                        }),
                                    ) {
                                        let _ = git_unstage_path(p, &rel);
                                        if let Some(r) = rows.get_mut(*repo_idx)
                                            && let Ok(new_row) = refresh_git_row(r)
                                        {
                                            *r = new_row;
                                        }
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('d') if !shift => {
                                    if let (Some(p), Some(rel)) = (
                                        rows.get(*repo_idx).and_then(|r| r.path()),
                                        rows.get(*repo_idx).and_then(|r| r.path()).and_then(|p| {
                                            selected_porcelain_rel_path(p, *status_selected_line)
                                        }),
                                    ) {
                                        let p = p.to_path_buf();
                                        let rel = rel.clone();
                                        let _ = suspend_tui_run_external(terminal, move || {
                                            git_diff_head_file_pager(&p, &rel)
                                        });
                                        if let Some(r) = rows.get_mut(*repo_idx)
                                            && let Ok(new_row) = refresh_git_row(r)
                                        {
                                            *r = new_row;
                                        }
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('i') if !shift => {
                                    if let Some(pattern) = rows
                                        .get(*repo_idx)
                                        .and_then(|r| r.path())
                                        .and_then(|p| {
                                            selected_porcelain_rel_path(p, *status_selected_line)
                                        })
                                        .and_then(|rel| gitignore_pattern_for_path(&rel))
                                    {
                                        let cc = pattern.chars().count();
                                        *pending_mode = Some(AppMode::GitignoreEdit {
                                            repo_idx: *repo_idx,
                                            buffer: pattern,
                                            cursor_char: cc,
                                            suppress_macos_option_i_ghost: true,
                                        });
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('s') if !shift => {
                                    if let Some(p) = rows.get(*repo_idx).and_then(|r| r.path()) {
                                        let _ = git_stash(p);
                                        if let Some(r) = rows.get_mut(*repo_idx)
                                            && let Ok(new_row) = refresh_git_row(r)
                                        {
                                            *r = new_row;
                                        }
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('p') if !shift => {
                                    if let Some(p) = rows.get(*repo_idx).and_then(|r| r.path()) {
                                        let _ = git_stash_pop(p);
                                        if let Some(r) = rows.get_mut(*repo_idx)
                                            && let Ok(new_row) = refresh_git_row(r)
                                        {
                                            *r = new_row;
                                        }
                                    }
                                    alt_status_handled = true;
                                }
                                KeyCode::Char('c') if !shift => {
                                    if let Some(p) = rows.get(*repo_idx).and_then(|r| r.path()) {
                                        match has_staged_changes(p) {
                                            Ok(false) | Err(_) => {
                                                *pending_mode =
                                                    Some(AppMode::NothingStagedWarning {
                                                        repo_idx: *repo_idx,
                                                    });
                                            }
                                            Ok(true) => {
                                                let confirm =
                                                    rows.get(*repo_idx).is_some_and(|r| {
                                                        let Row::Git { branch_label, .. } = r;
                                                        commit_needs_confirmation(branch_label)
                                                    });
                                                if confirm {
                                                    *pending_mode =
                                                        Some(AppMode::ConfirmCommitMain {
                                                            repo_idx: *repo_idx,
                                                        });
                                                } else {
                                                    let _ =
                                                        git_commit_with_message_editor(terminal, p);
                                                    if let Some(r) = rows.get_mut(*repo_idx)
                                                        && let Ok(new_row) = refresh_git_row(r)
                                                    {
                                                        *r = new_row;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    alt_status_handled = true;
                                }
                                _ => {}
                            }
                        }

                        let mut alt_branch_handled = false;
                        if *focus == FocusField::Branch && key.modifiers.contains(KeyModifiers::ALT)
                        {
                            let shift = key.modifiers.contains(KeyModifiers::SHIFT);
                            match key.code {
                                KeyCode::Char('b') if !shift => {
                                    *pending_mode = Some(AppMode::BranchCreateEdit {
                                        repo_idx: *repo_idx,
                                        buffer: String::new(),
                                        cursor_char: 0,
                                        suppress_macos_option_b_ghost: true,
                                    });
                                    alt_branch_handled = true;
                                }
                                _ => {}
                            }
                        }

                        if !alt_status_handled && !alt_branch_handled {
                            match key.code {
                                KeyCode::Esc => {
                                    return Ok(());
                                }
                                KeyCode::Left => {
                                    let prev_focus = *focus;
                                    *focus = focus.prev();
                                    if prev_focus != FocusField::Branch
                                        && *focus == FocusField::Branch
                                        && let Some(r) = rows.get(*repo_idx)
                                    {
                                        let Row::Git { branch_label, .. } = r;
                                        sync_filtered_selection_from_head(
                                            branch_label,
                                            branches,
                                            filter,
                                            branch_list_state,
                                        );
                                    }
                                }
                                KeyCode::Right => {
                                    let prev_focus = *focus;
                                    *focus = focus.next();
                                    if prev_focus != FocusField::Branch
                                        && *focus == FocusField::Branch
                                        && let Some(r) = rows.get(*repo_idx)
                                    {
                                        let Row::Git { branch_label, .. } = r;
                                        sync_filtered_selection_from_head(
                                            branch_label,
                                            branches,
                                            filter,
                                            branch_list_state,
                                        );
                                    }
                                }
                                KeyCode::Enter => {
                                    let idx = *repo_idx;
                                    let row = rows.get(idx).cloned();
                                    let Some(row) = row else { continue };
                                    let Row::Git { path, .. } = row;
                                    match *focus {
                                        FocusField::Branch => {
                                            if nf == 0 {
                                                continue;
                                            }
                                            let sel = branch_list_state
                                                .selected()
                                                .unwrap_or(0)
                                                .min(nf - 1);
                                            let branch_idx = filtered_indices[sel];
                                            let branch_name = branches[branch_idx].clone();
                                            let _ = git_switch(&path, &branch_name);
                                            if let Some(r) = rows.get_mut(idx)
                                                && let Ok(new_row) = refresh_git_row(r)
                                            {
                                                *r = new_row;
                                            }
                                            *branches = list_branches(&path).unwrap_or_default();
                                            filter.clear();
                                            if let Some(r) = rows.get(idx) {
                                                let Row::Git { branch_label, .. } = r;
                                                sync_filtered_selection_from_head(
                                                    branch_label,
                                                    branches,
                                                    filter,
                                                    branch_list_state,
                                                );
                                            }
                                        }
                                        FocusField::Status => {}
                                    }
                                }
                                KeyCode::Up => {
                                    if *focus == FocusField::Branch && nf > 0 {
                                        let sel =
                                            branch_list_state.selected().unwrap_or(0).min(nf - 1);
                                        let new_sel = if sel == 0 { nf - 1 } else { sel - 1 };
                                        branch_list_state.select(Some(new_sel));
                                    } else if *focus == FocusField::Status
                                        && let Some(path) =
                                            rows.get(*repo_idx).and_then(|r| r.path())
                                    {
                                        let total = git_status_porcelain(path)
                                            .map(|s| s.lines().count())
                                            .unwrap_or(0);
                                        if total > 0 {
                                            *status_selected_line = status_selection_move_up(
                                                *status_selected_line,
                                                total,
                                            );
                                            ensure_status_scroll_visible(
                                                status_scroll,
                                                *status_selected_line,
                                                status_viewport,
                                                total,
                                            );
                                        }
                                    }
                                }
                                KeyCode::Down => {
                                    if *focus == FocusField::Branch && nf > 0 {
                                        let sel =
                                            branch_list_state.selected().unwrap_or(0).min(nf - 1);
                                        let new_sel = if sel >= nf - 1 { 0 } else { sel + 1 };
                                        branch_list_state.select(Some(new_sel));
                                    } else if *focus == FocusField::Status
                                        && let Some(path) =
                                            rows.get(*repo_idx).and_then(|r| r.path())
                                    {
                                        let total = git_status_porcelain(path)
                                            .map(|s| s.lines().count())
                                            .unwrap_or(0);
                                        if total > 0 {
                                            *status_selected_line = status_selection_move_down(
                                                *status_selected_line,
                                                total,
                                            );
                                            ensure_status_scroll_visible(
                                                status_scroll,
                                                *status_selected_line,
                                                status_viewport,
                                                total,
                                            );
                                        }
                                    }
                                }
                                KeyCode::Backspace => {
                                    if *focus == FocusField::Branch {
                                        filter.pop();
                                        branch_list_state.select(Some(0));
                                    }
                                }
                                KeyCode::Char(c)
                                    if !key
                                        .modifiers
                                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                                {
                                    if *focus == FocusField::Branch {
                                        filter.push(c);
                                        branch_list_state.select(Some(0));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    AppMode::ConfirmReset { repo_idx } => match key.code {
                        KeyCode::Esc => {
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        KeyCode::Enter => {
                            let path = rows[*repo_idx].path().expect("git row").to_path_buf();
                            let _ = git_reset_hard_and_clean(&path);
                            if let Some(r) = rows.get_mut(*repo_idx)
                                && let Ok(new_row) = refresh_git_row(r)
                            {
                                *r = new_row;
                            }
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        _ => {}
                    },
                    AppMode::ConfirmFileReset { repo_idx, rel_path } => match key.code {
                        KeyCode::Esc => {
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        KeyCode::Enter => {
                            let path = rows[*repo_idx].path().expect("git row").to_path_buf();
                            let rel = rel_path.clone();
                            let _ = git_restore_worktree_from_head(&path, &rel);
                            if let Some(r) = rows.get_mut(*repo_idx)
                                && let Ok(new_row) = refresh_git_row(r)
                            {
                                *r = new_row;
                            }
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        _ => {}
                    },
                    AppMode::ConfirmCommitMain { repo_idx } => match key.code {
                        KeyCode::Esc => {
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        KeyCode::Enter => {
                            let path = rows[*repo_idx].path().expect("git row").to_path_buf();
                            match has_staged_changes(&path) {
                                Ok(false) | Err(_) => {
                                    *mode = AppMode::NothingStagedWarning {
                                        repo_idx: *repo_idx,
                                    };
                                }
                                Ok(true) => {
                                    let _ = git_commit_with_message_editor(terminal, &path);
                                    if let Some(r) = rows.get_mut(*repo_idx)
                                        && let Ok(new_row) = refresh_git_row(r)
                                    {
                                        *r = new_row;
                                    }
                                    *mode = load_repo_detail(
                                        *repo_idx,
                                        FocusField::Status,
                                        rows.as_slice(),
                                    );
                                }
                            }
                        }
                        _ => {}
                    },
                    AppMode::NothingStagedWarning { repo_idx } => match key.code {
                        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        _ => {}
                    },
                    AppMode::GitignoreEdit {
                        repo_idx,
                        buffer,
                        cursor_char,
                        suppress_macos_option_i_ghost,
                    } => {
                        match key.code {
                            KeyCode::Esc => {
                                *mode = load_repo_detail(
                                    *repo_idx,
                                    FocusField::Status,
                                    rows.as_slice(),
                                );
                            }
                            KeyCode::Enter => {
                                let path = rows[*repo_idx].path().expect("git row").to_path_buf();
                                let _ = append_gitignore_line(
                                    &path,
                                    trim_gitignore_trailing_ghosts(buffer),
                                );
                                if let Some(r) = rows.get_mut(*repo_idx)
                                    && let Ok(new_row) = refresh_git_row(r)
                                {
                                    *r = new_row;
                                }
                                *mode = load_repo_detail(
                                    *repo_idx,
                                    FocusField::Status,
                                    rows.as_slice(),
                                );
                            }
                            KeyCode::Left => {
                                if *cursor_char > 0 {
                                    *cursor_char -= 1;
                                }
                            }
                            KeyCode::Right => {
                                let n = buffer.chars().count();
                                if *cursor_char < n {
                                    *cursor_char += 1;
                                }
                            }
                            KeyCode::Backspace => {
                                gitignore_delete_before(buffer, cursor_char);
                            }
                            KeyCode::Char(c)
                                if !key
                                    .modifiers
                                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                            {
                                if *suppress_macos_option_i_ghost {
                                    if gitignore_macos_option_ghost_char(c) {
                                        // Drop queued stray keys; keep suppress until we see real input.
                                    } else {
                                        *suppress_macos_option_i_ghost = false;
                                        gitignore_insert_char(buffer, cursor_char, c);
                                    }
                                } else {
                                    gitignore_insert_char(buffer, cursor_char, c);
                                }
                            }
                            _ => {}
                        }
                    }
                    AppMode::StatusHelp { repo_idx } => match key.code {
                        KeyCode::Esc | KeyCode::Char('q') => {
                            *mode =
                                load_repo_detail(*repo_idx, FocusField::Status, rows.as_slice());
                        }
                        _ => {}
                    },
                    AppMode::BranchCreateEdit {
                        repo_idx,
                        buffer,
                        cursor_char,
                        suppress_macos_option_b_ghost,
                    } => {
                        match key.code {
                            KeyCode::Esc => {
                                *mode = load_repo_detail(
                                    *repo_idx,
                                    FocusField::Branch,
                                    rows.as_slice(),
                                );
                            }
                            KeyCode::Enter => {
                                let path = rows[*repo_idx].path().expect("git row").to_path_buf();
                                let name = buffer.trim();
                                if !name.is_empty() {
                                    let _ = git_switch_new_branch(&path, name);
                                }
                                if let Some(r) = rows.get_mut(*repo_idx)
                                    && let Ok(new_row) = refresh_git_row(r)
                                {
                                    *r = new_row;
                                }
                                *mode = load_repo_detail(
                                    *repo_idx,
                                    FocusField::Branch,
                                    rows.as_slice(),
                                );
                            }
                            KeyCode::Left => {
                                if *cursor_char > 0 {
                                    *cursor_char -= 1;
                                }
                            }
                            KeyCode::Right => {
                                let n = buffer.chars().count();
                                if *cursor_char < n {
                                    *cursor_char += 1;
                                }
                            }
                            KeyCode::Backspace => {
                                gitignore_delete_before(buffer, cursor_char);
                            }
                            KeyCode::Char(c)
                                if !key
                                    .modifiers
                                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                            {
                                if *suppress_macos_option_b_ghost {
                                    *suppress_macos_option_b_ghost = false;
                                    // macOS: Option+b can emit U+222B (∫) as a follow-up key.
                                    if c == '\u{222b}' {
                                        // skip insert
                                    } else {
                                        gitignore_insert_char(buffer, cursor_char, c);
                                    }
                                } else {
                                    gitignore_insert_char(buffer, cursor_char, c);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(m) = pending_mode.take() {
                    *mode = m;
                }
                needs_draw = true;
            }
            _ => {}
        }
    }
}

impl Row {
    fn path(&self) -> Option<&Path> {
        match self {
            Row::Git { path, .. } => Some(path.as_path()),
        }
    }
}

/// The branch label of a repository whose branch lookup failed.
const BRANCH_LABEL_ERROR: &str = "<error>";

/// True when a commit must be confirmed first: the current branch is `main`, or the branch
/// lookup failed, in which case the branch may be `main`.
fn commit_needs_confirmation(branch_label: &str) -> bool {
    branch_label == "main" || branch_label == BRANCH_LABEL_ERROR
}

fn probe_repo(name: String, path: PathBuf) -> Row {
    let branch_label = match branch_display(&path) {
        Ok(s) => s,
        Err(_) => BRANCH_LABEL_ERROR.to_string(),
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
    let Row::Git {
        name,
        path,
        branch_label: _,
        dirty: _,
    } = row;
    let branch_label = branch_display(path).unwrap_or_else(|_| BRANCH_LABEL_ERROR.to_string());
    let dirty = is_dirty(path).unwrap_or(false);
    Ok(Row::Git {
        name: name.clone(),
        path: path.clone(),
        branch_label,
        dirty,
    })
}

/// Raw `git status --porcelain` output (may be empty when clean).
fn git_status_porcelain(path: &Path) -> io::Result<String> {
    // `core.quotePath=true` makes git quote every byte of 0x80 and above, so that a name that
    // is not valid UTF-8 reaches `unquote_git_path`, which rejects it.
    let o = git_c(
        path,
        &["-c", "core.quotePath=true", "status", "--porcelain"],
    )?;
    if !o.status.success() {
        return Err(io::Error::other("git status failed"));
    }
    Ok(String::from_utf8_lossy(&o.stdout).to_string())
}

/// True when the index column (first porcelain character) shows a staged change.
/// Returns false for working-tree-only changes (` M`), untracked lines (`??`), and ignored
/// lines (`!!`).
fn porcelain_line_has_staged_index(line: &str) -> bool {
    !matches!(line.chars().next(), None | Some(' ' | '?' | '!'))
}

/// Reads a path that git wrote in its C-style quoting: double quotes around the path, with
/// `\"`, `\\`, `\a \b \f \n \r \t \v`, and three-digit octal escapes that each stand for one byte.
///
/// `s` must start with the opening quote. Returns the path and the text after the closing
/// quote, or `None` when the quoting is malformed or the decoded bytes are not valid UTF-8.
fn unquote_git_path(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('"')?;
    let bytes = rest.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                let path = String::from_utf8(out).ok()?;
                return Some((path, &rest[i + 1..]));
            }
            b'\\' => {
                let escape = *bytes.get(i + 1)?;
                i += 2;
                out.push(match escape {
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'a' => 0x07,
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'v' => 0x0b,
                    b'0'..=b'3' => {
                        let low = bytes.get(i..i + 2)?;
                        if !low.iter().all(|d| (b'0'..=b'7').contains(d)) {
                            return None;
                        }
                        i += 2;
                        ((escape - b'0') << 6) | ((low[0] - b'0') << 3) | (low[1] - b'0')
                    }
                    _ => return None,
                });
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    None
}

/// The path from a v1 `git status --porcelain` line: two status characters, a space, then
/// either `PATH` or, for a rename or copy, `ORIG -> PATH`. Returns `PATH` with git's quoting
/// removed, so the result can be passed to git as a path.
///
/// Returns `None` for a line that does not have this form, and for a path that is not valid
/// UTF-8, because a `String` cannot hold the bytes that git would need.
fn parse_porcelain_path(line: &str) -> Option<String> {
    let mut chars = line.chars();
    let x = chars.next()?;
    let y = chars.next()?;
    if chars.next()? != ' ' {
        return None;
    }
    let rest = chars.as_str();

    let has_orig_path = matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C');
    let field = if has_orig_path {
        // Git quotes a path that contains a space, so in an unquoted `ORIG` the first ` -> `
        // is the separator.
        let after_orig = if rest.starts_with('"') {
            unquote_git_path(rest)?.1
        } else {
            &rest[rest.find(" -> ")?..]
        };
        after_orig.strip_prefix(" -> ")?
    } else {
        rest
    };

    let path = if field.starts_with('"') {
        let (path, tail) = unquote_git_path(field)?;
        if !tail.is_empty() {
            return None;
        }
        path
    } else {
        field.to_string()
    };
    (!path.is_empty()).then_some(path)
}

fn porcelain_line_at(path: &Path, line_index: usize) -> io::Result<Option<String>> {
    let s = git_status_porcelain(path)?;
    Ok(s.lines().nth(line_index).map(str::to_string))
}

fn selected_porcelain_rel_path(repo_root: &Path, line_index: usize) -> Option<String> {
    let line = porcelain_line_at(repo_root, line_index).ok().flatten()?;
    parse_porcelain_path(&line)
}

/// Characters macOS may emit after Option+i / adjacent Option chords (dead keys, accents).
fn gitignore_macos_option_ghost_char(c: char) -> bool {
    matches!(
        c,
        '\u{02c6}' // ˆ circumflex (Option+i)
            | '\u{00a8}' // ¨ diaeresis (Option+u)
            | '^'
            | '\u{00b4}' // ´ acute
            | '\u{02dc}' // ˜ tilde
            | '\u{0060}' // ` grave
    )
}

/// Returns a gitignore pattern that matches `path` literally: no character of the path acts as
/// a wildcard, a comment marker, or a negation.
///
/// A backslash goes before each `\`, `*`, `?`, and `[`, before a leading `#` or `!`, and before
/// leading and trailing whitespace. `trim_gitignore_pattern` would otherwise remove both, and
/// git itself removes unescaped trailing spaces. Returns `None` for a path that contains a
/// newline, because a pattern cannot span lines, and for a path that ends in a character for
/// which [`gitignore_macos_option_ghost_char`] is true, because [`trim_gitignore_trailing_ghosts`]
/// would remove that character from the pattern.
fn gitignore_pattern_for_path(path: &str) -> Option<String> {
    if path.contains('\n')
        || path
            .chars()
            .next_back()
            .is_some_and(gitignore_macos_option_ghost_char)
    {
        return None;
    }
    let leading = path.len() - path.trim_start().len();
    let trailing = path.trim_end().len();
    let mut out = String::with_capacity(path.len() + 2);
    for (i, c) in path.char_indices() {
        let at_edge = i < leading || i >= trailing;
        let needs_escape = matches!(c, '\\' | '*' | '?' | '[')
            || (i == 0 && matches!(c, '#' | '!'))
            || (at_edge && c.is_whitespace());
        if needs_escape {
            out.push('\\');
        }
        out.push(c);
    }
    Some(out)
}

/// Removes leading and trailing whitespace from a gitignore pattern, keeping a trailing
/// whitespace character that a backslash escapes.
fn trim_gitignore_pattern(s: &str) -> &str {
    let s = s.trim_start();
    let trimmed = s.trim_end();
    let backslashes = trimmed.chars().rev().take_while(|&c| c == '\\').count();
    match s[trimmed.len()..].chars().next() {
        Some(escaped) if backslashes % 2 == 1 => &s[..trimmed.len() + escaped.len_utf8()],
        _ => trimmed,
    }
}

/// Strip trailing stray symbols so a bad paste/queue cannot write `yarn.lockˆ` into `.gitignore`.
fn trim_gitignore_trailing_ghosts(s: &str) -> &str {
    let s = trim_gitignore_pattern(s);
    let mut t = s;
    loop {
        let Some(last) = t.chars().next_back() else {
            break;
        };
        if gitignore_macos_option_ghost_char(last) {
            t = t.trim_end_matches(last);
        } else {
            break;
        }
    }
    t
}

/// Appends `line` to the repository's `.gitignore` as a line of its own, creating the file if
/// it does not exist. Does nothing when `line` is blank.
fn append_gitignore_line(repo_root: &Path, line: &str) -> io::Result<()> {
    let t = trim_gitignore_pattern(line);
    if t.is_empty() {
        return Ok(());
    }
    let p = repo_root.join(".gitignore");
    let last_line_is_unterminated = match std::fs::read(&p) {
        Ok(existing) => !existing.is_empty() && !existing.ends_with(b"\n"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)?;
    if last_line_is_unterminated {
        writeln!(f)?;
    }
    writeln!(f, "{t}")
}

fn gitignore_insert_char(buffer: &mut String, cursor_char: &mut usize, c: char) {
    let mut v: Vec<char> = buffer.chars().collect();
    let i = (*cursor_char).min(v.len());
    v.insert(i, c);
    *buffer = v.iter().collect();
    *cursor_char += 1;
}

fn gitignore_delete_before(buffer: &mut String, cursor_char: &mut usize) {
    if *cursor_char == 0 {
        return;
    }
    let mut v: Vec<char> = buffer.chars().collect();
    v.remove(*cursor_char - 1);
    *buffer = v.iter().collect();
    *cursor_char -= 1;
}

fn list_branches(path: &Path) -> io::Result<Vec<String>> {
    let o = git_c(
        path,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname:lstrip=2)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    if !o.status.success() {
        return Err(io::Error::other("git for-each-ref failed"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        let s = line.trim();
        if s.is_empty() || s == "HEAD" {
            continue;
        }
        seen.insert(s.to_string());
    }
    Ok(seen.into_iter().collect())
}

fn index_of_current_branch(branch_label: &str, branches: &[String]) -> Option<usize> {
    if branch_label.starts_with("<detached") {
        return None;
    }
    branches.iter().position(|b| b == branch_label)
}

/// `* ` marks the current branch; other rows get two spaces so that all names start in the
/// same column.
fn format_branch_list_line(branch_name: &str, branch_label: &str, content_width: u16) -> String {
    let is_head = !branch_label.starts_with("<detached") && branch_name == branch_label;
    let prefix = if is_head { "* " } else { "  " };
    let line = format!("{prefix}{branch_name}");
    truncate_to_width(&line, content_width)
}

fn sync_branch_list_to_head(
    branch_label: &str,
    branches: &[String],
    branch_list_state: &mut ListState,
) {
    if branches.is_empty() {
        branch_list_state.select(None);
        return;
    }
    match index_of_current_branch(branch_label, branches) {
        Some(i) => branch_list_state.select(Some(i)),
        None => branch_list_state.select(None),
    }
}

fn branch_matches_filter(branch: &str, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let f = filter.to_lowercase();
    branch.to_lowercase().contains(f.as_str())
}

fn filtered_branch_indices(branches: &[String], filter: &str) -> Vec<usize> {
    branches
        .iter()
        .enumerate()
        .filter(|(_, b)| branch_matches_filter(b, filter))
        .map(|(i, _)| i)
        .collect()
}

/// Sets `branch_list_state` to the **filtered** row index for the current HEAD (or `0` / none).
fn sync_filtered_selection_from_head(
    branch_label: &str,
    branches: &[String],
    filter: &str,
    branch_list_state: &mut ListState,
) {
    let filtered = filtered_branch_indices(branches, filter);
    let nf = filtered.len();
    if nf == 0 {
        branch_list_state.select(None);
        return;
    }
    if let Some(head_i) = index_of_current_branch(branch_label, branches)
        && let Some(pos) = filtered.iter().position(|&bi| bi == head_i)
    {
        branch_list_state.select(Some(pos));
        return;
    }
    branch_list_state.select(Some(0));
}

fn load_repo_detail(repo_idx: usize, focus: FocusField, rows: &[Row]) -> AppMode {
    let branches = rows
        .get(repo_idx)
        .and_then(|r| r.path())
        .map(|p| list_branches(p).unwrap_or_default())
        .unwrap_or_default();
    let filter = String::new();
    let mut branch_list_state = ListState::default();
    if let Some(r) = rows.get(repo_idx) {
        let Row::Git { branch_label, .. } = r;
        sync_filtered_selection_from_head(branch_label, &branches, &filter, &mut branch_list_state);
    }
    AppMode::RepoDetail {
        repo_idx,
        focus,
        branches,
        filter,
        branch_list_state,
        status_scroll: 0,
        status_selected_line: 0,
    }
}

fn git_switch(path: &Path, branch: &str) -> io::Result<()> {
    let status = git_cmd_status(path, &["switch", branch])?;
    if !status.success() {
        return Err(io::Error::other("git switch failed"));
    }
    Ok(())
}

/// Create and switch to a new branch from the current HEAD (`git switch -c`).
fn git_switch_new_branch(path: &Path, new_branch: &str) -> io::Result<()> {
    let status = git_cmd_status(path, &["switch", "-c", new_branch])?;
    if !status.success() {
        return Err(io::Error::other("git switch -c failed"));
    }
    Ok(())
}

fn git_stash(path: &Path) -> io::Result<()> {
    let status = git_cmd_status(path, &["stash", "push"])?;
    if !status.success() {
        return Err(io::Error::other("git stash failed"));
    }
    Ok(())
}

/// `true` if something is staged for commit (`git diff --cached` is non-empty).
fn has_staged_changes(repo: &Path) -> io::Result<bool> {
    let s = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["diff", "--cached", "--quiet"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    match s.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(io::Error::other("git diff --cached failed")),
    }
}

/// Standard Git comment block (we set `commit.status=false` so Git does not add its own).
const COMMIT_EDITOR_HELP: &str = r#"# Please enter the commit message for your changes. Lines starting
# with '#' will be ignored, and an empty message aborts the commit.
#
"#;

/// Prefix each line of `git diff` output with `# ` for the commit message buffer.
fn comment_diff_lines(diff: &str) -> String {
    diff.lines().map(|line| format!("# {line}\n")).collect()
}

/// Builds the initial `git commit -e -m` text: help block, `# <branch>`, then the commented
/// staged diff. The branch line is `# HEAD` on a detached HEAD.
fn build_commit_initial_message(repo: &Path) -> io::Result<String> {
    let branch = current_branch(repo)?.unwrap_or_else(|| "HEAD".to_string());

    let diff_o = git_c(repo, &["--no-pager", "diff", "--cached"])?;
    if !diff_o.status.success() {
        return Err(io::Error::other("git diff --cached failed"));
    }
    let diff_raw = String::from_utf8_lossy(&diff_o.stdout);
    let diff_commented = comment_diff_lines(&diff_raw);

    Ok(format!("{COMMIT_EDITOR_HELP}# {branch}\n{diff_commented}"))
}

/// Runs `git -c commit.status=false commit -e -m <msg>` with `<msg>` from
/// [`build_commit_initial_message`].
fn git_commit_with_message_editor(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    repo: &Path,
) -> io::Result<()> {
    let msg = build_commit_initial_message(repo)?;
    let repo = repo.to_path_buf();
    suspend_tui_run_external(terminal, move || {
        let s = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .arg("-c")
            .arg("commit.status=false")
            .args(["commit", "-e", "-m", &msg])
            .status()?;
        if !s.success() {
            return Err(io::Error::other("git commit failed"));
        }
        Ok(())
    })
}

fn git_stash_pop(path: &Path) -> io::Result<()> {
    let status = git_cmd_status(path, &["stash", "pop"])?;
    if !status.success() {
        return Err(io::Error::other("git stash pop failed"));
    }
    Ok(())
}

fn git_reset_hard_and_clean(path: &Path) -> io::Result<()> {
    let s1 = git_cmd_status(path, &["reset", "--hard"])?;
    if !s1.success() {
        return Err(io::Error::other("git reset --hard failed"));
    }
    let s2 = git_cmd_status(path, &["clean", "-fd"])?;
    if !s2.success() {
        return Err(io::Error::other("git clean failed"));
    }
    Ok(())
}

fn git_add_path(repo: &Path, rel: &str) -> io::Result<()> {
    let s = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["add", "--"])
        .arg(rel)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !s.success() {
        return Err(io::Error::other("git add failed"));
    }
    Ok(())
}

fn git_restore_worktree_from_head(repo: &Path, rel: &str) -> io::Result<()> {
    let s = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["restore", "--source=HEAD", "--"])
        .arg(rel)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !s.success() {
        return Err(io::Error::other("git restore failed"));
    }
    Ok(())
}

fn git_unstage_path(repo: &Path, rel: &str) -> io::Result<()> {
    let s = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["restore", "--staged", "--"])
        .arg(rel)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !s.success() {
        return Err(io::Error::other("git restore --staged failed"));
    }
    Ok(())
}

/// Run `git --no-pager diff HEAD -- <rel>` with stdout piped into `less`.
///
/// `--no-pager` is a top-level `git` option (not `git diff --no-pager`, which is invalid).
/// Piping through `less` with `LESS` cleared keeps even one-screen diffs visible until the user
/// exits the pager.
fn git_diff_head_file_pager(repo: &Path, rel: &str) -> io::Result<()> {
    let mut git = Command::new("git")
        .arg("-C")
        .arg(repo)
        .arg("--no-pager")
        .args(["diff", "HEAD", "--"])
        .arg(rel)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let stdout = git
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("git diff: missing stdout pipe"))?;

    let _less_status = Command::new("less")
        .arg("-R")
        .env_remove("LESS")
        .stdin(stdout)
        .status()?;

    let git_status = git.wait()?;
    if !git_status.success() {
        return Err(io::Error::other("git diff failed"));
    }
    Ok(())
}

fn suspend_tui_run_external(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    f: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    execute!(stdout(), LeaveAlternateScreen)?;
    disable_raw_mode()?;
    let r = f();
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen)?;
    terminal.clear()?;
    r
}

fn draw(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    match &mut app.mode {
        AppMode::RepoDetail {
            repo_idx,
            focus,
            branches,
            filter,
            branch_list_state,
            status_scroll,
            status_selected_line,
        } => draw_repo_detail(
            frame,
            area,
            &app.rows,
            *repo_idx,
            *focus,
            branches,
            filter,
            branch_list_state,
            status_scroll,
            status_selected_line,
        ),
        AppMode::ConfirmReset { repo_idx } => draw_confirm_reset(frame, area, &app.rows, *repo_idx),
        AppMode::ConfirmFileReset { repo_idx, rel_path } => {
            draw_confirm_file_reset(frame, area, &app.rows, *repo_idx, rel_path);
        }
        AppMode::ConfirmCommitMain { repo_idx } => {
            draw_confirm_commit_main(frame, area, &app.rows, *repo_idx);
        }
        AppMode::NothingStagedWarning { repo_idx } => {
            draw_nothing_staged_warning(frame, area, &app.rows, *repo_idx);
        }
        AppMode::GitignoreEdit {
            repo_idx,
            buffer,
            cursor_char,
            suppress_macos_option_i_ghost: _,
        } => draw_gitignore_edit(frame, area, &app.rows, *repo_idx, buffer, *cursor_char),
        AppMode::StatusHelp { repo_idx } => draw_status_help(frame, area, &app.rows, *repo_idx),
        AppMode::BranchCreateEdit {
            repo_idx,
            buffer,
            cursor_char,
            suppress_macos_option_b_ghost: _,
        } => draw_branch_create_edit(frame, area, &app.rows, *repo_idx, buffer, *cursor_char),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_repo_detail(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[Row],
    repo_idx: usize,
    focus: FocusField,
    branches: &[String],
    filter: &str,
    branch_list_state: &mut ListState,
    status_scroll: &mut usize,
    status_selected_line: &mut usize,
) {
    let Some(row) = rows.get(repo_idx) else {
        return;
    };
    let Row::Git {
        name,
        path,
        branch_label,
        ..
    } = row;

    let status_porcelain = git_status_porcelain(path).unwrap_or_else(|_| "<error>".to_string());

    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let b_style = |f: FocusField| {
        if f == focus {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
        }
    };

    let chunk_w = chunks[0].width.max(1);

    let title_raw = if focus == FocusField::Branch {
        format!(
            "branch [{}] — filter: {}",
            name,
            if filter.is_empty() {
                "(type to filter)".to_string()
            } else {
                filter.to_string()
            }
        )
    } else {
        format!("branch [{}]", name)
    };
    let title = truncate_to_width(&title_raw, chunk_w.saturating_sub(4).max(1));

    let b_branch = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .border_style(b_style(FocusField::Branch));
    let inner_branch = b_branch.inner(chunks[0]);
    let text_w = inner_branch.width.saturating_sub(2).max(1);

    let items: Vec<ListItem> = if focus == FocusField::Branch {
        let filtered: Vec<&String> = branches
            .iter()
            .filter(|b| branch_matches_filter(b, filter))
            .collect();
        let nf = filtered.len();
        if nf == 0 {
            branch_list_state.select(None);
        } else {
            let sel = branch_list_state.selected().unwrap_or(0).min(nf - 1);
            branch_list_state.select(Some(sel));
        }
        filtered
            .iter()
            .map(|b| ListItem::new(format_branch_list_line(b.as_str(), branch_label, text_w)))
            .collect()
    } else {
        sync_branch_list_to_head(branch_label, branches, branch_list_state);
        let n = branches.len();
        if n > 0 {
            let sel = branch_list_state.selected().unwrap_or(0).min(n - 1);
            branch_list_state.select(Some(sel));
        } else {
            branch_list_state.select(None);
        }
        branches
            .iter()
            .map(|b| ListItem::new(format_branch_list_line(b.as_str(), branch_label, text_w)))
            .collect()
    };

    let list = List::new(items)
        .block(b_branch)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol("> ");

    frame.render_stateful_widget(list, chunks[0], branch_list_state);

    let b_status = Block::default()
        .borders(Borders::ALL)
        .title("status")
        .border_style(b_style(FocusField::Status));
    let inner_status = b_status.inner(chunks[1]);
    let tw1 = inner_status.width.max(1);
    let viewport = inner_status.height.max(1) as usize;
    let status_lines_vec: Vec<&str> = status_porcelain.lines().collect();
    let total_lines = status_lines_vec.len();
    if total_lines == 0 {
        *status_selected_line = 0;
        *status_scroll = 0;
    } else {
        *status_selected_line = (*status_selected_line).min(total_lines - 1);
        ensure_status_scroll_visible(status_scroll, *status_selected_line, viewport, total_lines);
    }

    let status_items: Vec<ListItem> = status_lines_vec
        .iter()
        .skip(*status_scroll)
        .take(viewport)
        .map(|ln| {
            let prefix = if porcelain_line_has_staged_index(ln) {
                'º'
            } else {
                ' '
            };
            let display = format!("{prefix}{ln}");
            ListItem::new(truncate_to_width(&display, tw1))
        })
        .collect();

    let mut status_list_state = ListState::default();
    if total_lines > 0 {
        let rel = (*status_selected_line).saturating_sub(*status_scroll);
        if rel < status_items.len() {
            status_list_state.select(Some(rel));
        }
    }

    let status_list = List::new(status_items)
        .block(b_status)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol("> ");

    frame.render_stateful_widget(status_list, chunks[1], &mut status_list_state);
}

fn draw_confirm_reset(frame: &mut Frame<'_>, area: Rect, rows: &[Row], repo_idx: usize) {
    let name = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git { name, .. } = r;
            name.as_str()
        })
        .unwrap_or("?");
    let text = format!(
        "Reset --hard and clean -fd in {}?\n\nEnter = confirm   Esc = cancel",
        name
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title("confirm destructive reset");
    let tw = block.inner(area).width.max(1);
    let p = Paragraph::new(truncate_lines(&text, tw)).block(block);
    frame.render_widget(p, area);
}

fn draw_confirm_file_reset(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[Row],
    repo_idx: usize,
    rel_path: &str,
) {
    let name = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git { name, .. } = r;
            name.as_str()
        })
        .unwrap_or("?");
    let text = format!(
        "Set this file on disk to its HEAD content (git restore --source=HEAD).\n\
         A file that is staged as new is deleted from disk; its staged copy stays staged. An untracked file is not changed.\n\n\
         Repo: {}\nFile: {}\n\nEnter = confirm   Esc = cancel",
        name, rel_path
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title("confirm file reset");
    let tw = block.inner(area).width.max(1);
    let p = Paragraph::new(truncate_lines(&text, tw)).block(block);
    frame.render_widget(p, area);
}

fn draw_confirm_commit_main(frame: &mut Frame<'_>, area: Rect, rows: &[Row], repo_idx: usize) {
    let (name, branch_label) = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git {
                name, branch_label, ..
            } = r;
            (name.as_str(), branch_label.as_str())
        })
        .unwrap_or(("?", "main"));
    let question = if branch_label == BRANCH_LABEL_ERROR {
        "The current branch could not be determined, so it may be main. Commit anyway?"
    } else {
        "You are on branch main. Commit directly to main?"
    };
    let text = format!(
        "{}\n\n\
         The editor opens with the staged diff as comments. Write your message\n\
         above it; a message with only comments aborts the commit.\n\n\
         Repo: {}\n\n\
         Enter = continue   Esc = cancel",
        question, name
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title("confirm commit on main");
    let tw = block.inner(area).width.max(1);
    let p = Paragraph::new(truncate_lines(&text, tw)).block(block);
    frame.render_widget(p, area);
}

fn draw_nothing_staged_warning(frame: &mut Frame<'_>, area: Rect, rows: &[Row], repo_idx: usize) {
    let name = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git { name, .. } = r;
            name.as_str()
        })
        .unwrap_or("?");
    let text = format!(
        "Nothing staged to commit.\n\n\
         Stage changes first (e.g. Alt+a on a line in status), then try Alt+c again.\n\n\
         Repo: {}\n\n\
         Enter / Esc / q  dismiss",
        name
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title("nothing staged");
    let tw = block.inner(area).width.max(1);
    let p = Paragraph::new(truncate_lines(&text, tw)).block(block);
    frame.render_widget(p, area);
}

fn gitignore_buffer_display(buf: &str, cursor_char: usize) -> String {
    let chars: Vec<char> = buf.chars().collect();
    let n = chars.len();
    let c = cursor_char.min(n);
    let mut out = String::new();
    for (i, ch) in chars.iter().enumerate() {
        if i == c {
            out.push('▏');
        }
        out.push(*ch);
    }
    if c >= n {
        out.push('▏');
    }
    out
}

fn draw_gitignore_edit(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[Row],
    repo_idx: usize,
    buffer: &str,
    cursor_char: usize,
) {
    let name = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git { name, .. } = r;
            name.as_str()
        })
        .unwrap_or("?");
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!("add to .gitignore ({})", name));
    let tw = block.inner(area).width.max(1);
    let body = format!(
        "Edit pattern (▏ = caret). Example: replace a path with *.log to ignore every .log file\n\n{}",
        truncate_lines(&gitignore_buffer_display(buffer, cursor_char), tw)
    );
    let p = Paragraph::new(truncate_lines(&body, tw)).block(block);
    frame.render_widget(p, area);
}

fn draw_branch_create_edit(
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[Row],
    repo_idx: usize,
    buffer: &str,
    cursor_char: usize,
) {
    let name = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git { name, .. } = r;
            name.as_str()
        })
        .unwrap_or("?");
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!("new branch ({})", name));
    let tw = block.inner(area).width.max(1);
    let body = format!(
        "git switch -c <name> from current HEAD (▏ = caret)\n\n{}",
        truncate_lines(&gitignore_buffer_display(buffer, cursor_char), tw)
    );
    let p = Paragraph::new(truncate_lines(&body, tw)).block(block);
    frame.render_widget(p, area);
}

fn draw_status_help(frame: &mut Frame<'_>, area: Rect, rows: &[Row], repo_idx: usize) {
    let name = rows
        .get(repo_idx)
        .map(|r| {
            let Row::Git { name, .. } = r;
            name.as_str()
        })
        .unwrap_or("?");
    let text = format!(
        "Status column hotkeys ({})\n\n\
         Alt+?     this help\n\
         Alt+r     restore working-tree file from HEAD (confirm)\n\
         Alt+Shift+r  reset whole repo: reset --hard && clean -fd (confirm)\n\
         Alt+a     git add (stage) selected path\n\
         Alt+u     unstage (restore --staged)\n\
         Alt+d     git diff HEAD for the selected file, shown in less\n\
         Alt+i     add pattern to .gitignore\n\
         Alt+s     git stash push\n\
         Alt+p     git stash pop\n\
         Alt+c     commit staged changes (editor shows the diff as comments)\n\n\
         Esc or q  dismiss",
        name
    );
    let block = Block::default().borders(Borders::ALL).title("status help");
    let tw = block.inner(area).width.max(1);
    let p = Paragraph::new(truncate_lines(&text, tw)).block(block);
    frame.render_widget(p, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::test_support::{ScratchDir, git, init_repo};

    fn path_of(line: &str) -> Option<String> {
        parse_porcelain_path(line)
    }

    #[test]
    fn porcelain_path_of_plain_lines() {
        assert_eq!(path_of(" M src/a.rs").as_deref(), Some("src/a.rs"));
        assert_eq!(path_of("?? dir/").as_deref(), Some("dir/"));
        assert_eq!(path_of("A  é.txt").as_deref(), Some("é.txt"));
    }

    #[test]
    fn porcelain_path_of_a_rename_is_the_new_path() {
        assert_eq!(path_of("R  old.rs -> new.rs").as_deref(), Some("new.rs"));
        assert_eq!(path_of("C  old.rs -> new.rs").as_deref(), Some("new.rs"));
        assert_eq!(path_of(" R old.rs -> new.rs").as_deref(), Some("new.rs"));
        assert_eq!(
            path_of(r#"R  "a b.txt" -> "c d.txt""#).as_deref(),
            Some("c d.txt")
        );
        assert_eq!(
            path_of(r#"R  plain.txt -> "c d.txt""#).as_deref(),
            Some("c d.txt")
        );
        assert_eq!(
            path_of(r#"R  "a b.txt" -> plain.txt"#).as_deref(),
            Some("plain.txt")
        );
    }

    #[test]
    fn porcelain_path_has_git_quoting_removed() {
        assert_eq!(path_of(r#"?? "a b.txt""#).as_deref(), Some("a b.txt"));
        assert_eq!(path_of(r#"?? "q\"t.txt""#).as_deref(), Some("q\"t.txt"));
        assert_eq!(path_of(r#"?? "b\\s.txt""#).as_deref(), Some("b\\s.txt"));
        assert_eq!(
            path_of(r#"?? "tab\there.txt""#).as_deref(),
            Some("tab\there.txt")
        );
        assert_eq!(
            path_of(r#"?? "\a\b\f\n\r\v""#).as_deref(),
            Some("\u{7}\u{8}\u{c}\n\r\u{b}")
        );
    }

    #[test]
    fn porcelain_path_decodes_octal_escapes_as_utf8_bytes() {
        assert_eq!(path_of(r#"?? "\303\251.txt""#).as_deref(), Some("é.txt"));
        assert_eq!(
            path_of(r#"R  "\303\251.txt" -> "x -> z.txt""#).as_deref(),
            Some("x -> z.txt")
        );
    }

    #[test]
    fn porcelain_path_that_is_not_valid_utf8_is_none() {
        // 0xff never appears in UTF-8, and 0xe9 is `é` in Latin-1 but starts an unfinished
        // sequence in UTF-8.
        assert_eq!(path_of(r#"?? "\377.txt""#), None);
        assert_eq!(path_of(r#"?? "\351.txt""#), None);
        assert_eq!(path_of(r#"R  old.txt -> "\351.txt""#), None);
    }

    #[test]
    fn porcelain_path_with_an_arrow_in_its_name_is_not_split_unless_renamed() {
        assert_eq!(path_of(r#"?? "x -> y.txt""#).as_deref(), Some("x -> y.txt"));
        assert_eq!(path_of("?? x -> y.txt").as_deref(), Some("x -> y.txt"));
    }

    #[test]
    fn porcelain_path_of_a_malformed_line_is_none() {
        assert_eq!(path_of(""), None);
        assert_eq!(path_of("M"), None);
        assert_eq!(path_of("MMx"), None);
        assert_eq!(path_of("M  "), None);
        assert_eq!(path_of("R  only-one-path.rs"), None);
        assert_eq!(path_of(r#"?? "unterminated"#), None);
        assert_eq!(path_of(r#"?? "bad\q""#), None);
        assert_eq!(path_of(r#"?? "bad\30""#), None);
        assert_eq!(path_of(r#"?? "a"b"#), None);
    }

    fn status_lines(dir: &Path) -> Vec<String> {
        git_status_porcelain(dir)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The paths in the index, sorted.
    fn index_paths(dir: &Path) -> Vec<String> {
        let mut paths: Vec<String> = git(dir, &["ls-files", "--cached", "-z"])
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
        paths.sort();
        paths
    }

    /// The path of every status line, sorted.
    fn status_paths(dir: &Path) -> Vec<String> {
        let mut paths: Vec<String> = (0..status_lines(dir).len())
            .map(|i| selected_porcelain_rel_path(dir, i).unwrap())
            .collect();
        paths.sort();
        paths
    }

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        names.sort();
        names
    }

    fn is_ignored(dir: &Path, name: &str) -> bool {
        let o = git_c(dir, &["check-ignore", "-q", "--", name]).unwrap();
        match o.status.code() {
            Some(0) => true,
            Some(1) => false,
            _ => panic!(
                "git check-ignore {name:?} failed: {}",
                String::from_utf8_lossy(&o.stderr)
            ),
        }
    }

    // The tests below stage files with `git add -A` before they read the status, so that every
    // file has a status line whatever value of `status.showUntrackedFiles` is in effect.

    #[test]
    fn paths_that_git_quotes_can_be_staged_unstaged_and_renamed() {
        let repo = init_repo("quoted-paths");
        let dir = repo.path();
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let names = ["a b.txt", "x -> y.txt", "é.txt"];
        for name in names {
            std::fs::write(dir.join(name), "one\n").unwrap();
        }
        git(dir, &["add", "-A"]);

        let staged = status_lines(dir);
        assert!(staged.iter().all(|l| l.starts_with("A  ")), "{staged:?}");
        let paths = status_paths(dir);
        assert_eq!(paths, sorted(&names));

        for rel in &paths {
            git_unstage_path(dir, rel).unwrap();
        }
        assert_eq!(index_paths(dir), Vec::<String>::new());
        for rel in &paths {
            git_add_path(dir, rel).unwrap();
        }
        assert_eq!(index_paths(dir), sorted(&names));

        git(dir, &["commit", "-q", "-m", "second"]);
        git(dir, &["mv", "a b.txt", "c -> d.txt"]);
        let renamed = status_lines(dir);
        // Configuration from the environment can turn rename detection off. The new path then
        // has an `A  ` line of its own.
        let renames = git(dir, &["config", "--type=bool", "status.renames"]);
        if renames.trim() == "true" {
            assert_eq!(renamed.len(), 1, "{renamed:?}");
            assert!(renamed[0].starts_with("R  "), "{renamed:?}");
        }
        assert!(
            (0..renamed.len())
                .any(|i| selected_porcelain_rel_path(dir, i).as_deref() == Some("c -> d.txt")),
            "no line for the new path in {renamed:?}"
        );
        git_unstage_path(dir, "c -> d.txt").unwrap();
        assert_eq!(index_paths(dir), sorted(&["x -> y.txt", "é.txt"]));
        assert!(dir.join("c -> d.txt").exists());
    }

    #[test]
    fn a_file_in_a_subdirectory_is_staged_from_the_top_level() {
        let repo = init_repo("subdirectory");
        let sub = repo.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "one\n").unwrap();
        git(repo.path(), &["add", "-A"]);
        git(repo.path(), &["commit", "-q", "-m", "first"]);
        std::fs::write(sub.join("a.txt"), "two\n").unwrap();

        let top = repo_toplevel(&sub).unwrap();
        assert_eq!(top, std::fs::canonicalize(repo.path()).unwrap());
        assert_eq!(status_lines(&top), [" M sub/a.txt"]);
        let rel = selected_porcelain_rel_path(&top, 0).unwrap();
        assert_eq!(rel, "sub/a.txt");
        // Git resolves the path against the directory it runs in, so the path that status
        // printed does not name the file from inside `sub`.
        assert!(git_add_path(&sub, &rel).is_err());
        git_add_path(&top, &rel).unwrap();
        assert_eq!(status_lines(&top), ["M  sub/a.txt"]);
    }

    #[test]
    fn the_pattern_written_for_a_path_ignores_that_path_and_no_other() {
        let repo = init_repo("ignore-patterns");
        let dir = repo.path();
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let names = [
            "c -> d.txt",
            "a[1].txt",
            "#x.txt",
            "!y.txt",
            "b\\s.txt",
            "star*.txt",
            "q?.txt",
            "trail ",
            " lead",
        ];
        for name in names {
            std::fs::write(dir.join(name), "one\n").unwrap();
        }
        git(dir, &["add", "-A"]);
        let paths = status_paths(dir);
        assert_eq!(paths, sorted(&names));
        git(dir, &["reset", "-q"]);

        for rel in &paths {
            let pattern = gitignore_pattern_for_path(rel).unwrap();
            append_gitignore_line(dir, &pattern).unwrap();
        }
        for name in names {
            assert!(is_ignored(dir, name), "{name:?} is not ignored");
        }
        // Each of these would be ignored if an escape were missing: `a1.txt` (`[1]` read as a
        // character class), `bs.txt` (backslash read as an escape), `starry.txt` and `qz.txt`
        // (wildcards), and `trail` and `lead` (whitespace removed from the ends of the pattern).
        for other in ["a1.txt", "bs.txt", "starry.txt", "qz.txt", "trail", "lead"] {
            assert!(!is_ignored(dir, other), "{other:?} is ignored");
        }
    }

    #[test]
    fn gitignore_pattern_escapes_the_characters_that_have_a_meaning_in_a_pattern() {
        let pattern = |path: &str| gitignore_pattern_for_path(path).unwrap();
        assert_eq!(pattern("src/a.rs"), "src/a.rs");
        assert_eq!(pattern("dir/"), "dir/");
        assert_eq!(pattern("a[1].txt"), "a\\[1].txt");
        assert_eq!(pattern("a*b?c"), "a\\*b\\?c");
        assert_eq!(pattern("b\\s.txt"), "b\\\\s.txt");
        assert_eq!(pattern("#x.txt"), "\\#x.txt");
        assert_eq!(pattern("!x.txt"), "\\!x.txt");
        assert_eq!(pattern("a#b!c"), "a#b!c");
        assert_eq!(pattern("dir/#x"), "dir/#x");
    }

    #[test]
    fn gitignore_pattern_escapes_leading_and_trailing_whitespace() {
        let pattern = |path: &str| gitignore_pattern_for_path(path).unwrap();
        assert_eq!(pattern("a b"), "a b");
        assert_eq!(pattern("x  "), "x\\ \\ ");
        assert_eq!(pattern(" x"), "\\ x");
        assert_eq!(pattern("x\t"), "x\\\t");
        assert_eq!(pattern(" #x"), "\\ #x");
        assert_eq!(pattern("x\\ "), "x\\\\\\ ");
    }

    #[test]
    fn gitignore_pattern_of_a_path_with_a_newline_is_none() {
        assert_eq!(gitignore_pattern_for_path("a\nb.txt"), None);
    }

    #[test]
    fn gitignore_pattern_of_a_path_that_ends_in_a_macos_option_key_leftover_is_none() {
        for last in ['^', '`', '\u{00b4}', '\u{00a8}', '\u{02c6}', '\u{02dc}'] {
            let path = format!("notes{last}");
            assert_eq!(gitignore_pattern_for_path(&path), None, "{path:?}");
        }
        assert_eq!(
            gitignore_pattern_for_path("a^b.txt").as_deref(),
            Some("a^b.txt")
        );
    }

    #[test]
    fn a_utf8_name_still_parses_with_core_quote_path_false() {
        let repo = init_repo("quote-path-false");
        let dir = repo.path();
        git(dir, &["config", "core.quotePath", "false"]);
        std::fs::write(dir.join("é.txt"), "one\n").unwrap();
        git(dir, &["add", "-A"]);
        assert_eq!(status_paths(dir), ["é.txt"]);
    }

    // macOS refuses to create a file whose name is not valid UTF-8.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_has_no_path_even_with_core_quote_path_false() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let repo = init_repo("quote-path-non-utf8");
        let dir = repo.path();
        git(dir, &["config", "core.quotePath", "false"]);
        std::fs::write(dir.join(OsStr::from_bytes(b"bad\xff.txt")), "one\n").unwrap();
        assert_eq!(selected_porcelain_rel_path(dir, 0), None);
    }

    #[test]
    fn trimming_a_gitignore_pattern_keeps_an_escaped_trailing_space() {
        assert_eq!(trim_gitignore_pattern("  yarn.lock  "), "yarn.lock");
        assert_eq!(trim_gitignore_pattern("x\\ "), "x\\ ");
        assert_eq!(trim_gitignore_pattern("x\\ \\   "), "x\\ \\ ");
        // The two backslashes are an escaped backslash, so the space is not escaped.
        assert_eq!(trim_gitignore_pattern("x\\\\ "), "x\\\\");
        assert_eq!(trim_gitignore_pattern("x\\"), "x\\");
        assert_eq!(trim_gitignore_pattern("   "), "");
    }

    #[test]
    fn trailing_stray_characters_are_removed_from_a_gitignore_pattern() {
        assert_eq!(
            trim_gitignore_trailing_ghosts("yarn.lock\u{02c6}"),
            "yarn.lock"
        );
        assert_eq!(
            trim_gitignore_trailing_ghosts("  yarn.lock\u{02c6}\u{00a8}^\u{00b4}  "),
            "yarn.lock"
        );
        assert_eq!(trim_gitignore_trailing_ghosts("\u{02c6}\u{02dc}`"), "");
        assert_eq!(
            trim_gitignore_trailing_ghosts("yarn\u{02c6}.lock"),
            "yarn\u{02c6}.lock"
        );
        assert_eq!(trim_gitignore_trailing_ghosts("x\\ "), "x\\ ");
    }

    #[test]
    fn a_commit_is_confirmed_on_main_and_when_the_branch_is_unknown() {
        assert!(commit_needs_confirmation("main"));
        assert!(commit_needs_confirmation(BRANCH_LABEL_ERROR));
        assert!(!commit_needs_confirmation("feature/main"));
        assert!(!commit_needs_confirmation("<detached-abc1234>"));
    }

    #[test]
    fn staged_index_column_marks_staged_lines_only() {
        assert!(porcelain_line_has_staged_index("M  f"));
        assert!(porcelain_line_has_staged_index("A  f"));
        assert!(porcelain_line_has_staged_index("MM f"));
        assert!(!porcelain_line_has_staged_index(" M f"));
        assert!(!porcelain_line_has_staged_index("?? f"));
        assert!(!porcelain_line_has_staged_index("!! f"));
        assert!(!porcelain_line_has_staged_index(""));
    }

    fn gitignore_text(dir: &ScratchDir) -> String {
        std::fs::read_to_string(dir.path().join(".gitignore")).unwrap()
    }

    #[test]
    fn append_gitignore_line_creates_the_file() {
        let dir = ScratchDir::new("ignore-new");
        append_gitignore_line(dir.path(), "yarn.lock").unwrap();
        assert_eq!(gitignore_text(&dir), "yarn.lock\n");
    }

    #[test]
    fn append_gitignore_line_after_a_terminated_last_line() {
        let dir = ScratchDir::new("ignore-terminated");
        std::fs::write(dir.path().join(".gitignore"), "/target\n").unwrap();
        append_gitignore_line(dir.path(), "  yarn.lock ").unwrap();
        assert_eq!(gitignore_text(&dir), "/target\nyarn.lock\n");
    }

    #[test]
    fn append_gitignore_line_after_an_unterminated_last_line() {
        let dir = ScratchDir::new("ignore-unterminated");
        std::fs::write(dir.path().join(".gitignore"), "/target").unwrap();
        append_gitignore_line(dir.path(), "yarn.lock").unwrap();
        assert_eq!(gitignore_text(&dir), "/target\nyarn.lock\n");
    }

    #[test]
    fn append_gitignore_line_keeps_an_escaped_trailing_space() {
        let dir = ScratchDir::new("ignore-trailing-space");
        append_gitignore_line(dir.path(), "name\\ ").unwrap();
        assert_eq!(gitignore_text(&dir), "name\\ \n");
    }

    #[test]
    fn append_gitignore_line_does_not_create_a_file_for_a_blank_line() {
        let dir = ScratchDir::new("ignore-blank");
        append_gitignore_line(dir.path(), "   ").unwrap();
        assert!(!dir.path().join(".gitignore").exists());
    }

    fn branches(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn branch_filter_ignores_case_and_matches_substrings() {
        assert!(branch_matches_filter("feature/Login", ""));
        assert!(branch_matches_filter("feature/Login", "login"));
        assert!(branch_matches_filter("feature/login", "LOGIN"));
        assert!(!branch_matches_filter("feature/login", "logout"));
    }

    #[test]
    fn the_branch_list_names_the_current_branch_when_a_tag_has_the_same_name() {
        let repo = init_repo("branch-list-tag");
        let dir = repo.path();
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(dir, &["branch", "dev"]);
        git(dir, &["tag", "main"]);
        let list = list_branches(dir).unwrap();
        assert_eq!(list, ["dev", "main"]);
        assert_eq!(
            index_of_current_branch(&branch_display(dir).unwrap(), &list),
            Some(1)
        );
    }

    #[test]
    fn filtered_branch_indices_point_into_the_original_list() {
        let all = branches(&["dev", "Feature/a", "main", "feature/b"]);
        assert_eq!(filtered_branch_indices(&all, "feature"), vec![1, 3]);
        assert_eq!(filtered_branch_indices(&all, ""), vec![0, 1, 2, 3]);
        assert!(filtered_branch_indices(&all, "zzz").is_empty());
    }

    #[test]
    fn index_of_current_branch_is_none_when_detached_or_missing() {
        let all = branches(&["dev", "main"]);
        assert_eq!(index_of_current_branch("main", &all), Some(1));
        assert_eq!(index_of_current_branch("gone", &all), None);
        assert_eq!(index_of_current_branch("<detached-abc1234>", &all), None);
    }

    #[test]
    fn filtered_selection_follows_head_within_the_filtered_list() {
        let all = branches(&["dev", "feature/a", "feature/b", "main"]);
        let mut state = ListState::default();

        sync_filtered_selection_from_head("main", &all, "", &mut state);
        assert_eq!(state.selected(), Some(3));

        sync_filtered_selection_from_head("feature/b", &all, "feature", &mut state);
        assert_eq!(state.selected(), Some(1));
    }

    #[test]
    fn filtered_selection_falls_back_to_the_first_row_or_none() {
        let all = branches(&["dev", "feature/a", "main"]);
        let mut state = ListState::default();

        sync_filtered_selection_from_head("main", &all, "feature", &mut state);
        assert_eq!(state.selected(), Some(0));

        sync_filtered_selection_from_head("<detached-abc1234>", &all, "", &mut state);
        assert_eq!(state.selected(), Some(0));

        sync_filtered_selection_from_head("main", &all, "zzz", &mut state);
        assert_eq!(state.selected(), None);
    }

    #[test]
    fn status_selection_wraps_at_both_ends() {
        assert_eq!(status_selection_move_up(0, 3), 2);
        assert_eq!(status_selection_move_up(2, 3), 1);
        assert_eq!(status_selection_move_down(2, 3), 0);
        assert_eq!(status_selection_move_down(0, 3), 1);
    }

    #[test]
    fn status_selection_of_an_empty_list_is_zero() {
        assert_eq!(status_selection_move_up(5, 0), 0);
        assert_eq!(status_selection_move_down(5, 0), 0);
    }

    #[test]
    fn status_scroll_keeps_the_selection_visible() {
        let mut scroll = 0;
        ensure_status_scroll_visible(&mut scroll, 7, 5, 20);
        assert_eq!(scroll, 3);

        ensure_status_scroll_visible(&mut scroll, 1, 5, 20);
        assert_eq!(scroll, 1);

        ensure_status_scroll_visible(&mut scroll, 3, 5, 20);
        assert_eq!(scroll, 1);
    }

    #[test]
    fn status_scroll_is_clamped_to_the_last_full_viewport() {
        let mut scroll = 18;
        ensure_status_scroll_visible(&mut scroll, 19, 5, 20);
        assert_eq!(scroll, 15);

        let mut scroll = 4;
        ensure_status_scroll_visible(&mut scroll, 1, 5, 3);
        assert_eq!(scroll, 0);

        let mut scroll = 4;
        ensure_status_scroll_visible(&mut scroll, 0, 5, 0);
        assert_eq!(scroll, 0);

        let mut scroll = 4;
        ensure_status_scroll_visible(&mut scroll, 0, 0, 20);
        assert_eq!(scroll, 0);
    }
}
