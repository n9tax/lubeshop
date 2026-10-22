//! Rendering. Pure view code: it reads `App` state and draws — no logic.
//!
//! Colours come from the active [`Theme`], stashed in a thread-local for the
//! duration of a frame so the many small render helpers don't each need it
//! threaded through their signatures.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use gwm_core::library::{human_size, Integrity};
use gwm_core::models::MediaItem;

use crate::app::{menu_key_pos, menu_position, MENU_COLUMNS, App, Focus, LibRow, Screen, DRIVE_OPTIONS, MENU_ITEMS, MENU_KEYS, SETTINGS_DIAG_ROW, TUNE_PARAMS};
use crate::count_job::CountState;
use crate::version_job::VersionState;
use crate::text_input::TextInput;
use crate::theme::{self, Theme};

/// Success check-mark. The default Windows console font frequently lacks U+2713
/// and renders it as a tofu box (a block with a `?`), so use an ASCII mark there;
/// keep the nicer glyph everywhere else. Kept to one column so the `[x]`/`[ ]`
/// tool badges stay aligned.
#[cfg(not(windows))]
const CHECK: &str = "✓";
#[cfg(windows)]
const CHECK: &str = "x";

thread_local! {
    static THEME: Cell<Theme> = const { Cell::new(theme::DARK) };
}

fn theme() -> Theme {
    THEME.with(Cell::get)
}

/// Base fill (theme text on theme background).
fn base() -> Style {
    Style::default().fg(theme().text).bg(theme().bg)
}

/// Highlight style for selected rows.
fn hl() -> Style {
    Style::default()
        .fg(theme().hl_fg)
        .bg(theme().hl_bg)
        .add_modifier(Modifier::BOLD)
}

/// Dimmed/secondary text.
fn dim() -> Style {
    Style::default().fg(theme().dim)
}

fn accented() -> Style {
    Style::default().fg(theme().accent).add_modifier(Modifier::BOLD)
}

pub fn render(app: &mut App, frame: &mut Frame) {
    THEME.with(|t| t.set(app.theme));
    let area = frame.area();
    // Paint the whole surface in the theme background first.
    frame.render_widget(Block::default().style(base()), area);

    // The bottom bar is one line when the hint fits, but a long hint (crowded
    // screens like Library/Browse) or a long notice (e.g. an install link) grows
    // it enough to wrap the whole message instead of running off the edge.
    let w = area.width.saturating_sub(2).max(1) as usize;
    let status_chars = match &app.notice {
        Some(notice) => notice.chars().count() + 2,
        None => status_hint(app).chars().count(),
    };
    let status_h = ((status_chars / w) as u16 + 1).clamp(1, 5);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(status_h),
        ])
        .split(area);

    render_header(app, frame, chunks[0]);
    match app.screen {
        Screen::Menu => render_menu(app, frame, chunks[1]),
        Screen::Library => render_library(app, frame, chunks[1]),
        Screen::LibraryConfirmDelete => render_delete_confirm(app, frame, chunks[1]),
        Screen::LibraryRename => render_rename(app, frame, chunks[1]),
        Screen::LibraryMove => render_library_move(app, frame, chunks[1]),
        Screen::EditNotes => render_edit_notes(app, frame, chunks[1]),
        Screen::NewFolder => render_new_folder(app, frame, chunks[1]),
        Screen::FormatPicker => render_format_picker(app, frame, chunks[1]),
        Screen::DrivePicker => render_drive_picker(app, frame, chunks[1]),
        Screen::NameInput => render_name_input(app, frame, chunks[1]),
        Screen::ReadOptions => render_read_options(app, frame, chunks[1]),
        Screen::BatchSetup => render_batch_setup(app, frame, chunks[1]),
        Screen::BatchWriteSelect => render_bwrite_select(app, frame, chunks[1]),
        Screen::BatchWritePrompt => render_bwrite_prompt(app, frame, chunks[1]),
        Screen::TestMedia => render_test_media(app, frame, chunks[1]),
        Screen::TestConfirm => render_test_confirm(app, frame, chunks[1]),
        Screen::Testing => render_testing(app, frame, chunks[1]),
        Screen::TestDone => render_test_done(app, frame, chunks[1]),
        Screen::ConditionConfirm => render_condition_confirm(app, frame, chunks[1]),
        Screen::Conditioning => render_conditioning(app, frame, chunks[1]),
        Screen::ConditionDone => render_condition_done(app, frame, chunks[1]),
        Screen::BatchPrompt => render_batch_prompt(app, frame, chunks[1]),
        Screen::Reading | Screen::ReadDone => render_reading(app, frame, chunks[1]),
        Screen::Converting => render_converting(app, frame, chunks[1]),
        Screen::IpfChoice => render_ipf_choice(app, frame, chunks[1]),
        Screen::UsbDetected => render_usb_detected(app, frame, chunks[1]),
        Screen::UsbImporting => render_usb_importing(app, frame, chunks[1]),
        Screen::IdentifyDone => render_identify_done(app, frame, chunks[1]),
        Screen::CustomFormats => render_custom_formats(app, frame, chunks[1]),
        Screen::CustomFormatForm => render_custom_format_form(app, frame, chunks[1]),
        Screen::DiagOptions => render_diag_options(app, frame, chunks[1]),
        Screen::Diag => render_diag(app, frame, chunks[1]),
        Screen::CleanOptions => render_clean_options(app, frame, chunks[1]),
        Screen::Scanning => render_scanning(app, frame, chunks[1]),
        Screen::Ti99Transfer | Screen::Ti99Done => render_ti99(app, frame, chunks[1]),
        Screen::WriteSource => render_write_source(app, frame, chunks[1]),
        Screen::WriteFluxMode => render_write_flux_mode(app, frame, chunks[1]),
        Screen::WriteConfirm => render_write_confirm(app, frame, chunks[1]),
        Screen::Writing | Screen::WriteDone => render_writing(app, frame, chunks[1]),
        Screen::Verifying => render_verifying(app, frame, chunks[1]),
        Screen::Settings => render_settings(app, frame, chunks[1]),
        Screen::DriveTuning => render_drive_tuning(app, frame, chunks[1]),
        Screen::TuningSaveName => render_tuning_save(app, frame, chunks[1]),
        Screen::TuningProfiles => render_tuning_profiles(app, frame, chunks[1]),
        Screen::DriverPicker => render_driver_picker(app, frame, chunks[1]),
        Screen::OptionPicker => render_option_picker(app, frame, chunks[1]),
        Screen::Browse => render_browse(app, frame, chunks[1]),
        Screen::BrowseInput => render_browse_input(app, frame, chunks[1]),
        Screen::BrowseConfirmDelete => render_browse_confirm_delete(app, frame, chunks[1]),
        Screen::FileBrowse => render_file_browse(app, frame, chunks[1]),
        Screen::HexView => render_hex(app, frame, chunks[1]),
        Screen::TextEdit => render_text(app, frame, chunks[1]),
        Screen::NewImageName => render_new_image(app, frame, chunks[1]),
        Screen::Tools => render_tools(app, frame, chunks[1]),
        Screen::ToolConfirm => render_tool_confirm(app, frame, chunks[1]),
        Screen::Installing => render_installing(app, frame, chunks[1]),
        Screen::ArchiveSearch => render_archive_search(app, frame, chunks[1]),
        Screen::ArchiveFetching => render_archive_fetching(app, frame, chunks[1]),
        Screen::ArchiveResults => render_archive_results(app, frame, chunks[1]),
        Screen::ArchiveFiles => render_archive_files(app, frame, chunks[1]),
        Screen::ArchiveDownloading => render_archive_downloading(app, frame, chunks[1]),
        Screen::GotekFormat => render_gotek_format(app, frame, chunks[1]),
        Screen::GotekDrive => render_gotek_drive(app, frame, chunks[1]),
        Screen::GotekName => render_gotek_name(app, frame, chunks[1]),
        Screen::GotekSending => render_gotek_sending(app, frame, chunks[1]),
        Screen::GotekDone => render_gotek_done(app, frame, chunks[1]),
    }
    render_status(app, frame, chunks[2]);
}

fn bordered(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme().border).bg(theme().bg))
        .style(base())
        .title(format!(" {title} "))
        .title_style(accented())
}

fn para(lines: Vec<Line<'static>>) -> Paragraph<'static> {
    Paragraph::new(lines).style(base())
}

/// The upper-right badge: a red warning shown only when `gw` is unavailable.
/// (The app degrades gracefully, so the user only needs to know when it's
/// *missing* — the working version isn't worth the space.)
fn header_badges(app: &App) -> Vec<Span<'static>> {
    let mut badges = Vec::new();
    if !app.core.gw.available {
        badges.push(Span::styled(
            " gw: unavailable ",
            Style::default().fg(Color::White).bg(theme().danger),
        ));
    }
    // "update available" / "restart to apply" badge (menu action `U`).
    if app.update_restart_pending {
        badges.push(Span::styled(
            " restart to update ",
            Style::default().fg(Color::Black).bg(theme().success),
        ));
    } else if let Some(info) = &app.update_info {
        badges.push(Span::styled(
            format!(" update {} — press U ", info.version),
            Style::default().fg(Color::Black).bg(theme().warning),
        ));
    }
    badges
}

fn render_header(app: &App, frame: &mut Frame, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme().border).bg(theme().bg))
        .style(base());
    let inner = block.inner(area);
    frame.render_widget(block, area);

    // Title centred; the version / status badges live at the right of the same
    // line, freeing the whole footer for command hints.
    let title = Paragraph::new(Line::from(vec![
        Span::styled("The Lube Shop", accented()),
        Span::styled(format!(" {}", env!("CARGO_PKG_VERSION")), dim()),
        Span::styled("  ·  Greaseweazle disk imaging", dim()),
    ]))
    .style(base())
    .alignment(Alignment::Center);
    frame.render_widget(title, inner);

    let badge = Paragraph::new(Line::from(header_badges(app)))
        .style(base())
        .alignment(Alignment::Right);
    frame.render_widget(badge, inner);
}

fn render_menu(app: &App, frame: &mut Frame, area: Rect) {
    // One menu row: marker, label with its accelerator letter underlined.
    let item = |i: usize| -> ListItem<'static> {
        let label = MENU_ITEMS[i];
        let selected = i == app.menu_index;
        let (marker, style) = if selected { ("▸ ", hl()) } else { ("  ", base()) };
        let mut spans = vec![Span::styled(marker.to_string(), style)];
        match MENU_KEYS.get(i).and_then(|k| menu_key_pos(label, *k)) {
            Some(p) => {
                let (head, rest) = label.split_at(p);
                let mut it = rest.chars();
                let letter = it.next().map(|c| c.to_string()).unwrap_or_default();
                let tail: String = it.collect();
                spans.push(Span::styled(head.to_string(), style));
                spans.push(Span::styled(letter, style.add_modifier(Modifier::UNDERLINED | Modifier::BOLD)));
                spans.push(Span::styled(tail, style));
            }
            None => spans.push(Span::styled(label.to_string(), style)),
        }
        // The RPM item carries a live "testing…"/result note beside its label.
        if label == "Test drive RPM" {
            if let Some(note) = app.rpm_menu_note() {
                spans.push(Span::styled(format!("   {note}"), dim()));
            }
        }
        ListItem::new(Line::from(spans))
    };
    let (active, _) = menu_position(app.menu_index);

    // Too narrow for three columns side by side: stack the groups instead.
    if area.width < 78 {
        let mut items = Vec::new();
        let mut selected_row = 0;
        for (c, (title, members)) in MENU_COLUMNS.iter().enumerate() {
            if c > 0 {
                items.push(ListItem::new(Line::from("")));
            }
            let style = if c == active { accented().add_modifier(Modifier::BOLD) } else { dim() };
            items.push(ListItem::new(Line::from(Span::styled(format!(" {title}"), style))));
            for &i in members.iter() {
                if i == app.menu_index {
                    selected_row = items.len();
                }
                items.push(item(i));
            }
        }
        // Stateful so a short terminal scrolls to keep the cursor in view.
        let mut state = ListState::default().with_selected(Some(selected_row));
        frame.render_stateful_widget(List::new(items).style(base()).block(bordered("Main Menu")), area, &mut state);
        return;
    }

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(37), Constraint::Percentage(35), Constraint::Percentage(28)])
        .split(area);
    for (c, (title, members)) in MENU_COLUMNS.iter().enumerate() {
        let mut block = bordered(title);
        // The column holding the cursor gets an accent border.
        if c == active {
            block = block.border_style(Style::default().fg(theme().accent).bg(theme().bg));
        } else {
            block = block.title_style(dim());
        }
        let items: Vec<ListItem> = std::iter::once(ListItem::new(Line::from("")))
            .chain(members.iter().map(|&i| item(i)))
            .collect();
        frame.render_widget(List::new(items).style(base()).block(block), cols[c]);
    }
}

fn render_library(app: &mut App, frame: &mut Frame, area: Rect) {
    if app.library.is_empty() {
        let empty = para(vec![
            Line::from(""),
            Line::from("Your library is empty."),
            Line::from(""),
            Line::from("Read a disk to populate it."),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
        .block(bordered("Library (0)"));
        frame.render_widget(empty, area);
        return;
    }

    let body = if app.lib_filtering || !app.lib_filter.is_empty() {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(3), Constraint::Min(0)])
            .split(area);
        let cursor = if app.lib_filtering { "▏" } else { "" };
        let filter = para(vec![Line::from(vec![
            Span::styled("Filter: ", dim()),
            Span::raw(app.lib_filter.clone()),
            Span::styled(cursor.to_string(), Style::default().fg(theme().accent)),
        ])])
        .block(bordered("Search  ('/' focus · Esc clear)"));
        frame.render_widget(filter, rows[0]);
        rows[1]
    } else {
        area
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(body);

    let crumb = if app.lib_subpath.as_os_str().is_empty() {
        "Library".to_string()
    } else {
        format!("Library / {}", app.lib_subpath.display())
    };

    let rows = app.library_rows();
    let file_count = rows.iter().filter(|r| matches!(r, LibRow::File(_))).count();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| match row {
            LibRow::Parent => ListItem::new(Line::from(Span::styled(
                "..".to_string(),
                Style::default().fg(theme().accent).add_modifier(Modifier::BOLD),
            ))),
            LibRow::Folder(name) => ListItem::new(Line::from(Span::styled(
                format!("{name}/"),
                Style::default().fg(theme().accent).add_modifier(Modifier::BOLD),
            ))),
            LibRow::File(id) => {
                let item = app.library.iter().find(|it| it.id == *id);
                let name = item
                    .map(|it| {
                        Path::new(&it.path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(it.path.as_str())
                            .to_string()
                    })
                    .unwrap_or_default();
                let format = item.and_then(|it| it.format.as_deref()).unwrap_or("—");
                let kind = item.map(|it| it.kind.as_str()).unwrap_or("");
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{name:<24}"), Style::default().add_modifier(Modifier::BOLD)),
                    Span::styled(format!("{kind:<6}"), dim()),
                    Span::raw(format!(" {format}")),
                ]))
            }
        })
        .collect();

    let detail = app
        .lib_state
        .selected()
        .and_then(|i| rows.get(i))
        .and_then(|row| match row {
            LibRow::File(id) => app.library.iter().find(|it| it.id == *id).cloned(),
            _ => None,
        });

    let title = match app.indexing_note() {
        Some(note) => format!("{crumb} ({file_count}) · {note}"),
        None => format!("{crumb} ({file_count})"),
    };
    let list = List::new(items)
        .style(base())
        .block(bordered(&title))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, cols[0], &mut app.lib_state);

    render_library_details(detail.as_ref(), &app.verify_results, frame, cols[1]);
}

fn detail_field(label: &str, value: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:>8}: "), dim()),
        Span::styled(value.to_string(), Style::default().fg(theme().text)),
    ])
}

fn render_library_details(
    item: Option<&MediaItem>,
    verify: &HashMap<i64, Integrity>,
    frame: &mut Frame,
    area: Rect,
) {
    let block = bordered("Details");
    let Some(item) = item else {
        frame.render_widget(para(vec![Line::from("  No selection")]).block(block), area);
        return;
    };

    let name = Path::new(&item.path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(item.path.as_str());
    let sha = item
        .sha256
        .as_deref()
        .map(|s| format!("{}…", &s[..s.len().min(16)]))
        .unwrap_or_else(|| "—".to_string());

    let mut lines = vec![
        Line::from(Span::styled(name.to_string(), accented())),
        Line::from(""),
        detail_field("Kind", item.kind.as_str()),
        detail_field("Format", item.format.as_deref().unwrap_or("—")),
        detail_field("System", item.system.as_deref().unwrap_or("—")),
        detail_field("Size", &human_size(item.size_bytes)),
        detail_field("Source", item.source.as_str()),
        detail_field("Created", &item.created_at.format("%Y-%m-%d %H:%M").to_string()),
        detail_field("SHA-256", &sha),
    ];
    if !item.tags.is_empty() {
        lines.push(detail_field("Tags", &item.tags.join(", ")));
    }
    if let Some(notes) = &item.notes {
        lines.push(detail_field("Notes", notes));
    }
    if let Some(integrity) = verify.get(&item.id) {
        let color = match integrity {
            Integrity::Ok => theme().success,
            Integrity::Mismatch | Integrity::Missing => theme().danger,
            Integrity::NoBaseline => theme().warning,
        };
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("Integrity: ", dim()),
            Span::styled(integrity.label().to_string(), Style::default().fg(color)),
        ]));
    }

    frame.render_widget(para(lines).block(block).wrap(Wrap { trim: false }), area);
}

fn render_delete_confirm(app: &App, frame: &mut Frame, area: Rect) {
    let name = app.selected_name();
    let danger = Style::default().fg(theme().danger).add_modifier(Modifier::BOLD);
    let toggle = if app.delete_file { "[x]" } else { "[ ]" };
    let consequence = if app.delete_file {
        Line::from(Span::styled("  ⚠  The image file will be permanently deleted.", danger))
    } else {
        Line::from(Span::styled(
            "  The file stays on disk; only the catalog entry is removed.",
            dim(),
        ))
    };
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  Remove "),
            Span::styled(format!("“{name}”"), Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(" from the library?"),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled(format!("  {toggle} "), Style::default().fg(theme().accent)),
            Span::raw("also delete the file on disk   (press 'f' to toggle)"),
        ]),
        Line::from(""),
        consequence,
        Line::from(""),
        Line::from(vec![
            Span::styled("  Press 'y' to confirm", danger),
            Span::styled("    ·    Esc / 'n' to cancel", dim()),
        ]),
    ];
    frame.render_widget(para(lines).block(bordered("Delete from library")), area);
}

/// Tab stop width for display (assembler source relies on this to align columns).
const TAB_WIDTH: usize = 8;

/// A single display glyph for a non-tab character: a visible marker for control/C1
/// bytes so they don't garble the terminal, otherwise the character itself. Tabs
/// are handled by [`expand_char`] (they become spaces to the next tab stop), not
/// here. Display-only — the editor buffer always keeps the real bytes.
fn display_char(c: char) -> char {
    let u = c as u32;
    if u < 0x20 || (0x7f..=0x9f).contains(&u) {
        '·'
    } else {
        c
    }
}

/// Append the on-screen form of `c` to `out`, advancing the display column `col`.
/// A tab expands to spaces up to the next multiple of [`TAB_WIDTH`] so columns line
/// up like a real editor; everything else is one cell.
fn expand_char(out: &mut String, col: &mut usize, c: char) {
    if c == '\t' {
        let stop = (*col / TAB_WIDTH + 1) * TAB_WIDTH;
        for _ in *col..stop {
            out.push(' ');
        }
        *col = stop;
    } else {
        out.push(display_char(c));
        *col += 1;
    }
}

fn render_text(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = area.height.saturating_sub(2) as usize;
    app.text_rows = rows.max(1);

    let total = app.text_lines.len();
    let title = format!(
        "{} — text · {} · ln {}/{} col {}{}  (Ctrl-S save · Esc leave)",
        app.text_title,
        app.text_eol.label(),
        app.text_row + 1,
        total,
        app.text_col + 1,
        if app.text_dirty { " *" } else { "" },
    );

    let base_style = Style::default().fg(theme().text);
    let cursor_style = Style::default()
        .fg(theme().hl_fg)
        .bg(theme().hl_bg)
        .add_modifier(Modifier::BOLD);

    let start = app.text_scroll.min(total.saturating_sub(1));
    let end = (start + rows).min(total);
    let mut lines: Vec<Line> = Vec::new();
    for r in start..end {
        let chars = &app.text_lines[r];
        if r == app.text_row {
            let col = app.text_col.min(chars.len());
            let mut dcol = 0usize;
            // Text left of the cursor, tab-expanded (tracking the display column).
            let mut before = String::new();
            for &c in &chars[..col] {
                expand_char(&mut before, &mut dcol, c);
            }
            let mut spans = vec![Span::styled(before, base_style)];
            if col < chars.len() {
                // Cursor on a character: highlight its expanded cell(s) — a tab
                // highlights the whole run of spaces to the next tab stop.
                let mut cell = String::new();
                expand_char(&mut cell, &mut dcol, chars[col]);
                spans.push(Span::styled(cell, cursor_style));
                let mut after = String::new();
                for &c in &chars[col + 1..] {
                    expand_char(&mut after, &mut dcol, c);
                }
                spans.push(Span::styled(after, base_style));
            } else {
                // Cursor past the last character: a trailing highlighted space.
                spans.push(Span::styled(" ", cursor_style));
            }
            lines.push(Line::from(spans));
        } else {
            let mut s = String::new();
            let mut dcol = 0usize;
            for &c in chars {
                expand_char(&mut s, &mut dcol, c);
            }
            lines.push(Line::from(Span::styled(s, base_style)));
        }
    }
    frame.render_widget(para(lines).block(bordered(&title)), area);
}

fn render_hex(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = area.height.saturating_sub(2) as usize;
    // Record the viewport height so the key handler can keep the cursor on-screen.
    app.hex_rows = rows.max(1);

    let data = &app.hex_data;
    let editing = app.hex_edit;
    let title = if editing {
        format!(
            "{} — EDIT [{}]  byte {:#x}/{}{}  (Tab switch · Ctrl-S save · Esc leave)",
            app.hex_title,
            if app.hex_ascii { "ascii" } else { "hex" },
            app.hex_cursor,
            data.len(),
            if app.hex_dirty { " *" } else { "" },
        )
    } else {
        format!(
            "{} — {} bytes @ {:#010x}{}",
            app.hex_title,
            data.len(),
            app.hex_offset,
            if app.hex_editable() { "   (e edit)" } else { "" },
        )
    };

    let text_style = Style::default().fg(theme().text);
    let ascii_style = Style::default().fg(theme().accent);
    // The active column's cursor cell is a solid highlight; the other column's
    // matching cell gets an underline so both panes track the cursor.
    let cursor_style = Style::default()
        .fg(theme().hl_fg)
        .bg(theme().hl_bg)
        .add_modifier(Modifier::BOLD);
    let mirror_style = Style::default()
        .fg(theme().accent)
        .add_modifier(Modifier::UNDERLINED);
    let cur = app.hex_cursor;

    let mut lines: Vec<Line> = Vec::new();
    let mut off = app.hex_offset.min(data.len());
    for _ in 0..rows {
        if off >= data.len() {
            break;
        }
        let end = (off + 16).min(data.len());
        let mut spans: Vec<Span> = vec![Span::styled(format!("{off:08x}  "), dim())];
        for i in 0..16 {
            if i == 8 {
                spans.push(Span::raw(" "));
            }
            let idx = off + i;
            match data.get(idx) {
                Some(b) => {
                    let style = if editing && idx == cur {
                        if app.hex_ascii { mirror_style } else { cursor_style }
                    } else {
                        text_style
                    };
                    spans.push(Span::styled(format!("{b:02x}"), style));
                    spans.push(Span::raw(" "));
                }
                None => spans.push(Span::raw("   ")),
            }
        }
        // ASCII pane, per-character so the cursor cell can be highlighted.
        spans.push(Span::styled(" │", ascii_style));
        for idx in off..end {
            let b = data[idx];
            let ch = if (0x20..0x7f).contains(&b) { b as char } else { '.' };
            let style = if editing && idx == cur {
                if app.hex_ascii { cursor_style } else { mirror_style }
            } else {
                ascii_style
            };
            spans.push(Span::styled(ch.to_string(), style));
        }
        spans.push(Span::styled("│", ascii_style));
        lines.push(Line::from(spans));
        off += 16;
    }
    if data.is_empty() {
        lines.push(Line::from(Span::styled("  (empty file)", dim())));
    }
    frame.render_widget(para(lines).block(bordered(&title)), area);
}

fn render_new_folder(app: &App, frame: &mut Frame, area: Rect) {
    let here = if app.lib_subpath.as_os_str().is_empty() {
        "library root".to_string()
    } else {
        app.lib_subpath.display().to_string()
    };
    let mut field = vec![Span::styled("  Folder name: ", dim())];
    field.extend(input_spans(&app.folder_input));
    let lines = vec![
        Line::from(""),
        Line::from(vec![Span::styled("  In: ", dim()), Span::raw(here)]),
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(Span::styled(
            "  Creates a real folder on disk to organise media.",
            dim(),
        )),
        Line::from(Span::styled("  Enter to create · Esc to cancel", dim())),
    ];
    frame.render_widget(para(lines).block(bordered("New folder")), area);
}

fn render_edit_notes(app: &App, frame: &mut Frame, area: Rect) {
    let mut field = vec![Span::styled("  Notes: ", dim())];
    field.extend(input_spans(&app.notes_input));
    let lines = vec![
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(Span::styled(
            "  Freeform notes stored with this image in the catalog.",
            dim(),
        )),
        Line::from(Span::styled(
            "  ←/→ move · Enter to save · Esc to cancel",
            dim(),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Edit notes")), area);
}

fn render_rename(app: &App, frame: &mut Frame, area: Rect) {
    let mut field = vec![Span::styled("  New name: ", dim())];
    field.extend(input_spans(&app.rename_input));
    let lines = vec![
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(Span::styled(
            "  ←/→ move · Backspace/Del edit · Enter to rename · Esc to cancel",
            dim(),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Rename image")), area);
}

fn render_format_picker(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(area);

    // Top bar: the label editor when active, otherwise the search filter.
    if let Some((fmt, input)) = app.format_editing.as_ref() {
        let mut spans = vec![Span::styled(format!("{fmt}  "), dim())];
        spans.extend(input_spans(input));
        frame.render_widget(
            para(vec![Line::from(spans)])
                .block(bordered("Edit label (Enter save · empty resets to default · Esc cancel)")),
            rows[0],
        );
    } else {
        frame.render_widget(
            para(vec![Line::from(vec![
                Span::raw(app.format_filter.clone()),
                Span::styled("▏", Style::default().fg(theme().accent)),
            ])])
            .block(bordered("Filter (type to search · ↑/↓ move · Enter pick · Ctrl+E edit label)")),
            rows[0],
        );
    }

    let matches = app.filtered_formats();
    let count = matches.len();
    let items: Vec<ListItem> = matches
        .iter()
        .map(|fmt| {
            let star = if app.is_recent_format(fmt) { "★ " } else { "  " };
            let custom = app.core.settings.format_labels.contains_key(*fmt);
            let label = app.format_label(fmt);
            let mut spans = vec![
                Span::styled(star, Style::default().fg(theme().accent)),
                Span::styled(format!("{fmt:<24}"), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(label, dim()),
            ];
            if custom {
                spans.push(Span::styled("  ✎", Style::default().fg(theme().accent)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    drop(matches);

    let title = if app.is_decode_flow() {
        format!("Decode as… ({count} shown)")
    } else {
        format!("Formats ({count} shown)")
    };
    let list = List::new(items)
        .style(base())
        .block(bordered(&title))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, rows[1], &mut app.format_state);
}

fn render_drive_picker(app: &App, frame: &mut Frame, area: Rect) {
    let items: Vec<ListItem> = DRIVE_OPTIONS
        .iter()
        .enumerate()
        .map(|(i, (id, label))| {
            let selected = i == app.drive_index;
            let (marker, style) = if selected { ("▸ ", hl()) } else { ("  ", base()) };
            ListItem::new(Line::from(Span::styled(format!("{marker}{id}   {label}"), style)))
        })
        .collect();
    frame.render_widget(List::new(items).style(base()).block(bordered("Select Drive")), area);
}

/// Render a text field's contents with a visible block cursor at its position.
fn input_spans(input: &TextInput) -> Vec<Span<'static>> {
    let chars: Vec<char> = input.text().chars().collect();
    let cursor = input.cursor().min(chars.len());
    let before: String = chars[..cursor].iter().collect();
    let bold = Style::default().fg(theme().text).add_modifier(Modifier::BOLD);
    let cursor_style = Style::default().fg(theme().hl_fg).bg(theme().hl_bg);
    if cursor < chars.len() {
        let at = chars[cursor].to_string();
        let after: String = chars[cursor + 1..].iter().collect();
        vec![
            Span::styled(before, bold),
            Span::styled(at, cursor_style),
            Span::styled(after, bold),
        ]
    } else {
        vec![Span::styled(before, bold), Span::styled(" ", cursor_style)]
    }
}

fn render_name_input(app: &App, frame: &mut Frame, area: Rect) {
    let target = app.core.paths.library_dir.join(app.name_input.text().trim());
    let mut field = vec![Span::styled("  Filename: ", dim())];
    field.extend(input_spans(&app.name_input));
    let lines = vec![
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Saves to: ", dim()),
            Span::raw(target.to_string_lossy().into_owned()),
        ]),
        Line::from(""),
        Line::from(Span::styled("  Command that will run:", dim())),
        Line::from(Span::styled(
            format!("  {}", app.read_command_preview()),
            Style::default().fg(theme().accent),
        )),
        Line::from(""),
        Line::from(Span::styled("  Enter to start reading · Esc to go back", dim())),
    ];
    frame.render_widget(
        para(lines).wrap(Wrap { trim: false }).block(bordered("Name the image")),
        area,
    );
}

fn render_read_options(app: &App, frame: &mut Frame, area: Rect) {
    // One selectable option row: a left marker, label, and its value.
    let row = |sel: bool, label: &str, value: Vec<Span<'static>>| -> Line<'static> {
        let marker = if sel { "▸ " } else { "  " };
        let label_style = if sel { accented() } else { base() };
        let mut spans = vec![Span::styled(format!("{marker}{label:<22}"), label_style)];
        spans.extend(value);
        Line::from(spans)
    };
    let check = |on: bool| -> Vec<Span<'static>> {
        vec![Span::styled(
            if on { "[x]" } else { "[ ]" },
            Style::default().fg(theme().accent),
        )]
    };
    let track = |v: Option<u32>| -> Vec<Span<'static>> {
        vec![Span::styled(
            match v {
                Some(n) => n.to_string(),
                None => "default".to_string(),
            },
            Style::default().add_modifier(Modifier::BOLD),
        )]
    };

    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Format: ", dim()),
            Span::styled(app.chosen_format.clone(), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled("   Drive: ", dim()),
            Span::styled(app.chosen_drive.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(""),
        row(app.read_opt_row == 0, "Hard-sectored disk", check(app.read_hard_sectors)),
        row(app.read_opt_row == 1, "Start track", track(app.read_track_start)),
        row(app.read_opt_row == 2, "End track", track(app.read_track_end)),
        row(app.read_opt_row == 3, "Double-step (48→96 TPI)", check(app.read_double_step)),
        row(app.read_opt_row == 4, "Capture raw flux (.scp)", check(app.read_raw_flux)),
        Line::from(""),
        Line::from(Span::styled(
            "  Raw flux: save the exact flux (.scp), not a decoded image — faithful",
            dim(),
        )),
        Line::from(Span::styled(
            "  (weak bits / copy protection). The sector report + health map still work.",
            dim(),
        )),
        Line::from(Span::styled(
            "  Hard-sectored: NorthStar/Micropolis disks with physical sector holes.",
            dim(),
        )),
        Line::from(Span::styled(
            "  Start/End track: 0-based cylinder range; leave at default unless a disk",
            dim(),
        )),
        Line::from(Span::styled(
            "  is odd. Double-step reads a 48 TPI disk in a 96 TPI (80-track) drive;",
            dim(),
        )),
        Line::from(Span::styled(
            "  it defaults to a 40-track disk (0–39) — set End for other sizes.",
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  ↑/↓ row · ←/→ or type to change · Space toggle · Enter continue · Esc back",
            dim(),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Read options")), area);
}

fn render_converting(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.convert_job.as_ref() else {
        return;
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Length(3), Constraint::Min(0)])
        .split(area);

    let out_name = app
        .convert_out
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    frame.render_widget(
        para(vec![Line::from(vec![
            Span::styled("  Converting ", dim()),
            Span::styled(app.convert_from.clone(), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled("  →  ", dim()),
            Span::styled(out_name.to_string(), Style::default().add_modifier(Modifier::BOLD)),
        ])]),
        rows[0],
    );

    let label = match job.total {
        Some(total) => format!(
            "{}/{} tracks — {}%",
            job.done,
            total,
            (job.ratio() * 100.0) as u16
        ),
        None => "decoding…".to_string(),
    };
    frame.render_widget(gauge(job.ratio(), label), rows[1]);

    frame.render_widget(
        para(vec![Line::from(Span::styled(
            "  Decoding the flux capture to a sector image — this can take a moment.",
            dim(),
        ))]),
        rows[2],
    );
}

fn render_custom_formats(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Your own gw disk formats. Kept in the store's diskdefs.cfg and offered",
            dim(),
        )),
        Line::from(Span::styled("  in every format picker.", dim())),
        Line::from(""),
    ];
    if app.custom_formats.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (none yet)  —  press n to create one, or run Identify disk format and press c.",
            dim(),
        )));
    } else {
        for (i, f) in app.custom_formats.iter().enumerate() {
            let selected = i == app.custom_index;
            let (marker, style) = if selected { ("▸ ", accented()) } else { ("  ", base()) };
            lines.push(Line::from(vec![
                Span::styled(format!("{marker}{:<28}", f.name), style),
                Span::styled(f.describe(), dim()),
            ]));
        }
    }
    frame.render_widget(para(lines).block(bordered("Custom disk formats")), area);
}

fn render_custom_format_form(app: &App, frame: &mut Frame, area: Rect) {
    let mark = |sel: bool, text: &str| {
        Span::styled(
            format!("{}{text:<22}", if sel { "▸ " } else { "  " }),
            if sel { accented() } else { base() },
        )
    };
    let bold = |s: String| Span::styled(s, Style::default().add_modifier(Modifier::BOLD));

    let mut name_spans = vec![mark(app.cf_row == 0, "Name")];
    if app.cf_row == 0 {
        name_spans.extend(input_spans(&app.cf_name));
    } else {
        name_spans.push(Span::raw(app.cf_name.text().to_string()));
    }
    let mut desc_spans = vec![mark(app.cf_row == 1, "Description")];
    if app.cf_row == 1 {
        desc_spans.extend(input_spans(&app.cf_desc));
    } else {
        desc_spans.push(Span::raw(app.cf_desc.text().to_string()));
    }
    let capacity =
        app.cf_heads as u64 * app.cf_cyls as u64 * app.cf_secs as u64 * app.cf_bps as u64 / 1024;
    let encoding = if app.cf_mfm {
        "MFM (double density)".to_string()
    } else {
        "FM (single density)".to_string()
    };

    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  A gw disk format of your own (IBM-style FM/MFM, soft-sectored).",
            dim(),
        )),
        Line::from(""),
        Line::from(name_spans),
        Line::from(desc_spans),
        Line::from(vec![mark(app.cf_row == 2, "Cylinders"), bold(app.cf_cyls.to_string())]),
        Line::from(vec![mark(app.cf_row == 3, "Heads (sides)"), bold(app.cf_heads.to_string())]),
        Line::from(vec![mark(app.cf_row == 4, "Encoding"), bold(encoding)]),
        Line::from(vec![
            mark(app.cf_row == 5, "Sectors per track"),
            bold(app.cf_secs.to_string()),
        ]),
        Line::from(vec![mark(app.cf_row == 6, "Bytes per sector"), bold(app.cf_bps.to_string())]),
        Line::from(vec![mark(app.cf_row == 7, "Interleave"), bold(app.cf_interleave.to_string())]),
        Line::from(vec![mark(app.cf_row == 8, "First sector id"), bold(app.cf_id.to_string())]),
        Line::from(vec![
            mark(app.cf_row == 9, "Data rate (kbit/s)"),
            bold(app.cf_rate.to_string()),
            Span::styled("   250 = DD · 500 = HD", dim()),
        ]),
        Line::from(""),
        Line::from(vec![Span::styled("  Capacity: ", dim()), bold(format!("{capacity} KB"))]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Enter save", accented()),
            Span::styled(
                "   ·   ↑/↓ move   ·   ←/→ or digits change   ·   Esc cancel",
                dim(),
            ),
        ]),
    ];
    frame.render_widget(para(lines).block(bordered("New custom disk format")), area);
}

fn render_identify_done(app: &App, frame: &mut Frame, area: Rect) {
    let Some(obs) = app.identify_obs.as_ref() else {
        return;
    };
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Drive ", dim()),
            Span::styled(app.chosen_drive.clone(), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(" — disk identified", dim()),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Geometry: ", dim()),
            Span::styled(obs.describe(), base()),
        ]),
    ];
    if let Some((found, total, pct)) = app.identify_summary {
        lines.push(Line::from(vec![
            Span::styled("  Sectors:  ", dim()),
            Span::raw(format!("{found}/{total} read ({pct}%)")),
        ]));
    }
    lines.push(Line::from(""));
    if app.identify_cands.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No gw format matches this geometry — press c to create one from it.",
            dim(),
        )));
    } else {
        lines.push(Line::from(Span::styled("  Matching gw formats:", dim())));
        for (i, c) in app.identify_cands.iter().enumerate() {
            let selected = i == app.identify_index;
            let (marker, style) = if selected { ("▸ ", accented()) } else { ("  ", base()) };
            let tag = if c.exact { "" } else { "   (track count differs)" };
            lines.push(Line::from(vec![
                Span::styled(format!("{marker}{:<22}", c.format), style),
                Span::styled(gwm_core::formats::describe_format(&c.format), dim()),
                Span::styled(tag.to_string(), dim()),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("  Enter read this disk with the highlighted format", accented()),
        Span::styled("    ·    Esc menu", dim()),
    ]));
    lines.push(Line::from(Span::styled(
        "  c  make a custom format from this geometry (if none above is right)",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Identify disk format")), area);
}

fn render_usb_detected(app: &App, frame: &mut Frame, area: Rect) {
    let Some(arrival) = app.usb_pending.as_ref() else {
        return;
    };
    let d = &arrival.drive;
    let name = if d.label.is_empty() {
        d.mount.display().to_string()
    } else {
        d.label.clone()
    };
    let plural = if arrival.image_count == 1 { "" } else { "s" };
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  USB drive detected:  ", dim()),
            Span::styled(name, Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(Span::styled(format!("      {}", d.describe()), dim())),
        Line::from(""),
        Line::from(Span::styled(
            format!("  It holds {} disk image{plural}.", arrival.image_count),
            base(),
        )),
        Line::from(Span::styled(
            "  Copy them into your library?",
            dim(),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Press 'y' to import", accented()),
            Span::styled("    ·    'n' / Esc to ignore", dim()),
        ]),
    ];
    frame.render_widget(para(lines).block(bordered("Add drive to library?")), area);
}

fn render_usb_importing(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.usb_import.as_ref() else {
        return;
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Length(3), Constraint::Min(0)])
        .split(area);
    frame.render_widget(
        para(vec![Line::from(Span::styled(
            "  Importing disk images from the drive…",
            dim(),
        ))]),
        rows[0],
    );
    let label = if job.total > 0 {
        format!(
            "{}/{} files — {}%",
            job.copied,
            job.total,
            (job.ratio() * 100.0) as u16
        )
    } else {
        "scanning…".to_string()
    };
    frame.render_widget(gauge(job.ratio(), label), rows[1]);
    frame.render_widget(
        para(vec![Line::from(Span::styled(
            "  Copying each image into your library and cataloguing it.",
            dim(),
        ))]),
        rows[2],
    );
}

fn render_reading(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.read_job.as_ref() else {
        return;
    };
    let done = app.screen == Screen::ReadDone;

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Min(0),
        ])
        .split(area);

    let info = para(vec![Line::from(vec![
        Span::styled("  Format ", dim()),
        Span::styled(job.format.clone(), Style::default().add_modifier(Modifier::BOLD)),
        Span::styled("   Drive ", dim()),
        Span::styled(job.drive.clone(), Style::default().add_modifier(Modifier::BOLD)),
    ])]);
    frame.render_widget(info, rows[0]);

    let ratio = job.progress_ratio();
    let label = match job.total_tracks {
        Some(total) => format!("{}/{} tracks — {}%", job.done_tracks, total, (ratio * 100.0) as u16),
        None => "starting…".to_string(),
    };
    frame.render_widget(gauge(ratio, label), rows[1]);

    frame.render_widget(para(vec![Line::from(format!("  {}", job.current))]), rows[2]);

    if done {
        render_outcome(app, job, frame, rows[3]);
    } else {
        let mut lines: Vec<Line> = Vec::new();
        if job.bad_tracks > 0 {
            lines.push(Line::from(Span::styled(
                format!("  weak tracks so far: {}", job.bad_tracks),
                Style::default().fg(theme().warning),
            )));
        }
        for note in job.notes.iter().rev().take(6).rev() {
            lines.push(Line::from(Span::styled(format!("  {note}"), dim())));
        }
        frame.render_widget(para(lines).block(bordered("Activity")), rows[3]);
    }
}

fn render_ti99(app: &App, frame: &mut Frame, area: Rect) {
    use crate::ti99_job::Ti99Phase;
    let Some(job) = app.ti99_job.as_ref() else {
        return;
    };
    let done = app.screen == Screen::Ti99Done;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Min(0),
        ])
        .split(area);

    let name = if job.write {
        job.source_name.clone()
    } else {
        job.dsk.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    };
    frame.render_widget(
        para(vec![Line::from(vec![
            Span::styled(format!("  TI-99 {} ", if job.write { "write" } else { "read" }), dim()),
            Span::styled(name, Style::default().add_modifier(Modifier::BOLD)),
            Span::styled("   Drive ", dim()),
            Span::styled(job.drive.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ])]),
        rows[0],
    );

    let ratio = job.progress_ratio();
    let label = match (job.phase, job.total_tracks) {
        (Ti99Phase::Converting, _) => "converting disk ↔ HFE…".to_string(),
        (Ti99Phase::Transferring, Some(total)) => {
            format!("{}/{} tracks — {}%", job.done_tracks, total, (ratio * 100.0) as u16)
        }
        (Ti99Phase::Transferring, None) => format!("{} tracks…", job.done_tracks),
    };
    frame.render_widget(gauge(ratio, label), rows[1]);
    frame.render_widget(para(vec![Line::from(format!("  {}", job.current))]), rows[2]);

    if done {
        let mut lines: Vec<Line> = Vec::new();
        match &app.ti99_outcome {
            Some(Ok(msg)) => lines.push(Line::from(Span::styled(
                format!("  {CHECK} {msg}"),
                Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
            ))),
            Some(Err(msg)) => lines.push(Line::from(Span::styled(
                format!("  ✗ {msg}"),
                Style::default().fg(theme().danger),
            ))),
            None => {}
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("  Enter to return to the menu", dim())));
        frame.render_widget(para(lines).block(bordered("Done")), rows[3]);
    } else {
        frame.render_widget(
            para(vec![Line::from(Span::styled(
                "  HFE pipeline: gw transfers the bitstream, xhm99 converts dsk ↔ HFE.",
                dim(),
            ))])
            .wrap(Wrap { trim: false })
            .block(bordered("Activity")),
            rows[3],
        );
    }
}

fn render_outcome(app: &App, job: &crate::read_job::ReadJob, frame: &mut Frame, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();
    match &app.read_outcome {
        Some(Ok(name)) => {
            lines.push(Line::from(Span::styled(
                format!("  {CHECK} Saved “{name}” to the library"),
                Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
            )));
            if let Some((found, total, pct)) = job.summary {
                lines.push(Line::from(format!("  {found}/{total} sectors recovered ({pct}%)")));
            }
            if job.bad_tracks > 0 {
                lines.push(Line::from(Span::styled(
                    format!("  {} track(s) had unrecoverable sectors", job.bad_tracks),
                    Style::default().fg(theme().warning),
                )));
            }
        }
        Some(Err(msg)) => {
            lines.push(Line::from(Span::styled(
                "  ✗ Read failed",
                Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(format!("  {msg}")));
        }
        None => {}
    }
    lines.push(Line::from(""));
    if job.has_track_health() {
        lines.push(Line::from(Span::styled(
            "  Press v to view a disk-health map (opens in your image viewer)",
            Style::default().fg(theme().accent),
        )));
    }
    lines.push(Line::from(Span::styled("  Enter to return to the menu", dim())));
    frame.render_widget(para(lines).block(bordered("Done")), area);
}

fn render_write_source(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = app.write_rows();
    let file_count = rows.iter().filter(|r| matches!(r, LibRow::File(_))).count();
    let crumb = if app.write_subpath.as_os_str().is_empty() {
        "Select image to write".to_string()
    } else {
        format!("Select image to write / {}", app.write_subpath.display())
    };
    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| match row {
            LibRow::Parent => ListItem::new(Line::from(Span::styled("..".to_string(), dim()))),
            LibRow::Folder(name) => ListItem::new(Line::from(Span::styled(
                format!("{name}/"),
                Style::default().fg(theme().accent).add_modifier(Modifier::BOLD),
            ))),
            LibRow::File(id) => {
                let item = app.library.iter().find(|it| it.id == *id);
                let name = item
                    .map(|it| {
                        Path::new(&it.path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(it.path.as_str())
                            .to_string()
                    })
                    .unwrap_or_default();
                let format = item.and_then(|it| it.format.as_deref()).unwrap_or("—");
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{name:<30}"), Style::default().add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  {format}"), dim()),
                ]))
            }
        })
        .collect();
    let title = match app.indexing_note() {
        Some(note) => format!("{crumb} ({file_count}) · {note}"),
        None => format!("{crumb} ({file_count})"),
    };
    let list = List::new(items)
        .style(base())
        .block(bordered(&title))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, area, &mut app.write_state);
}

fn render_ipf_choice(app: &App, frame: &mut Frame, area: Rect) {
    let options: [(&str, &[&str]); 2] = [
        ("Flux master (.hfe)", &[
            "Faithful bit-stream copy: keeps copy-protection, browses, and can be",
            "written back to a real floppy. 'c' still makes an ADF from it later.",
        ]),
        ("Decoded image (.adf)", &[
            "Convert straight to a browsable/editable Amiga disk image. Simplest for",
            "plain AmigaDOS disks; low-level protection detail is dropped.",
        ]),
    ];
    let mut lines = vec![
        Line::from(vec![
            Span::styled("  Importing IPF  ", dim()),
            Span::styled(app.convert_from.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(""),
        Line::from(Span::styled("  How should this IPF land in your library?", dim())),
        Line::from(""),
    ];
    for (i, (label, help)) in options.iter().enumerate() {
        let selected = i == app.ipf_index;
        let (marker, style) = if selected { ("▸ ", accented()) } else { ("  ", base()) };
        lines.push(Line::from(Span::styled(format!("{marker}{label}"), style)));
        for h in help.iter() {
            lines.push(Line::from(Span::styled(format!("      {h}"), dim())));
        }
        lines.push(Line::from(""));
    }
    frame.render_widget(para(lines).block(bordered("Import IPF — choose form")), area);
}

fn render_write_flux_mode(app: &App, frame: &mut Frame, area: Rect) {
    let container = app.write_source_is_container();
    let options: [(&str, &[&str]); 2] = if container {
        [
            ("Write an exact copy", &[
                "Every sector as recorded — odd sizes, real IDs, HP track tables —",
                "laid into a known-good disk's exact layout when the library has one.",
            ]),
            ("Re-encode to a disk format…", &[
                "Lay the sectors out per a gw format and write clean flux —",
                "only for layouts a format can express.",
            ]),
        ]
    } else {
        [
            ("Write raw flux (exact, no re-encode)", &[
                "Plays the captured flux back bit-for-bit — preserves weak bits and",
                "copy protection exactly as captured.",
            ]),
            ("Re-encode to a disk format…", &[
                "Decode the flux to sectors and write clean flux — best for a standard disk.",
            ]),
        ]
    };
    let (what, question) = if container {
        ("  Writing image  ", "  How should this disk container be written?")
    } else {
        ("  Writing flux  ", "  How should this flux capture be written?")
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(what, dim()),
            Span::styled(app.chosen_source_name.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(""),
        Line::from(Span::styled(question, dim())),
        Line::from(""),
    ];
    for (i, (label, help)) in options.iter().enumerate() {
        let selected = i == app.write_flux_index;
        let (marker, style) = if selected { ("▸ ", accented()) } else { ("  ", base()) };
        lines.push(Line::from(Span::styled(format!("{marker}{label}"), style)));
        for h in help.iter() {
            lines.push(Line::from(Span::styled(format!("      {h}"), dim())));
        }
        lines.push(Line::from(""));
    }
    frame.render_widget(para(lines).block(bordered("Write flux — choose mode")), area);
}

fn render_write_confirm(app: &App, frame: &mut Frame, area: Rect) {
    let danger = Style::default().fg(theme().danger).add_modifier(Modifier::BOLD);
    let erase = if app.write_erase { "[x]" } else { "[ ]" };
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  ⚠  This OVERWRITES the physical disk in the selected drive.",
            danger,
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Source: ", dim()),
            Span::styled(app.chosen_source_name.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("  Format: ", dim()),
            Span::raw(if app.chosen_format.is_empty() {
                "raw flux (no re-encode)".to_string()
            } else {
                app.chosen_format.clone()
            }),
        ]),
        Line::from(vec![Span::styled("  Drive:  ", dim()), Span::raw(app.chosen_drive.clone())]),
        Line::from(vec![
            Span::styled(format!("  {erase} "), Style::default().fg(theme().accent)),
            Span::raw("pre-erase each track   (press 'e' to toggle)"),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Press 'y' to WRITE", danger),
            Span::styled("    ·    Esc / 'n' to cancel", dim()),
        ]),
    ];
    frame.render_widget(para(lines).block(bordered("Confirm write — destructive")), area);
}

fn render_writing(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.write_job.as_ref() else {
        return;
    };
    let done = app.screen == Screen::WriteDone;

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Min(0),
        ])
        .split(area);

    let info = para(vec![Line::from(vec![
        Span::styled("  Writing ", dim()),
        Span::styled(job.source.clone(), Style::default().add_modifier(Modifier::BOLD)),
        Span::styled("   Format ", dim()),
        Span::styled(job.format.clone(), Style::default().add_modifier(Modifier::BOLD)),
        Span::styled("   Drive ", dim()),
        Span::styled(job.drive.clone(), Style::default().add_modifier(Modifier::BOLD)),
    ])]);
    frame.render_widget(info, rows[0]);

    let ratio = job.progress_ratio();
    let label = match job.total_tracks {
        Some(total) => format!("{}/{} tracks — {}%", job.done_tracks, total, (ratio * 100.0) as u16),
        None => "starting…".to_string(),
    };
    frame.render_widget(gauge(ratio, label), rows[1]);

    frame.render_widget(para(vec![Line::from(format!("  {}", job.current))]), rows[2]);

    if done {
        render_write_outcome(app, job, frame, rows[3]);
    } else {
        let mut lines: Vec<Line> = Vec::new();
        if job.retries > 0 {
            lines.push(Line::from(Span::styled(
                format!("  verify retries so far: {}", job.retries),
                Style::default().fg(theme().warning),
            )));
        }
        for warning in job.warnings.iter().rev().take(6).rev() {
            lines.push(Line::from(Span::styled(format!("  {warning}"), dim())));
        }
        frame.render_widget(para(lines).block(bordered("Activity")), rows[3]);
    }
}

fn render_verifying(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.verify_job.as_ref() else {
        return;
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Length(3), Constraint::Min(0)])
        .split(area);
    frame.render_widget(
        para(vec![Line::from(vec![
            Span::styled("  Wrote ", dim()),
            Span::styled(app.chosen_source_name.clone(), Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(" — now reading the disk back to check it", dim()),
        ])]),
        rows[0],
    );
    let label = match job.total {
        Some(t) => format!("{}/{} tracks — {}%", job.done, t, (job.ratio() * 100.0) as u16),
        None => "scanning the image, then the disk…".to_string(),
    };
    frame.render_widget(gauge(job.ratio(), label), rows[1]);
    frame.render_widget(
        para(vec![
            Line::from(Span::styled(
                "  gw can't verify a raw playback itself, so the disk is read straight back",
                dim(),
            )),
            Line::from(Span::styled(
                "  and every sector is counted against what the image holds.",
                dim(),
            )),
        ]),
        rows[2],
    );
}

fn render_write_outcome(app: &App, job: &crate::write_job::WriteJob, frame: &mut Frame, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();
    match &app.write_outcome {
        Some(Ok(name)) => {
            lines.push(Line::from(Span::styled(
                format!("  {CHECK} Wrote “{name}” to the disk"),
                Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
            )));
            if job.all_verified {
                lines.push(Line::from(Span::styled(
                    "  All tracks verified",
                    Style::default().fg(theme().success),
                )));
            } else if let (Some((verified, not_verified, reason)), None) = (&job.verify, &app.verify_result) {
                lines.push(Line::from(Span::styled(
                    format!("  {verified} verified, {not_verified} not verified ({reason})"),
                    Style::default().fg(theme().warning),
                )));
            }
            if let Some(note) = &app.write_note {
                lines.push(Line::from(Span::styled(
                    format!("  ! {note}"),
                    Style::default().fg(theme().warning),
                )));
            }
            // Our own read-back after an exact-copy write.
            if let Some((ok, text)) = &app.verify_result {
                let (mark, color) = if *ok { (CHECK, theme().success) } else { ("!", theme().warning) };
                lines.push(Line::from(Span::styled(
                    format!("  {mark} {text}"),
                    Style::default().fg(color),
                )));
            }
        }
        Some(Err(msg)) => {
            lines.push(Line::from(Span::styled(
                "  ✗ Write failed",
                Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(format!("  {msg}")));
        }
        None => {}
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  r retry the same write (e.g. after swapping the disk)",
        Style::default().fg(theme().accent),
    )));
    lines.push(Line::from(Span::styled("  Enter to return to the menu", dim())));
    frame.render_widget(para(lines).block(bordered("Done")), area);
}

fn render_settings(app: &App, frame: &mut Frame, area: Rect) {
    let storage = if app.core.paths.store_is_default() {
        format!("(default) {}", app.core.paths.store_dir.display())
    } else {
        app.core.paths.store_dir.display().to_string()
    };
    let drive = DRIVE_OPTIONS
        .iter()
        .find(|(id, _)| *id == app.core.settings.default_drive)
        .map(|(id, label)| format!("{id}   {label}"))
        .unwrap_or_else(|| app.core.settings.default_drive.clone());

    let tuning = if app.core.settings.tuning.is_empty() {
        "default".to_string()
    } else {
        format!("{} override(s) — Enter", app.core.settings.tuning.len())
    };
    let diag_cmd = app
        .core
        .settings
        .diag_command
        .clone()
        .unwrap_or_else(|| "(auto)".to_string());
    let diag = if app.diag_supported {
        format!("{diag_cmd}  ✓ works")
    } else {
        format!("{diag_cmd}  ✗ not working — Enter to set")
    };
    let rows = [
        ("Theme", format!("{}  —  {}", app.theme.name, app.theme.desc)),
        ("Store folder (all data)", storage),
        ("Default drive", drive),
        ("Drive tuning (gw delays)", tuning),
        ("Drive diagnostic command", diag),
    ];

    let mut lines = vec![Line::from("")];
    for (i, (label, value)) in rows.iter().enumerate() {
        let selected = i == app.settings_index;
        let marker = if selected { "▸ " } else { "  " };
        let label_style = if selected { accented() } else { base() };
        if app.settings_editing && (i == 1 || i == SETTINGS_DIAG_ROW) && selected {
            let mut spans = vec![Span::styled(format!("{marker}{label}: "), label_style)];
            let input = if i == 1 { &app.storage_input } else { &app.diag_input };
            spans.extend(input_spans(input));
            lines.push(Line::from(spans));
        } else {
            lines.push(Line::from(vec![
                Span::styled(format!("{marker}{label}: "), label_style),
                Span::styled(value.clone(), Style::default().add_modifier(Modifier::BOLD)),
            ]));
        }
        lines.push(Line::from(""));
    }

    lines.push(Line::from(vec![
        Span::styled("  Preview: ", dim()),
        Span::styled(" accent ", Style::default().fg(theme().hl_fg).bg(theme().accent)),
        Span::raw(" "),
        Span::styled(" ok ", Style::default().fg(Color::Black).bg(theme().success)),
        Span::raw(" "),
        Span::styled(" warn ", Style::default().fg(Color::Black).bg(theme().warning)),
        Span::raw(" "),
        Span::styled(" danger ", Style::default().fg(Color::White).bg(theme().danger)),
    ]));
    lines.push(Line::from(""));
    if app.settings_index == SETTINGS_DIAG_ROW {
        for text in [
            "  The live drive diagnostic needs the Greaseweazle diagnostic fork. Leave",
            "  this blank to use the one Tools installs (gw-diag); otherwise type the",
            "  full path to that build's gw, e.g. C:\\gw-diag\\gw.exe. Enter saves and tests it.",
        ] {
            lines.push(Line::from(Span::styled(text, dim())));
        }
        lines.push(Line::from(""));
    }
    lines.push(Line::from(Span::styled(
        "  ↑/↓ row · ←/→ change · Enter edit/cycle · Esc back",
        dim(),
    )));

    frame.render_widget(para(lines).block(bordered("Settings")), area);
}

fn render_drive_tuning(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = vec![Line::from("")];
    for (i, param) in TUNE_PARAMS.iter().enumerate() {
        let selected = i == app.tune_index;
        let marker = if selected { "▸ " } else { "  " };
        let value = app.tune_values.get(i).copied().unwrap_or(0);
        let overridden = app.core.settings.tuning.contains_key(param.name);
        let label_style = if selected { accented() } else { base() };
        let val_style = if overridden {
            Style::default().fg(theme().accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{marker}{:<16}", param.label), label_style),
            Span::styled(format!("{value} {}", param.unit), val_style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Slow drive (e.g. Shugart SA400)? Raise Step delay and Settle time until",
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        "  it reads inner tracks. Applied live and re-applied before every read.",
        dim(),
    )));
    // Show saved profiles, if any, so the user knows what `l` will offer.
    let profiles = &app.core.settings.tuning_profiles;
    if !profiles.is_empty() {
        let names: Vec<&str> = profiles.keys().map(String::as_str).collect();
        lines.push(Line::from(Span::styled(
            format!("  Saved profiles: {}", names.join(", ")),
            dim(),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  ↑/↓ select · ←/→ adjust · s save profile · l load · r reset · Esc back",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Drive tuning — gw delays")), area);
}

fn render_tuning_save(app: &App, frame: &mut Frame, area: Rect) {
    let mut field = vec![Span::styled("  Profile name: ", dim())];
    field.extend(input_spans(&app.tuning_name_input));
    let lines = vec![
        Line::from(Span::styled(
            "  Save the current drive timings so you can recall them later.",
            dim(),
        )),
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(Span::styled(
            "  Enter to save · Esc cancel  (reusing a name overwrites it)",
            dim(),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Save timing profile")), area);
}

fn render_tuning_profiles(app: &App, frame: &mut Frame, area: Rect) {
    let mut items: Vec<ListItem> = Vec::new();
    // Row 0 is always the built-in factory reset.
    let sel0 = app.tuning_profile_index == 0;
    let (m0, s0) = if sel0 { ("▸ ", hl()) } else { ("  ", base()) };
    items.push(ListItem::new(Line::from(Span::styled(
        format!("{m0}Default (factory reset)"),
        s0,
    ))));
    for (i, name) in app.core.settings.tuning_profiles.keys().enumerate() {
        let selected = app.tuning_profile_index == i + 1;
        let (marker, style) = if selected { ("▸ ", hl()) } else { ("  ", base()) };
        items.push(ListItem::new(Line::from(Span::styled(format!("{marker}{name}"), style))));
    }
    let hint = ListItem::new(Line::from(Span::styled(
        "  Enter recall · d delete · Esc back",
        dim(),
    )));
    items.push(ListItem::new(Line::from("")));
    items.push(hint);
    frame.render_widget(
        List::new(items).style(base()).block(bordered("Recall timing profile")),
        area,
    );
}

fn render_library_move(app: &mut App, frame: &mut Frame, area: Rect) {
    let heading = if app.move_purpose == crate::app::MovePurpose::BatchFolder {
        "  Save the disk set in:".to_string()
    } else if app.move_purpose == crate::app::MovePurpose::BatchWriteFolder {
        "  Write the disk set from:".to_string()
    } else {
        format!("  Move “{}” to:", app.move_item_name().unwrap_or("this image"))
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(0)])
        .split(area);

    // Where Enter would put the file: the highlighted folder, or a new folder
    // made at this level. The end of a long path is what differs, so keep it.
    let selected = app.move_state.selected().unwrap_or(0);
    let dest = match app.move_targets.get(selected) {
        Some(dir) => app.move_path_display(dir),
        None => format!("{} / + new folder…", app.move_path_display(&app.move_dir)),
    };
    let dest = keep_tail(&dest, rows[0].width.saturating_sub(4) as usize);
    frame.render_widget(
        para(vec![
            Line::from(Span::styled(heading, dim())),
            Line::from(Span::styled(format!("  {dest}"), accented())),
        ]),
        rows[0],
    );

    let mut items: Vec<ListItem> = Vec::with_capacity(app.move_targets.len() + 1);
    for (i, dir) in app.move_targets.iter().enumerate() {
        let mut spans = if i == 0 {
            // The level itself, so a file can go into a folder that has sub-folders.
            let label = if app.move_at_root() { "⌂  store root (top level)" } else { "·  this folder" };
            vec![Span::styled(label, Style::default().add_modifier(Modifier::BOLD))]
        } else {
            let folder = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut spans = vec![Span::styled(folder, Style::default().add_modifier(Modifier::BOLD))];
            if app.move_has_children.get(i).copied().unwrap_or(false) {
                spans.push(Span::styled("  ›", accented()));
            }
            spans
        };
        if app.move_is_current(dir) {
            spans.push(Span::styled("  (it's here now)", dim()));
        }
        items.push(ListItem::new(Line::from(spans)));
    }
    // Offer to make the destination on the spot, at this level (not when
    // picking a folder to write images *from*).
    if app.move_purpose != crate::app::MovePurpose::BatchWriteFolder {
        items.push(ListItem::new(Line::from(Span::styled("+  new folder…", accented()))));
    }
    let list = List::new(items)
        .block(bordered(if app.move_purpose == crate::app::MovePurpose::BatchWriteFolder {
            "Batch write — pick the folder"
        } else {
            "Move to folder"
        }))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, rows[1], &mut app.move_state);
}

/// `text` cut to `width` characters from the left, with a leading `…`, so the
/// end of a long path stays visible.
fn keep_tail(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width || width < 2 {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - (width - 1)).collect();
    format!("…{tail}")
}

fn render_test_media(app: &App, frame: &mut Frame, area: Rect) {
    let intro: [&str; 2] = if app.repair_mode {
        [
            "  Writes every track and reads it back. A track that isn't perfect is rewritten with its",
            "  bits flipped and read again, over and over, until it reads good. It ERASES the disk.",
        ]
    } else {
        [
            "  Writes test data to every sector, reads it back and compares — twice (random data,",
            "  then its exact inverse, so every bit is tested both ways). It ERASES the disk.",
        ]
    };
    let mut lines = vec![
        Line::from(Span::styled(intro[0], dim())),
        Line::from(Span::styled(intro[1], dim())),
        Line::from(""),
        Line::from(Span::styled("  What kind of disk is it?", base())),
        Line::from(""),
    ];
    let media = gwm_core::disk_test::MEDIA;
    for (i, m) in media.iter().enumerate() {
        let sel = i == app.test_media_index;
        lines.push(Line::from(vec![
            Span::raw(if sel { "▸ " } else { "  " }),
            Span::styled(m.label.to_string(), if sel { hl() } else { Style::default().add_modifier(Modifier::BOLD) }),
            Span::styled(format!("   {}", m.format), dim()),
        ]));
    }
    let sel = app.test_media_index == media.len();
    lines.push(Line::from(vec![
        Span::raw(if sel { "▸ " } else { "  " }),
        Span::styled("Other format…", if sel { hl() } else { accented() }),
        Span::styled("   any system's own layout, or one of your custom formats", dim()),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  The media is what matters: a Kaypro, PC or Amiga double-density disk is the same disk.",
        dim(),
    )));
    let title = if app.repair_mode { "Repair a disk (experimental)" } else { "Test disk media" };
    frame.render_widget(para(lines).block(bordered(title)), area);
}

fn render_test_confirm(app: &App, frame: &mut Frame, area: Rect) {
    let drive = app.chosen_drive.to_uppercase();
    let geom = app.test_geom;
    let size = geom
        .map(|g| format!("{} tracks × {} side{} · {} sectors", g.cyls, g.heads, if g.heads == 1 { "" } else { "s" }, g.sectors()))
        .unwrap_or_default();
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Disk     ", dim()),
            Span::styled(app.test_media_label.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![Span::styled("  Format   ", dim()), Span::raw(format!("{} · {size}", app.chosen_format))]),
        Line::from(vec![Span::styled("  Drive    ", dim()), Span::raw(drive.clone())]),
        Line::from(""),
        Line::from(Span::styled(
            format!("  This ERASES everything on the disk in drive {drive}."),
            Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    if app.repair_mode {
        lines.extend([
            Line::from(Span::styled("  Cycle 1 writes every track and reads it back. Any track that isn't perfect is", dim())),
            Line::from(Span::styled("  rewritten with its bits flipped and read again, cycle after cycle, until it reads", dim())),
            Line::from(Span::styled("  good or the cycle limit runs out. A track that reads good again must then pass", dim())),
            Line::from(Span::styled(format!("  {} more cycles in a row before it counts as repaired.", gwm_core::disk_test::CONFIRM_PASSES), dim())),
            Line::from(""),
            Line::from(vec![
                Span::styled("  Cycle limit  ", dim()),
                Span::styled(format!("◂ {} ▸", app.condition_rounds), Style::default().add_modifier(Modifier::BOLD)),
            ]),
            erase_line(app.condition_erase, "  "),
            Line::from(""),
            Line::from(Span::styled(
                "  Experimental. It can't replace missing oxide; clean the drive head afterwards.",
                Style::default().fg(theme().warning),
            )),
        ]);
    } else {
        lines.extend([
            Line::from(Span::styled("  Pass 1 writes random data; pass 2 writes its exact inverse.", dim())),
            Line::from(Span::styled("  Each pass is read back and every sector compared.", dim())),
        ]);
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("  Press y to start, Esc to go back.", accented())));
    let title = if app.repair_mode { "Repair a disk — confirm" } else { "Test disk media — confirm" };
    frame.render_widget(para(lines).block(bordered(title)), area);
}

fn render_testing(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.test_job.as_ref() else { return };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Length(3), Constraint::Min(0)])
        .split(area);
    frame.render_widget(
        para(vec![
            Line::from(""),
            Line::from(Span::styled(format!("  {}", job.phase.describe()), accented())),
            Line::from(Span::styled(format!("  {} · drive {}", job.format, job.drive.to_uppercase()), dim())),
        ])
        .block(bordered("Test disk media")),
        rows[0],
    );
    let label = format!("{}/{} tracks", job.tracks_done, job.tracks_total);
    frame.render_widget(gauge(job.ratio(), label), rows[1]);
    let mut lines = Vec::new();
    for p in &job.passes {
        lines.push(test_pass_line(p));
    }
    frame.render_widget(para(lines), rows[2]);
}

/// One line summarising a finished pass.
fn test_pass_line(p: &gwm_core::disk_test::PassResult) -> Line<'static> {
    let what = if p.pass == 1 { "random data" } else { "inverse pattern" };
    let (mark, style, text) = if let Some(e) = &p.write_error {
        ("✗", Style::default().fg(theme().danger), format!("write stopped: {e}"))
    } else if !p.bad.is_empty() {
        let n = p.bad.len();
        ("✗", Style::default().fg(theme().danger), format!("{n} sector{} didn't come back as written", if n == 1 { "" } else { "s" }))
    } else if let Some(e) = &p.read_error {
        ("!", Style::default().fg(theme().warning), format!("read stopped: {e}"))
    } else if !p.retried.is_empty() {
        let n = p.retried.len();
        ("~", Style::default().fg(theme().warning), format!("all data correct; {n} track{} needed re-reads", if n == 1 { "" } else { "s" }))
    } else {
        ("✓", Style::default().fg(theme().success), "every sector correct, first time".to_string())
    };
    Line::from(vec![
        Span::styled(format!("  {mark} Pass {} ({what})  ", p.pass), style),
        Span::styled(text, style),
    ])
}

fn render_test_done(app: &App, frame: &mut Frame, area: Rect) {
    use gwm_core::disk_test::{TrackMark, Verdict};
    let Some(job) = app.test_job.as_ref() else { return };
    let verdict = job.verdict();
    let style = match verdict {
        Verdict::Good => Style::default().fg(theme().success),
        Verdict::Marginal | Verdict::Incomplete => Style::default().fg(theme().warning),
        Verdict::Bad => Style::default().fg(theme().danger),
    }
    .add_modifier(Modifier::BOLD);
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(format!("  {}", verdict.headline()), style)),
        Line::from(Span::styled(
            format!("  {} · {} · drive {}", app.test_media_label, job.format, job.drive.to_uppercase()),
            dim(),
        )),
        Line::from(""),
    ];
    if job.cancelled {
        lines.push(Line::from(Span::styled("  Stopped before the end.", Style::default().fg(theme().warning))));
    }
    if let Some(e) = &job.error {
        lines.push(Line::from(Span::styled(format!("  {e}"), Style::default().fg(theme().warning))));
    }
    lines.extend(note_lines(&job.notes));
    for p in &job.passes {
        lines.push(test_pass_line(p));
    }

    // Track map: one row per side, one cell per cylinder, worst pass wins.
    if !job.passes.is_empty() {
        let grid = gwm_core::disk_test::track_grid(&job.geom, &job.passes);
        let width = area.width.saturating_sub(14).max(20) as usize;
        lines.push(Line::from(""));
        for chunk_start in (0..job.geom.cyls as usize).step_by(width) {
            let end = (chunk_start + width).min(job.geom.cyls as usize);
            lines.push(Line::from(Span::styled(
                format!("  cylinders {}–{}", chunk_start, end - 1),
                dim(),
            )));
            for (head, row) in grid.iter().enumerate() {
                let mut spans = vec![Span::styled(format!("  side {head}     "), dim())];
                for mark in &row[chunk_start..end] {
                    let (ch, st) = match mark {
                        TrackMark::Good => ("█", Style::default().fg(theme().success)),
                        TrackMark::Retried => ("▒", Style::default().fg(theme().warning)),
                        TrackMark::Bad => ("✗", Style::default().fg(theme().danger)),
                        TrackMark::Untested => ("·", dim()),
                    };
                    spans.push(Span::styled(ch, st));
                }
                lines.push(Line::from(spans));
            }
        }
        lines.push(Line::from(Span::styled(
            "  █ good   ▒ read only after retries   ✗ data didn't come back   · not tested",
            dim(),
        )));
    }

    // Where the bad sectors are (first few), so a user can decide to keep a
    // disk for a smaller format or throw it out.
    let bad: std::collections::BTreeSet<_> = job.passes.iter().flat_map(|p| p.bad.iter().copied()).collect();
    if !bad.is_empty() {
        let shown: Vec<String> = bad.iter().take(12).map(|s| format!("{}.{}:{}", s.cyl, s.head, s.sector)).collect();
        let more = bad.len().saturating_sub(12);
        lines.push(Line::from(""));
        lines.push(Line::from(vec![
            Span::styled("  Bad sectors (cyl.side:sector)  ", dim()),
            Span::raw(shown.join("  ")),
            Span::styled(if more > 0 { format!("  … and {more} more") } else { String::new() }, dim()),
        ]));
    }
    frame.render_widget(para(lines).block(bordered("Test disk media — result")), area);
}

fn erase_line(on: bool, pad: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  Erase before each write{pad}"), dim()),
        Span::styled(if on { "[x]" } else { "[ ]" }, Style::default().fg(theme().accent)),
        Span::styled("  AC-erases the tracks first (e to toggle)", dim()),
    ])
}

/// Hang/recovery notes, kept short: the latest two, plus how many came
/// before, so a disk that hangs every cycle can't push the table off screen.
fn note_lines(notes: &[String]) -> Vec<Line<'static>> {
    let warn = Style::default().fg(theme().warning);
    let mut out = Vec::new();
    if notes.len() > 2 {
        out.push(Line::from(Span::styled(format!("  ! {} earlier hangs recovered", notes.len() - 2), warn)));
    }
    for n in notes.iter().skip(notes.len().saturating_sub(2)) {
        out.push(Line::from(Span::styled(format!("  ! {n}"), warn)));
    }
    out
}

/// Tracks as `cyl.side` labels, the first `max` of them.
fn track_list(tracks: &std::collections::BTreeSet<(u32, u32)>, max: usize) -> String {
    let mut s: Vec<String> = tracks.iter().take(max).map(|(c, h)| format!("{c}.{h}")).collect();
    if tracks.len() > max {
        s.push(format!("… +{}", tracks.len() - max));
    }
    s.join("  ")
}

fn render_condition_confirm(app: &App, frame: &mut Frame, area: Rect) {
    let tracks = app.test_problem_tracks();
    let drive = app.chosen_drive.to_uppercase();
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled("  Experimental: try to bring the flagged tracks back.", accented().add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(vec![
            Span::styled(format!("  {} track{} (cyl.side)  ", tracks.len(), if tracks.len() == 1 { "" } else { "s" }), dim()),
            Span::raw(track_list(&tracks, 16)),
        ]),
        Line::from(vec![
            Span::styled("  Cycle limit            ", dim()),
            Span::styled(format!("◂ {} ▸", app.condition_rounds), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        erase_line(app.condition_erase, "  "),
        Line::from(""),
        Line::from(Span::styled("  Each track is written and read back; if it isn't perfect it's rewritten with its bits", dim())),
        Line::from(Span::styled("  flipped and read again, cycle after cycle, until it reads good or the limit runs out.", dim())),
        Line::from(Span::styled(format!("  Once it reads good it must pass {} more cycles in a row to count as repaired.", gwm_core::disk_test::CONFIRM_PASSES), dim())),
        Line::from(""),
        Line::from(Span::styled("  This can clear old off-track signal and loose debris. It can't replace missing", dim())),
        Line::from(Span::styled("  oxide. A shedding disk sheds onto the head — clean the drive afterwards.", Style::default().fg(theme().warning))),
        Line::from(""),
        Line::from(Span::styled(format!("  It rewrites those tracks on the disk in drive {drive}."), Style::default().fg(theme().danger).add_modifier(Modifier::BOLD))),
        Line::from(Span::styled("  Press y to start, Esc to go back.", accented())),
    ];
    frame.render_widget(para(lines).block(bordered("Repair flagged tracks (experimental)")), area);
}

/// The round-by-round table shared by the progress and result screens.
fn condition_rounds_lines(job: &crate::condition_job::ConditionJob) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        "  Cycle  Tracks  Bad sectors  Re-reads  Read good  Repaired  Relapsed",
        dim(),
    ))];
    for r in &job.history {
        let style = if r.error.is_some() {
            Style::default().fg(theme().danger)
        } else if r.confirmed > 0 {
            Style::default().fg(theme().success)
        } else {
            base()
        };
        let text = match &r.error {
            Some(e) => format!("  {:>5}  {e}", r.round),
            None => format!(
                "  {:>5}  {:>6}  {:>11}  {:>8}  {:>9}  {:>8}  {:>8}",
                r.round, r.tracks, r.bad_sectors, r.retried, r.healed, r.confirmed, r.relapsed
            ),
        };
        lines.push(Line::from(Span::styled(text, style)));
    }
    lines
}

fn render_conditioning(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.condition_job.as_ref() else { return };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Length(3), Constraint::Min(0)])
        .split(area);
    frame.render_widget(
        para(vec![
            Line::from(""),
            Line::from(Span::styled(format!("  {}", job.describe_step()), accented())),
            Line::from(Span::styled(format!("  {} · drive {}", job.format, job.drive.to_uppercase()), dim())),
        ])
        .block(bordered("Repair a disk (experimental)")),
        rows[0],
    );
    let left = job.left.len().saturating_sub(job.outcomes.values().filter(|o| **o == gwm_core::disk_test::TrackOutcome::Failed).count());
    let label = format!("cycle {} (limit {}) · {} track{} still in progress", job.history.len(), job.max_rounds, left, if left == 1 { "" } else { "s" });
    frame.render_widget(gauge(job.ratio(), label), rows[1]);
    let mut table = note_lines(&job.notes);
    table.extend(condition_rounds_lines(job));
    frame.render_widget(para(table), rows[2]);
}

fn render_condition_done(app: &App, frame: &mut Frame, area: Rect) {
    use gwm_core::disk_test::ConditionEnd;
    let Some(job) = app.condition_job.as_ref() else { return };
    let end = job.end.unwrap_or(ConditionEnd::Stopped);
    let style = match end {
        ConditionEnd::AllClean => Style::default().fg(theme().success),
        ConditionEnd::CycleLimit => Style::default().fg(theme().danger),
        ConditionEnd::Stopped => Style::default().fg(theme().warning),
    }
    .add_modifier(Modifier::BOLD);
    let repaired = job.repaired();
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let summary = if job.full_disk {
        let good_first = job.good_first_time();
        let need = job.start.len().saturating_sub(good_first);
        if need == 0 {
            format!("All {} tracks were good on the first write — nothing needed repair.", job.start.len())
        } else {
            format!(
                "{good_first} track{} were good on the first write. {need} needed repair: {} repaired, {} still failing.",
                plural(good_first),
                repaired.len(),
                job.left.len()
            )
        }
    } else {
        format!(
            "{} of {} flagged track{} repaired.",
            repaired.len(),
            job.start.len(),
            plural(job.start.len())
        )
    };
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(format!("  {}", end.headline(job.left.len(), job.max_rounds)), style)),
        Line::from(Span::styled(format!("  {summary}"), base())),
        Line::from(Span::styled(
            if job.erase { "  Each write was preceded by an AC erase." } else { "  Run without erasing before writes." },
            dim(),
        )),
    ];
    lines.extend(note_lines(&job.notes));
    lines.push(Line::from(""));
    if !repaired.is_empty() {
        let shown: Vec<String> = repaired.iter().take(14).map(|((c, h), n)| format!("{c}.{h} ({n})")).collect();
        let more = repaired.len().saturating_sub(14);
        lines.push(Line::from(vec![
            Span::styled("  Repaired (cyl.side, on cycle)  ", dim()),
            Span::styled(shown.join("  "), Style::default().fg(theme().success)),
            Span::styled(if more > 0 { format!("  … +{more}") } else { String::new() }, dim()),
        ]));
    }
    if !job.left.is_empty() {
        lines.push(Line::from(vec![
            Span::styled("  Still failing (cyl.side)  ", dim()),
            Span::styled(track_list(&job.left, 16), Style::default().fg(theme().danger)),
        ]));
    }
    if !job.relapsed.is_empty() {
        let n = job.relapsed.len();
        lines.push(Line::from(vec![
            Span::styled(
                format!("  Read good, then failed again while confirming ({n} track{})  ", plural(n)),
                dim(),
            ),
            Span::styled(track_list(&job.relapsed, 12), Style::default().fg(theme().warning)),
        ]));
    }

    // Track map: good on the first write, repaired, still failing.
    let g = job.geom;
    let width = area.width.saturating_sub(14).max(20) as usize;
    lines.push(Line::from(""));
    for chunk_start in (0..g.cyls as usize).step_by(width) {
        let end_c = (chunk_start + width).min(g.cyls as usize);
        lines.push(Line::from(Span::styled(format!("  cylinders {}–{}", chunk_start, end_c - 1), dim())));
        for head in 0..g.heads {
            let mut spans = vec![Span::styled(format!("  side {head}     "), dim())];
            for cyl in chunk_start as u32..end_c as u32 {
                let t = (cyl, head);
                let (ch, st) = if job.left.contains(&t) {
                    ("✗", Style::default().fg(theme().danger))
                } else if repaired.contains_key(&t) {
                    ("▓", Style::default().fg(theme().warning))
                } else if job.outcomes.get(&t) == Some(&gwm_core::disk_test::TrackOutcome::GoodFirstTime) {
                    ("█", Style::default().fg(theme().success))
                } else {
                    ("·", dim())
                };
                spans.push(Span::styled(ch, st));
            }
            lines.push(Line::from(spans));
        }
    }
    lines.push(Line::from(Span::styled(
        "  █ good first time   ▓ repaired (good, then confirmed 3× in a row)   ✗ still failing   · not worked on",
        dim(),
    )));
    lines.push(Line::from(""));
    lines.extend(condition_rounds_lines(job).into_iter().take(8));
    if job.history.len() > 7 {
        lines.push(Line::from(Span::styled(format!("  … {} cycles in all", job.history.len()), dim())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Enter runs the full two-pass test to confirm the whole disk. Clean the drive head too.",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Repair a disk — result")), area);
}

/// How a batch-write image will be written, in a few words.
fn write_plan_label(plan: &crate::app::WritePlan, fallback: Option<&str>) -> String {
    use crate::app::WritePlan;
    match plan {
        WritePlan::Flux => "flux · exact copy, read back".to_string(),
        WritePlan::Container => "Teledisk/IMD · exact copy".to_string(),
        WritePlan::Format(f) => f.clone(),
        WritePlan::NeedsFormat => match fallback {
            Some(f) => format!("{f} (chosen for the set)"),
            None => "format not known — asked once".to_string(),
        },
    }
}

fn file_name_of(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn render_bwrite_select(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(0)])
        .split(area);
    let chosen = app.bwrite_files.iter().filter(|f| f.chosen).count();
    frame.render_widget(
        para(vec![
            Line::from(vec![
                Span::styled("  From ", dim()),
                Span::styled(app.move_path_display(&app.bwrite_dir), accented()),
            ]),
            Line::from(Span::styled(
                format!("  {chosen} of {} ticked — written in this order, one disk each.", app.bwrite_files.len()),
                dim(),
            )),
        ]),
        rows[0],
    );
    let mut order = 0;
    let items: Vec<ListItem> = app
        .bwrite_files
        .iter()
        .map(|f| {
            let (tick, num) = if f.chosen {
                order += 1;
                ("[x]", format!("{order:>2}."))
            } else {
                ("[ ]", "   ".to_string())
            };
            let style = if f.chosen { Style::default().add_modifier(Modifier::BOLD) } else { dim() };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{tick} {num} "), Style::default().fg(theme().accent)),
                Span::styled(file_name_of(&f.path), style),
                Span::styled(format!("   {}", write_plan_label(&f.plan, None)), dim()),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(bordered("Batch write — choose the disks"))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, rows[1], &mut app.bwrite_state);
}

fn render_bwrite_prompt(app: &App, frame: &mut Frame, area: Rect) {
    let Some(b) = app.bwrite.as_ref() else { return };
    let drive = app.chosen_drive.to_uppercase();
    let mut lines = vec![
        Line::from(vec![
            Span::styled("  From   ", dim()),
            Span::styled(app.move_path_display(&b.dir), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("  Drive  ", dim()),
            Span::raw(drive.clone()),
            Span::styled(if app.write_erase { "   · erase each track first" } else { "" }, dim()),
        ]),
        Line::from(""),
    ];
    for (i, f) in b.files.iter().enumerate() {
        let n = i + 1;
        let name = file_name_of(&f.path);
        let line = match b.results.get(i).cloned().flatten() {
            Some(r) if r.ok => Line::from(vec![
                Span::styled(format!("  ✓ Disk {n:<3}"), Style::default().fg(theme().success)),
                Span::styled(format!("{name}  "), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(r.detail, dim()),
            ]),
            Some(r) if r.detail == "skipped" => Line::from(vec![
                Span::styled(format!("  – Disk {n:<3}"), dim()),
                Span::styled(format!("{name}  skipped"), dim()),
            ]),
            Some(r) => Line::from(vec![
                Span::styled(format!("  ✗ Disk {n:<3}"), Style::default().fg(theme().danger)),
                Span::styled(format!("{name}  "), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(r.detail, Style::default().fg(theme().danger)),
            ]),
            None if i == b.next && !b.finished() => Line::from(vec![
                Span::styled(format!("  ▸ Disk {n:<3}"), accented()),
                Span::styled(format!("{name}  "), accented()),
                Span::styled(write_plan_label(&f.plan, b.fallback_format.as_deref()), dim()),
            ]),
            None => Line::from(vec![Span::styled(format!("  · Disk {n:<3}"), dim()), Span::styled(name, dim())]),
        };
        lines.push(line);
    }
    lines.push(Line::from(""));
    if b.finished() {
        let ok = b.results.iter().flatten().filter(|r| r.ok).count();
        lines.push(Line::from(Span::styled(
            format!("  {ok} of {} disks written.", b.files.len()),
            Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
        )));
    } else {
        let cur = file_name_of(&b.files[b.next].path);
        if b.results.get(b.next).cloned().flatten().is_some_and(|r| !r.ok) {
            lines.push(Line::from(Span::styled(
                format!("  Disk {} didn't write. Try another disk and press y, or s to skip it.", b.next + 1),
                Style::default().fg(theme().warning),
            )));
        }
        lines.push(Line::from(Span::styled(
            format!("  Put disk {} of {} ({cur}) in drive {drive}.", b.next + 1, b.files.len()),
            accented().add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "  This ERASES the disk. Press y to write it.",
            Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
        )));
    }
    frame.render_widget(para(lines).block(bordered("Batch write")), area);
}

fn render_batch_setup(app: &App, frame: &mut Frame, area: Rect) {
    let row = |i: usize, label: &str, value: Vec<Span<'static>>| -> Line<'static> {
        let sel = app.batch_row == i;
        let marker = if sel { "▸ " } else { "  " };
        let style = if sel { accented() } else { base() };
        let mut spans = vec![Span::styled(format!("{marker}{label:<9}"), style)];
        spans.extend(value);
        Line::from(spans)
    };
    let bold = |t: String| Span::styled(t, Style::default().add_modifier(Modifier::BOLD));

    let name = app.batch_name();
    let name_value = if app.batch_row == 0 {
        input_spans(&app.batch_name_input)
    } else if name.is_empty() {
        vec![Span::styled("(type a name)", dim())]
    } else {
        vec![bold(name.clone())]
    };
    let count = app.batch_count;
    let start_style = if app.batch_row == 3 { hl() } else { accented() };

    let mut lines = vec![
        Line::from(Span::styled(
            "  Read a program that came on several disks, one disk after another.",
            dim(),
        )),
        Line::from(""),
        row(0, "Name:", name_value),
        row(1, "Disks:", vec![bold(format!("◂ {count} ▸"))]),
        row(2, "Folder:", vec![bold(app.move_path_display(&app.batch_dir))]),
        Line::from(""),
        Line::from(vec![
            Span::raw(if app.batch_row == 3 { "▸ " } else { "  " }),
            Span::styled(" Start → pick the format and drive ", start_style),
        ]),
        Line::from(""),
    ];
    let shown = if name.is_empty() { "<name>".to_string() } else { name };
    let naming = if count > 1 {
        format!("  Saved as {shown}-disk1 … {shown}-disk{count}, in that folder.")
    } else {
        format!("  Saved as {shown}-disk1, in that folder.")
    };
    lines.push(Line::from(Span::styled(naming, dim())));
    lines.push(Line::from(Span::styled(
        "  The format, drive and read options are chosen once, for the whole set.",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Batch read")), area);
}

fn render_batch_prompt(app: &App, frame: &mut Frame, area: Rect) {
    let Some(batch) = app.batch.as_ref() else {
        frame.render_widget(para(vec![Line::from("")]).block(bordered("Batch read")), area);
        return;
    };
    let drive = DRIVE_OPTIONS
        .iter()
        .find(|(id, _)| *id == app.chosen_drive)
        .map(|(id, _)| id.to_uppercase())
        .unwrap_or_else(|| app.chosen_drive.to_uppercase());
    let mut lines = vec![
        Line::from(vec![
            Span::styled("  Folder  ", dim()),
            Span::styled(app.move_path_display(&batch.dir), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("  Format  ", dim()),
            Span::raw(format!("{} · drive {drive}", app.chosen_format)),
        ]),
        Line::from(""),
    ];
    for disk in 1..=batch.count {
        let line = match batch.result(disk) {
            Some(r) if r.ok => Line::from(vec![
                Span::styled(format!("  ✓ Disk {disk:<3}"), Style::default().fg(theme().success)),
                Span::styled(
                    format!("{}  ", r.file.clone().unwrap_or_default()),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(r.detail.clone(), dim()),
            ]),
            Some(r) if r.detail == "skipped" => Line::from(vec![
                Span::styled(format!("  – Disk {disk:<3}"), dim()),
                Span::styled("skipped", dim()),
            ]),
            Some(r) => Line::from(vec![
                Span::styled(format!("  ✗ Disk {disk:<3}"), Style::default().fg(theme().danger)),
                Span::styled(r.detail.clone(), Style::default().fg(theme().danger)),
            ]),
            None if disk == batch.next && !batch.finished() => Line::from(vec![
                Span::styled(format!("  ▸ Disk {disk:<3}"), accented()),
                Span::styled("next", accented()),
            ]),
            None => Line::from(Span::styled(format!("  · Disk {disk}"), dim())),
        };
        lines.push(line);
    }
    lines.push(Line::from(""));

    let read = batch.results.iter().filter(|r| r.ok).count();
    let prompt = if batch.finished() {
        let total = batch.count as usize;
        let text = if read == total {
            format!("  All {total} disks read.")
        } else {
            format!("  {read} of {total} disks read.")
        };
        vec![
            Line::from(Span::styled(text, Style::default().fg(theme().success).add_modifier(Modifier::BOLD))),
            Line::from(Span::styled("  Enter opens the folder in the Library.", dim())),
        ]
    } else if batch.result(batch.next).is_some_and(|r| !r.ok) {
        vec![
            Line::from(Span::styled(
                format!("  Disk {} didn't read. Reseat it (or clean the drive) and press Enter to try again,", batch.next),
                Style::default().fg(theme().warning),
            )),
            Line::from(Span::styled("  or press s to skip it.", Style::default().fg(theme().warning))),
        ]
    } else {
        vec![Line::from(Span::styled(
            format!("  Put disk {} of {} in drive {drive} and press Enter.", batch.next, batch.count),
            accented().add_modifier(Modifier::BOLD),
        ))]
    };
    lines.extend(prompt);
    frame.render_widget(para(lines).block(bordered(&format!("Batch read — {}", batch.name))), area);
}

fn render_driver_picker(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = vec![Line::from("")];
    for (i, kind) in app.driver_items.iter().enumerate() {
        let selected = i == app.driver_index;
        let available = app.driver_available.get(i).copied().unwrap_or(true);
        let marker = if selected { "▸ " } else { "  " };
        let style = if !available {
            dim()
        } else if selected {
            hl()
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        };
        let mut spans = vec![Span::styled(format!("{marker}{}", kind.label()), style)];
        if !available {
            spans.push(Span::styled("  — not installed (Enter to get it)", dim()));
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  ↑/↓ move · Enter choose · Esc back",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Choose a filesystem")), area);
}

fn render_option_picker(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(area);

    if let Some((key, _, input)) = app.option_editing.as_ref() {
        let id = key.split_once(':').map(|(_, i)| i).unwrap_or(key);
        let mut spans = vec![Span::styled(format!("{id}  "), dim())];
        spans.extend(input_spans(input));
        frame.render_widget(
            para(vec![Line::from(spans)])
                .block(bordered("Edit label (Enter save · empty resets to default · Esc cancel)")),
            rows[0],
        );
    } else {
        frame.render_widget(
            para(vec![Line::from(vec![
                Span::raw(app.format_filter.clone()),
                Span::styled("▏", Style::default().fg(theme().accent)),
            ])])
            .block(bordered("Type to search · Enter pick · Ctrl+E edit label · Esc back")),
            rows[0],
        );
    }

    let matches = app.filtered_options();
    let count = matches.len();
    let items: Vec<ListItem> = matches
        .iter()
        .map(|opt| {
            let star = if app.is_recent_fs_format(&opt.id) { "★ " } else { "  " };
            let custom = app.fs_option_is_custom(&opt.id);
            let mut spans = vec![
                Span::styled(star, Style::default().fg(theme().accent)),
                Span::styled(format!("{:<16}", opt.id), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(app.fs_option_label(opt), dim()),
            ];
            if custom {
                spans.push(Span::styled("  ✎", Style::default().fg(theme().accent)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    drop(matches);

    let list = List::new(items)
        .style(base())
        .block(bordered(&format!("Options ({count} shown)")))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, rows[1], &mut app.format_state);
}

fn panel(title: &str, focused: bool) -> Block<'static> {
    let border = if focused { theme().accent } else { theme().border };
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border).bg(theme().bg))
        .style(base())
        .title(format!(" {title} "))
        .title_style(accented())
}

fn render_browse(app: &mut App, frame: &mut Frame, area: Rect) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(area);

    // Capacity line.
    let usage_line = match app.browse_usage {
        Some(u) => {
            let pct = if u.total() > 0 { u.used * 100 / u.total() } else { 0 };
            Line::from(vec![
                Span::styled("  Capacity: ", dim()),
                Span::styled(
                    format!("{} used", human_size(u.used as i64)),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" of {}  ", human_size(u.total() as i64)), dim()),
                Span::styled(
                    format!("({} free, {pct}% used)", human_size(u.free as i64)),
                    Style::default().fg(if pct >= 90 { theme().danger } else { theme().accent }),
                ),
            ])
        }
        None => Line::from(Span::styled("  Capacity: unknown", dim())),
    };
    frame.render_widget(para(vec![usage_line]), outer[0]);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(outer[1]);

    render_browse_files(app, frame, cols[0]);
    render_browse_clipboard(app, frame, cols[1]);
}

fn render_browse_files(app: &mut App, frame: &mut Frame, area: Rect) {
    let focused = app.browse_focus == Focus::Files;
    // For a decoded flux master, name the *master* (the real artifact), not the
    // scratch working image.
    let named = app.browse_master.as_deref().unwrap_or(&app.browse_image);
    let image = Path::new(named)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image")
        .to_string();
    // Show the CP/M diskdef when the driver needs one; otherwise the driver name
    // (self-describing filesystems don't have a user-chosen format).
    let mut descriptor = if app.browse_driver.needs_format() {
        app.browse_format.clone()
    } else {
        app.browse_driver.short_label().to_string()
    };
    if app.browse_master.is_some() {
        descriptor.push_str(" · decoded flux");
    }
    let title = format!("{image} · {descriptor} · {} file(s)", app.browse_entries.len());

    if app.browse_entries.is_empty() {
        let hint = if app.browse_driver.needs_format() {
            "  If this looks wrong, the\n  CP/M format may be incorrect."
        } else {
            "  The disk may be empty, or in a\n  format this driver can't read."
        };
        let mut lines = vec![Line::from(""), Line::from("  No files found."), Line::from("")];
        lines.extend(hint.lines().map(Line::from));
        frame.render_widget(para(lines).block(panel(&title, focused)), area);
        return;
    }

    let items: Vec<ListItem> = app
        .browse_entries
        .iter()
        .map(|entry| {
            // Mark files that have a stashed pristine original (R restores them).
            let edited = app.browse_originals.contains(&entry.name);
            let mut spans = vec![
                Span::styled(
                    format!("{}:{:<14}", entry.user, entry.name),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(human_size(entry.size as i64), dim()),
            ];
            if edited {
                spans.push(Span::styled("  ● edited", Style::default().fg(theme().warning)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let list = List::new(items)
        .style(base())
        .block(panel(&title, focused))
        .highlight_style(if focused { hl() } else { Style::default().add_modifier(Modifier::BOLD) })
        .highlight_symbol(if focused { "▸ " } else { "  " });
    frame.render_stateful_widget(list, area, &mut app.browse_state);
}

fn render_browse_clipboard(app: &mut App, frame: &mut Frame, area: Rect) {
    let focused = app.browse_focus == Focus::Clip;
    let block = panel(&format!("Clipboard ({})", app.clipboard.len()), focused);

    if app.clipboard.is_empty() {
        let empty = para(vec![
            Line::from(""),
            Line::from(Span::styled("  Empty.", dim())),
            Line::from(""),
            Line::from(Span::styled("  Press 'c' on a file to", dim())),
            Line::from(Span::styled("  copy it here, then open", dim())),
            Line::from(Span::styled("  another image and Tab", dim())),
            Line::from(Span::styled("  here to paste it in.", dim())),
        ])
        .block(block);
        frame.render_widget(empty, area);
        return;
    }

    let items: Vec<ListItem> = app
        .clipboard
        .iter()
        .map(|item| ListItem::new(Line::from(Span::styled(item.name.clone(), Style::default().fg(theme().text)))))
        .collect();

    let list = List::new(items)
        .style(base())
        .block(block)
        .highlight_style(if focused { hl() } else { Style::default().add_modifier(Modifier::BOLD) })
        .highlight_symbol(if focused { "▸ " } else { "  " });
    frame.render_stateful_widget(list, area, &mut app.clip_state);
}

fn render_browse_input(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = vec![Line::from("")];
    if let Some(entry) = app
        .browse_state
        .selected()
        .and_then(|i| app.browse_entries.get(i))
    {
        lines.push(Line::from(vec![
            Span::styled("  File: ", dim()),
            Span::styled(entry.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]));
        lines.push(Line::from(""));
    }
    let mut field = vec![Span::styled("  Save to:  ", dim())];
    field.extend(input_spans(&app.path_input));
    lines.push(Line::from(field));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Destination path (a directory keeps the file's original name)",
        dim(),
    )));
    lines.push(Line::from(Span::styled("  Enter to confirm · Esc to cancel", dim())));

    frame.render_widget(para(lines).block(bordered("Extract file from image")), area);
}

fn render_new_image(app: &App, frame: &mut Frame, area: Rect) {
    let target = app.core.paths.library_dir.join(app.create_input.text().trim());
    let mut field = vec![Span::styled("  Filename: ", dim())];
    field.extend(input_spans(&app.create_input));
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Type:     ", dim()),
            Span::styled(app.create_driver.label().to_string(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("  Format:   ", dim()),
            Span::styled(app.create_option.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Creates:  ", dim()),
            Span::raw(target.to_string_lossy().into_owned()),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  Enter to create a blank image · Esc to change format",
            dim(),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("New blank image")), area);
}

fn render_file_browse(app: &mut App, frame: &mut Frame, area: Rect) {
    let pick_dir = app.file_browse_is_dir_mode();
    let Some(fb) = app.file_browser.as_mut() else {
        return;
    };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(area);

    let filter = para(vec![Line::from(vec![
        Span::styled("Find: ", dim()),
        Span::raw(fb.filter.clone()),
        Span::styled("▏", Style::default().fg(theme().accent)),
    ])])
    .block(bordered(&if pick_dir {
        "Pick a storage folder  (→ open · Enter use this folder · ← up · Esc cancel)".to_string()
    } else if fb.picked.is_empty() {
        "Pick files to insert  (Space tick · →/Enter open · ← up · Esc cancel)".to_string()
    } else {
        format!(
            "{} file{} ticked  (Space tick · Enter insert them · → open · ← up · Esc cancel)",
            fb.picked.len(),
            if fb.picked.len() == 1 { "" } else { "s" }
        )
    }));
    frame.render_widget(filter, rows[0]);

    let dir_title = fb.dir.display().to_string();
    let items: Vec<ListItem> = {
        let matches = fb.filtered();
        matches
            .iter()
            .map(|entry| {
                if entry.is_dir {
                    ListItem::new(Line::from(Span::styled(
                        format!("{}/", entry.name),
                        Style::default().fg(theme().accent).add_modifier(Modifier::BOLD),
                    )))
                } else if pick_dir {
                    ListItem::new(Line::from(Span::styled(
                        entry.name.clone(),
                        Style::default().fg(theme().text),
                    )))
                } else {
                    // Insert mode: a tick box on every file.
                    let picked = fb.is_picked(&entry.name);
                    ListItem::new(Line::from(vec![
                        Span::styled(if picked { "[x] " } else { "[ ] " }, Style::default().fg(theme().accent)),
                        Span::styled(
                            entry.name.clone(),
                            if picked {
                                Style::default().fg(theme().text).add_modifier(Modifier::BOLD)
                            } else {
                                Style::default().fg(theme().text)
                            },
                        ),
                    ]))
                }
            })
            .collect()
    };

    let list = List::new(items)
        .style(base())
        .block(bordered(&dir_title))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, rows[1], &mut fb.state);
}

fn render_browse_confirm_delete(app: &App, frame: &mut Frame, area: Rect) {
    let name = app
        .browse_state
        .selected()
        .and_then(|i| app.browse_entries.get(i))
        .map(|e| e.name.clone())
        .unwrap_or_default();
    let danger = Style::default().fg(theme().danger).add_modifier(Modifier::BOLD);
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  Delete "),
            Span::styled(format!("“{name}”"), Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(" from the image?"),
        ]),
        Line::from(""),
        Line::from(Span::styled("  This modifies the image file in place.", dim())),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Press 'y' to delete", danger),
            Span::styled("    ·    Esc / 'n' to cancel", dim()),
        ]),
    ];
    frame.render_widget(para(lines).block(bordered("Delete file from image")), area);
}

fn render_tools(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = vec![Line::from("")];
    for (i, tool) in gwm_core::tools::TOOLS.iter().enumerate() {
        let installed = app.tool_status.get(i).copied().unwrap_or(false);
        let selected = i == app.tools_index;
        let marker = if selected { "▸ " } else { "  " };
        let (badge, badge_style) = if installed {
            (format!("[{CHECK}]"), Style::default().fg(theme().success))
        } else {
            ("[ ]".to_string(), Style::default().fg(theme().danger))
        };
        let label_style = if selected {
            accented()
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        };
        let mut spans = vec![
            Span::styled(marker.to_string(), Style::default().fg(theme().accent)),
            Span::styled(format!("{badge} "), badge_style),
            Span::styled(format!("{:<20}", tool.label), label_style),
            Span::styled(format!("{:<38}", tool.purpose), dim()),
        ];
        // Installed version + "update available" badge, filled in asynchronously.
        match app.tool_versions.get(i) {
            Some(VersionState::Ready(Some(v))) => {
                spans.push(Span::styled(format!("v{v}"), dim()));
                if let Some(target) = tool.version {
                    if gwm_core::tools::is_outdated(v, target) {
                        spans.push(Span::styled(
                            format!("  ⬆ update → v{target}"),
                            Style::default().fg(theme().warning),
                        ));
                    }
                }
            }
            Some(VersionState::Pending) if installed => {
                spans.push(Span::styled("…", dim()));
            }
            _ => {}
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Enter installs the selected tool with your system's package manager",
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        "  (apt/dnf/zypper/AUR, or pipx) in the terminal — it may ask for your password.",
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        "  Tools with no package for your distro are built from source for you.",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Tools")), area);
}

fn render_tool_confirm(app: &App, frame: &mut Frame, area: Rect) {
    let Some((idx, cmd)) = &app.tool_confirm else {
        return;
    };
    let tool = gwm_core::tools::TOOLS[*idx];

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  Install {} ?", tool.label),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(format!("  {} — used for {}.", tool.label, tool.purpose), dim())),
        Line::from(""),
        // The plain-English heads-up.
        Line::from(Span::styled(
            "  ⚠ This installs software on your computer and changes what's installed.",
            Style::default().fg(theme().warning).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "  It runs in your terminal and may ask for your password.",
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled("  It will run:", dim())),
    ];

    // Show the command; cap long build scripts so the screen isn't a wall of shell.
    let cmd_lines: Vec<&str> = cmd.lines().filter(|l| !l.trim().is_empty()).collect();
    let shown = cmd_lines.len().min(8);
    for l in &cmd_lines[..shown] {
        lines.push(Line::from(Span::styled(
            format!("    {}", l.trim()),
            Style::default().fg(theme().accent),
        )));
    }
    if cmd_lines.len() > shown {
        lines.push(Line::from(Span::styled(
            format!("    … (+{} more lines — full script runs in the terminal)", cmd_lines.len() - shown),
            dim(),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  Press Enter (or Y) to install · Esc (or N) to cancel — nothing runs until you agree.",
        Style::default().add_modifier(Modifier::BOLD),
    )));
    frame.render_widget(para(lines).block(bordered("Confirm install")), area);
}

fn render_gotek_format(app: &App, frame: &mut Frame, area: Rect) {
    let mut lines = vec![
        Line::from(Span::styled(
            format!("  Send  {}  to a Gotek USB drive.", app.gotek_name),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled("  Choose a format:", dim())),
        Line::from(""),
    ];
    for (i, fmt) in crate::app::GOTEK_FORMATS.iter().enumerate() {
        let selected = i == app.gotek_format_index;
        let (marker, style) = if selected {
            ("▸ ", accented())
        } else {
            ("  ", base())
        };
        lines.push(Line::from(Span::styled(
            format!("{marker}{}", fmt.label()),
            style,
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "  HFE works on any Gotek firmware. HFE v3 is required for hard-sectored",
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        "  disks (NorthStar/Micropolis) — most faithful straight from a flux capture.",
        dim(),
    )));
    frame.render_widget(para(lines).block(bordered("Send to Gotek")), area);
}

fn render_gotek_drive(app: &App, frame: &mut Frame, area: Rect) {
    let out_name = crate::app::gotek_out_name(&app.gotek_name, app.gotek_format);
    let mut lines = vec![
        Line::from(Span::styled(
            format!("  Will write:  {out_name}   ({})", app.gotek_format.label()),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    if app.gotek_drives.is_empty() {
        lines.push(Line::from(Span::styled(
            "  No removable FAT drives found.",
            Style::default().fg(theme().warning),
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  Insert your Gotek USB stick (must be FAT-formatted) and press r to rescan.",
            dim(),
        )));
    } else {
        lines.push(Line::from(Span::styled("  Choose a drive:", dim())));
        lines.push(Line::from(""));
        for (i, d) in app.gotek_drives.iter().enumerate() {
            let selected = i == app.gotek_drive_index;
            let (marker, style) = if selected {
                ("▸ ", accented())
            } else {
                ("  ", base())
            };
            lines.push(Line::from(Span::styled(format!("{marker}{}", d.describe()), style)));
        }
    }
    frame.render_widget(para(lines).block(bordered("Send to Gotek — pick drive")), area);
}

fn render_gotek_name(app: &App, frame: &mut Frame, area: Rect) {
    let drive = app
        .gotek_drives
        .get(app.gotek_drive_index)
        .map(|d| d.describe())
        .unwrap_or_default();
    let mut field = vec![Span::styled("  Filename: ", dim())];
    field.extend(input_spans(&app.gotek_name_input));
    let lines = vec![
        Line::from(Span::styled(format!("  Sending to  {drive}"), dim())),
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(Span::styled(
            "  ←/→ move · Backspace/Del edit · Enter to send · Esc back",
            dim(),
        )),
        Line::from(Span::styled(
            "  (the correct extension is added automatically for HFE)",
            dim(),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Send to Gotek — name the file")), area);
}

fn render_gotek_sending(app: &App, frame: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  Converting and copying {} to the drive…", app.gotek_name),
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled("  This can take a moment for a full disk.", dim())),
    ];
    frame.render_widget(para(lines).block(bordered("Send to Gotek")), area);
}

fn render_gotek_done(app: &App, frame: &mut Frame, area: Rect) {
    let lines = match &app.gotek_outcome {
        Some(Ok(dest)) => vec![
            Line::from(""),
            Line::from(Span::styled(
                "  ✓ Sent to the Gotek drive.",
                Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(format!("  {dest}"), dim())),
            Line::from(""),
            Line::from(Span::styled("  Eject the drive safely before removing it.", dim())),
        ],
        Some(Err(err)) => vec![
            Line::from(""),
            Line::from(Span::styled(
                "  ✗ Could not send to the drive.",
                Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(format!("  {err}"), dim())),
        ],
        None => vec![Line::from("")],
    };
    frame.render_widget(para(lines).block(bordered("Send to Gotek")), area);
}

fn render_installing(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.install_job.as_ref() else {
        return;
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(area);

    let status = if !job.finished {
        Span::styled(format!("  {}…", job.label), accented())
    } else if job.success {
        Span::styled(
            format!("  {CHECK} {} — done", job.label),
            Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            format!("  ✗ {} failed (see output)", job.label),
            Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
        )
    };
    frame.render_widget(para(vec![Line::from(status)]), rows[0]);

    // Show the tail of the output that fits.
    let height = rows[1].height.saturating_sub(2) as usize;
    let start = job.lines.len().saturating_sub(height.max(1));
    let mut lines: Vec<Line> = job.lines[start..]
        .iter()
        .map(|l| Line::from(Span::styled(l.clone(), dim())))
        .collect();
    if job.finished {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("  Enter to return to Tools", dim())));
    }
    frame.render_widget(para(lines).block(bordered("Output")), rows[1]);
}

fn gauge(ratio: f64, label: String) -> Gauge<'static> {
    Gauge::default()
        .block(bordered("Progress"))
        .style(base())
        .gauge_style(Style::default().fg(theme().accent).bg(theme().bg))
        .ratio(ratio)
        .label(label)
}

// --- archive.org import screens ------------------------------------------

fn render_archive_search(app: &App, frame: &mut Frame, area: Rect) {
    let mut field = vec![Span::styled("  Search: ", dim())];
    field.extend(input_spans(&app.archive_query));
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Search the Internet Archive for disk images to import.",
            dim(),
        )),
        Line::from(""),
        Line::from(field),
        Line::from(""),
        Line::from(Span::styled(
            "  Tip: try a title, or a qualifier like  subject:Amiga  ·  mediatype:software",
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled("  Enter to search · Esc to go back", dim())),
    ];
    frame.render_widget(para(lines).block(bordered("Import from archive.org")), area);
}

fn render_archive_fetching(app: &App, frame: &mut Frame, area: Rect) {
    let label = app
        .net_job_label()
        .unwrap_or_else(|| "Contacting archive.org…".to_string());
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(format!("  {label}"), accented())),
        Line::from(""),
        Line::from(Span::styled("  Esc to cancel and go back", dim())),
    ];
    frame.render_widget(para(lines).block(bordered("archive.org")), area);
}

fn render_archive_results(app: &mut App, frame: &mut Frame, area: Rect) {
    let items: Vec<ListItem> = app
        .archive_hits
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let title = if h.title.is_empty() { &h.identifier } else { &h.title };
            let title: String = title.chars().take(56).collect();
            let badge = match app.archive_counts.get(i) {
                Some(CountState::Ready(0)) => {
                    Span::styled("  no images".to_string(), Style::default().fg(theme().warning))
                }
                Some(CountState::Ready(n)) => Span::styled(
                    format!("  {n} image{}", if *n == 1 { "" } else { "s" }),
                    Style::default().fg(theme().success).add_modifier(Modifier::BOLD),
                ),
                Some(CountState::Failed) => Span::styled("  ?".to_string(), dim()),
                Some(CountState::Pending) | None => Span::styled("  …".to_string(), dim()),
            };
            ListItem::new(Line::from(vec![
                Span::styled(title, Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(format!("   [{}]  {} ↓", h.mediatype, h.downloads), dim()),
                badge,
            ]))
        })
        .collect();
    let title = format!("Results — {} item(s)", app.archive_hits.len());
    let list = List::new(items)
        .style(base())
        .block(bordered(&title))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, area, &mut app.archive_hits_state);
}

fn render_archive_files(app: &mut App, frame: &mut Frame, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(0)])
        .split(area);

    let header: String = app.archive_item_title.chars().take(72).collect();
    frame.render_widget(
        para(vec![Line::from(vec![
            Span::styled("  Item: ", dim()),
            Span::styled(header, Style::default().add_modifier(Modifier::BOLD)),
        ])]),
        rows[0],
    );

    let image_count = app.archive_files.iter().filter(|f| f.is_image()).count();
    let items: Vec<ListItem> = app
        .archive_files
        .iter()
        .map(|f| {
            let (tag, tag_style) = if f.is_image() {
                ("◆ disk image", Style::default().fg(theme().success))
            } else if f.is_container() {
                ("▤ archive — opened on download", Style::default().fg(theme().accent))
            } else {
                ("· other file", dim())
            };
            let gz = if f.is_gzipped() { "  (→ adf)" } else { "" };
            ListItem::new(Line::from(vec![
                Span::styled(f.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::styled(format!("   {}", human_size(f.size as i64)), dim()),
                Span::styled(gz.to_string(), dim()),
                Span::styled(format!("   {tag}"), tag_style),
            ]))
        })
        .collect();
    let title = format!(
        "Files — {} shown, {} disk image(s)",
        app.archive_files.len(),
        image_count
    );
    let list = List::new(items)
        .style(base())
        .block(bordered(&title))
        .highlight_style(hl())
        .highlight_symbol("▸ ");
    frame.render_stateful_widget(list, rows[1], &mut app.archive_files_state);
}

fn render_archive_downloading(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.download_job.as_ref() else {
        return;
    };
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Length(3), Constraint::Min(0)])
        .split(area);

    frame.render_widget(
        para(vec![Line::from(vec![
            Span::styled("  Downloading ", dim()),
            Span::styled(job.name.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ])]),
        rows[0],
    );

    let ratio = job.progress_ratio();
    let label = if job.total > 0 {
        format!(
            "{} / {} — {}%",
            human_size(job.done as i64),
            human_size(job.total as i64),
            (ratio * 100.0) as u16
        )
    } else {
        format!("{} downloaded…", human_size(job.done as i64))
    };
    frame.render_widget(gauge(ratio, label), rows[1]);

    frame.render_widget(
        para(vec![Line::from(Span::styled(
            "  Verifying checksum and cataloguing on completion…",
            dim(),
        ))]),
        rows[2],
    );
}

fn render_status(app: &App, frame: &mut Frame, area: Rect) {
    let hint = match &app.notice {
        Some(notice) => Span::styled(format!("  {notice}"), Style::default().fg(theme().warning)),
        None => Span::raw(status_hint(app)),
    };
    frame.render_widget(para(vec![Line::from(hint)]).wrap(Wrap { trim: false }), area);
}

/// The bottom-bar key hint for the current screen. Its own function so the
/// layout can measure it and size the status bar to however many lines it wraps
/// to (a terminal has no smaller font to shrink a long hint into).
fn status_hint(app: &App) -> &'static str {
    match app.screen {
            Screen::Menu => "  ↑/↓ move · ←/→ or Tab column · Enter select · underlined letter jumps there · q quit",
            Screen::Library => "  ↑/↓ · Enter open · b browse · c convert flux · g →Gotek · f format · h hex · n notes · r rename · m move · a new folder · d del",
            Screen::GotekFormat => "  ↑/↓ choose format · Enter continue · Esc cancel",
            Screen::GotekDrive => {
                if app.gotek_drives.is_empty() {
                    "  r rescan · Esc back"
                } else {
                    "  ↑/↓ pick drive · Enter continue · r rescan · Esc back"
                }
            }
            Screen::ToolConfirm => "  Enter/Y install · Esc/N cancel",
            Screen::GotekName => "  type a filename · Enter send · Esc back",
            Screen::GotekSending => "  working… please wait",
            Screen::GotekDone => "  Enter to return",
            Screen::NewFolder => "  type name · Enter create · Esc cancel",
            Screen::TextEdit => {
                if app.text_readonly {
                    "  arrows/PgUp/PgDn move · read-only listing · Esc back"
                } else {
                    "  arrows move · type to edit · Enter/Backspace/Del · Ctrl-S save · Esc leave"
                }
            }
            Screen::HexView => {
                if app.hex_edit {
                    "  arrows move · Tab hex/ascii · type to overtype · Ctrl-S save · Esc leave"
                } else if app.hex_editable() {
                    "  ↑/↓ line · PgUp/PgDn · Home/End · e edit · Esc back"
                } else {
                    "  ↑/↓ line · PgUp/PgDn · Home/End · Esc back"
                }
            }
            Screen::LibraryConfirmDelete => "  y confirm · f toggle file · Esc cancel",
            Screen::LibraryRename => "  type name · Enter rename · Esc cancel",
            Screen::LibraryMove => {
                if app.move_purpose == crate::app::MovePurpose::BatchWriteFolder {
                    "  ↑/↓ pick · → open folder (›) · ← back up · Enter use this folder's images · Esc cancel"
                } else if app.move_purpose == crate::app::MovePurpose::BatchFolder {
                    "  ↑/↓ pick · → open folder (›) · ← back up · Enter use this folder · last row makes a new folder · Esc back"
                } else {
                    "  ↑/↓ pick · → open folder (›) · ← back up · Enter move here · last row makes a new folder · Esc cancel"
                }
            }
            Screen::EditNotes => "  type notes · Enter save · Esc cancel",
            Screen::FormatPicker => {
                "  type to filter · ↑/↓ · Enter pick · Ctrl+E edit label · Esc back"
            }
            Screen::DrivePicker => "  ↑/↓ move · Enter select · Esc back",
            Screen::NameInput => "  type a name · Enter start · Esc back",
            Screen::TestMedia => "  ↑/↓ choose the disk type · Enter continue · Esc back",
            Screen::TestConfirm => {
                if app.repair_mode {
                    "  ←/→ cycle limit · e erase on/off · y erase and repair the disk · Esc back"
                } else {
                    "  y erase and test the disk · Esc back"
                }
            }
            Screen::Testing => {
                if app.test_job.as_ref().is_some_and(|j| j.cancelled) {
                    "  stopping… waiting for gw to exit"
                } else {
                    "  testing… · Esc to stop"
                }
            }
            Screen::TestDone => {
                if app.test_problem_tracks().is_empty() {
                    "  v sector map · r test again (fresh data) · Enter/Esc main menu"
                } else {
                    "  c repair the flagged tracks (experimental) · v sector map · r test again · Enter/Esc menu"
                }
            }
            Screen::ConditionConfirm => "  ←/→ cycle limit · e erase on/off · y start repairing · Esc back",
            Screen::Conditioning => {
                if app.condition_job.as_ref().is_some_and(|j| j.cancelled) {
                    "  stopping… waiting for gw to exit"
                } else {
                    "  repairing… · Esc to stop"
                }
            }
            Screen::ConditionDone => "  Enter run the full test again · Esc main menu",
            Screen::BatchWriteSelect => "  ↑/↓ move · Space tick · a all/none · Enter continue · Esc back to folders",
            Screen::BatchWritePrompt => {
                if app.bwrite.as_ref().is_some_and(|b| b.finished()) {
                    "  Enter/Esc main menu"
                } else {
                    "  y erase and write this disk · e erase-first on/off · s skip · Esc end the set"
                }
            }
            Screen::BatchSetup => match app.batch_row {
                0 => "  type the set's name · ↓/Enter next · Esc cancel",
                1 => "  ←/→ or type a number · ↓/Enter next · Esc cancel",
                2 => "  Enter choose or make a folder · ↑/↓ row · Esc cancel",
                _ => "  Enter start: pick the format and drive · ↑ back · Esc cancel",
            },
            Screen::BatchPrompt => {
                if app.batch.as_ref().is_some_and(|b| b.finished()) {
                    "  Enter open the folder in the Library · Esc main menu"
                } else if app
                    .batch
                    .as_ref()
                    .is_some_and(|b| b.result(b.next).is_some_and(|r| !r.ok))
                {
                    "  Enter try this disk again · s skip it · Esc end the set here"
                } else {
                    "  Enter read this disk · s skip it · Esc end the set here"
                }
            }
            Screen::ReadOptions => {
                "  ↑/↓ row · ←/→ or type to change · Space toggle · Enter continue · Esc back"
            }
            Screen::Reading => {
                if app.read_job.as_ref().is_some_and(|j| j.cancelled) {
                    "  stopping… waiting for gw to exit"
                } else {
                    "  reading… · Esc or c to cancel"
                }
            }
            Screen::ReadDone => {
                if app.read_job.as_ref().map(|j| j.has_track_health()).unwrap_or(false) {
                    "  v view sector map · Enter return to menu"
                } else {
                    "  Enter return to menu"
                }
            }
            Screen::CleanOptions => "  Space toggle · Enter start cleaning · Esc back",
            Screen::Scanning => {
                if app.scan_job.as_ref().map(|j| j.outcome.is_none()).unwrap_or(false) {
                    "  scanning… · Esc or c to stop (keeps what's measured)"
                } else {
                    "  Enter return to menu"
                }
            }
            Screen::DiagOptions => {
                "  ↑/↓ row · ←/→ change · Enter live · s surface scan · Esc back"
            }
            Screen::Diag => {
                "  ←/→ step · 0-9 jump ×10 · h head · r recal · m motor · s select · d density · q back"
            }
            Screen::WriteSource => "  ↑/↓ move · → open folder · ← up · Enter pick/open · Esc back",
            Screen::WriteFluxMode => "  ↑/↓ choose · Enter continue · Esc back",
            Screen::IpfChoice => "  ↑/↓ choose · Enter import · Esc cancel",
            Screen::UsbDetected => "  y import into library · n / Esc ignore",
            Screen::UsbImporting => "  importing… please wait",
            Screen::IdentifyDone => "  ↑/↓ choose format · Enter read this disk · c custom format · Esc menu",
            Screen::CustomFormats => "  n new · d delete (press twice) · Esc menu",
            Screen::CustomFormatForm => "  Enter save · ↑/↓ move · ←/→ or digits change · Esc cancel",
            Screen::WriteConfirm => "  y write · e toggle erase · Esc cancel",
            Screen::Writing => "  writing… please wait",
            Screen::Converting => "  converting… please wait",
            Screen::Verifying => "  reading the disk back to check the write… Esc skip",
            Screen::WriteDone => "  r retry write · Enter return to menu",
            Screen::Ti99Transfer => "  TI-99 transfer… please wait",
            Screen::Ti99Done => "  Enter return to menu",
            Screen::Settings => "  ↑/↓ row · ←/→ change · Enter edit/open · Esc back",
            Screen::DriveTuning => "  ↑/↓ select · ←/→ adjust · s save · l load · r reset · Esc back",
            Screen::TuningSaveName => "  type a name · Enter save · Esc cancel",
            Screen::TuningProfiles => "  ↑/↓ move · Enter recall · d delete · Esc back",
            Screen::DriverPicker => "  ↑/↓ move · Enter choose · Esc back",
            Screen::OptionPicker => {
                "  type to filter · ↑/↓ · Enter pick · Ctrl+E edit label · Esc back"
            }
            Screen::Browse => match app.browse_focus {
                Focus::Files => "  Tab · x extract · i insert · c copy · t text · h hex · R restore · d delete · Esc",
                Focus::Clip => "  Tab panes · Enter/p paste into image · d remove · Esc",
            },
            Screen::BrowseInput => "  type a path · Enter confirm · Esc cancel",
            Screen::BrowseConfirmDelete => "  y delete · Esc cancel",
            Screen::FileBrowse => {
                if app.file_browse_is_dir_mode() {
                    "  ↑/↓ · → open folder · ← up · type to find · Enter use this folder · Esc"
                } else {
                    "  ↑/↓ · Space tick · Enter insert (ticked, or this one) · → open · ← up · type to find · Esc"
                }
            }
            Screen::NewImageName => "  type a name · Enter create · Esc back",
            Screen::Tools => "  ↑/↓ move · Enter install · Esc back",
            Screen::Installing => {
                if app.install_job.as_ref().map(|j| j.finished).unwrap_or(true) {
                    "  Enter to return"
                } else {
                    "  installing… please wait"
                }
            }
            Screen::ArchiveSearch => "  type a query · Enter search · Esc back",
            Screen::ArchiveFetching => "  contacting archive.org… · Esc cancel",
            Screen::ArchiveResults => {
                "  ↑/↓ move · Enter open item · Esc new search · counts show importable images"
            }
            Screen::ArchiveFiles => {
                "  ↑/↓ move · Enter download (images import · zips unpack · loose files → clipboard) · Esc back"
            }
            Screen::ArchiveDownloading => "  downloading… please wait",
    }
}

fn render_clean_options(app: &App, frame: &mut Frame, area: Rect) {
    let on = app.core.settings.clean_48tpi;
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::styled("  Cleaning drive ", dim()),
            Span::styled(
                app.core.settings.default_drive.to_uppercase(),
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::styled("▸ 48 TPI drive (40 track)  ", accented()),
            Span::styled(
                if on { "[x]" } else { "[ ]" },
                Style::default().fg(theme().accent),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  Tick this for a 40-track drive — an early 5.25\" like a Tandon TM100-1,",
            dim(),
        )),
        Line::from(Span::styled(
            "  a 1541, or an 8-inch drive. The cleaning sweep then covers 40 cylinders",
            dim(),
        )),
        Line::from(Span::styled(
            "  instead of 80, so the head isn't driven into the stop on every pass.",
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Leave it clear for an 80-track drive (1.2MB 5.25\", any 3.5\").",
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Put a cleaning disk in the drive before you start.",
            Style::default().fg(theme().warning),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Clean drive")), area);
}

fn render_scanning(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.scan_job.as_ref() else {
        frame.render_widget(
            para(vec![Line::from("  No scan running.")]).block(bordered("Surface scan")),
            area,
        );
        return;
    };
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let done = job.outcome.is_some();
    let (good, total) = job.totals();

    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            if done {
                "  Scan complete."
            } else {
                "  Measuring where every sector sits — a seek and three revolutions per track."
            },
            if done { accented() } else { dim() },
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  Tracks   ", dim()),
            Span::styled(format!("{}/{}", job.tracks.len(), job.total), bold),
        ]),
        Line::from(vec![
            Span::styled("  Sectors  ", dim()),
            Span::styled(
                format!("{good}/{total}"),
                Style::default()
                    .fg(if total > 0 && good == total {
                        theme().success
                    } else {
                        theme().danger
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
    ];
    if let Some((lo, hi)) = job.rpm_range() {
        lines.push(Line::from(vec![
            Span::styled("  Spindle  ", dim()),
            Span::styled(format!("{lo:.2}–{hi:.2} rpm"), bold),
            Span::styled(format!("   (spread {:.3})", hi - lo), dim()),
        ]));
    }
    if !job.current.is_empty() && !done {
        lines.push(Line::from(Span::styled(format!("  {}", job.current), dim())));
    }
    lines.push(Line::from(""));

    if done {
        if let Some(path) = app.scan_map_path.as_ref() {
            lines.push(Line::from(Span::styled(
                format!(
                    "  Map written to {}",
                    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                ),
                Style::default().fg(theme().success),
            )));
            lines.push(Line::from(Span::styled(
                "  It should have opened in your image viewer.",
                dim(),
            )));
            // Never let the picture imply it is to scale.
            if let Some(gain) = app.scan_angle_gain {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    format!(
                        "  Sector positions are real, but their differences are drawn {gain:.0}× \
                         larger than life —"
                    ),
                    dim(),
                )));
                lines.push(Line::from(Span::styled(
                    "  they span a fraction of a degree and would otherwise be invisible. Ragged",
                    dim(),
                )));
                lines.push(Line::from(Span::styled(
                    "  wedge edges between rings mean the geometry really does vary track to track.",
                    dim(),
                )));
            }
        }
        if let Some(Err(err)) = job.outcome.as_ref() {
            lines.push(Line::from(Span::styled(
                format!("  {err}"),
                Style::default().fg(theme().danger),
            )));
        }
        if job.is_cancelled() {
            lines.push(Line::from(Span::styled(
                "  Stopped early — the map covers only the tracks reached.",
                Style::default().fg(theme().warning),
            )));
        }
    }
    for note in job.notices.iter().rev().take(3) {
        lines.push(Line::from(Span::styled(
            format!("  {note}"),
            Style::default().fg(theme().warning),
        )));
    }

    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(3)])
        .split(area);
    frame.render_widget(para(lines).block(bordered("Surface scan")), inner[0]);
    frame.render_widget(
        Gauge::default()
            .block(bordered("Progress"))
            .gauge_style(Style::default().fg(theme().accent))
            .ratio(job.progress_ratio()),
        inner[1],
    );
}

// ---- Live drive diagnostic ------------------------------------------------

fn render_diag_options(app: &App, frame: &mut Frame, area: Rect) {
    // 25 wide, not the 22 the read-options screen uses: the longest label here
    // is "Double-step (48→96 TPI)", which needs the extra room to keep the
    // value column aligned.
    let row = |sel: bool, label: &str, value: String| -> Line<'static> {
        let marker = if sel { "▸ " } else { "  " };
        let label_style = if sel { accented() } else { base() };
        Line::from(vec![
            Span::styled(format!("{marker}{label:<25}"), label_style),
            Span::styled(value, Style::default().add_modifier(Modifier::BOLD)),
        ])
    };
    let opts = &app.diag_opts;
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "  Spin a disk and watch the drive read it, live.",
            dim(),
        )),
        Line::from(""),
        row(app.diag_opt_row == 0, "Drive", opts.drive.to_uppercase()),
        row(app.diag_opt_row == 1, "Data rate", format!("{} kbps", opts.rate)),
        row(app.diag_opt_row == 2, "Encoding", opts.encoding.to_uppercase()),
        row(
            app.diag_opt_row == 3,
            "Sectors per track",
            match opts.secs {
                Some(n) => n.to_string(),
                None => "guess from rate + rpm".to_string(),
            },
        ),
        row(
            app.diag_opt_row == 4,
            "Double-step (48→96 TPI)",
            if opts.double_step { "[x]".into() } else { "[ ]".to_string() },
        ),
        row(
            app.diag_opt_row == 5,
            "Cylinders (scan only)",
            opts.cyls.to_string(),
        ),
        Line::from(""),
        Line::from(Span::styled(
            "  Data rate is the one value that can't be guessed: 250 for double",
            dim(),
        )),
        Line::from(Span::styled(
            "  density, 500 for high density. 500kbps is both a 1.2MB 5.25\" and a",
            dim(),
        )),
        Line::from(Span::styled(
            "  1.44MB 3.5\" disk, at different spindle speeds — so you pick it.",
            dim(),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Nothing here writes to the disk. Reads only.",
            Style::default().fg(theme().success),
        )),
    ];
    frame.render_widget(para(lines).block(bordered("Drive diagnostic")), area);
}

/// A compact bar for a value against a nominal target, e.g. RPM against 300.
fn meter(value: f64, nominal: f64, width: usize, colour: Color) -> Vec<Span<'static>> {
    // Show +-10% around nominal, so a healthy drive sits mid-bar and a sick
    // one is visibly pinned to an end rather than merely "somewhere left".
    let lo = nominal * 0.9;
    let frac = ((value - lo) / (nominal * 0.2)).clamp(0.0, 1.0);
    let filled = (frac * width as f64).round() as usize;
    vec![
        Span::styled("▐".to_string(), dim()),
        Span::styled("█".repeat(filled), Style::default().fg(colour)),
        Span::styled("░".repeat(width.saturating_sub(filled)), dim()),
        Span::styled("▌".to_string(), dim()),
    ]
}

/// The RPM trend strip: one column per recent reading, a gap for a dropout.
fn rpm_trend(history: &std::collections::VecDeque<Option<f64>>, nominal: f64) -> Vec<Span<'static>> {
    const BLOCKS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    history
        .iter()
        .map(|sample| match sample {
            None => Span::styled("·".to_string(), Style::default().fg(theme().danger)),
            Some(rpm) => {
                let frac = ((rpm - nominal * 0.9) / (nominal * 0.2)).clamp(0.0, 1.0);
                let idx = ((frac * (BLOCKS.len() - 1) as f64).round() as usize).min(BLOCKS.len() - 1);
                let in_range = (rpm - nominal).abs() <= 5.0;
                let colour = if in_range { theme().success } else { theme().warning };
                Span::styled(BLOCKS[idx].to_string(), Style::default().fg(colour))
            }
        })
        .collect()
}

fn render_diag(app: &App, frame: &mut Frame, area: Rect) {
    let Some(job) = app.diag_job.as_ref() else {
        frame.render_widget(
            para(vec![Line::from("  The diagnostic is not running.")])
                .block(bordered("Drive diagnostic")),
            area,
        );
        return;
    };

    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut lines: Vec<Line<'static>> = vec![Line::from("")];

    let Some(status) = job.status.as_ref() else {
        lines.push(Line::from(Span::styled(
            "  Starting the drive and homing the head…",
            accented(),
        )));
        for (is_error, text) in &job.notices {
            let style = if *is_error {
                Style::default().fg(theme().danger)
            } else {
                dim()
            };
            lines.push(Line::from(Span::styled(format!("  {text}"), style)));
        }
        frame.render_widget(para(lines).block(bordered("Drive diagnostic")), area);
        return;
    };

    // Position.
    lines.push(Line::from(vec![
        Span::styled("  Drive ", dim()),
        Span::styled(status.drive.clone(), bold),
        Span::styled("     Track ", dim()),
        Span::styled(format!("{:<4}", status.cyl), bold),
        Span::styled(" Head ", dim()),
        Span::styled(status.head.to_string(), bold),
        Span::styled(
            if app.diag_opts.double_step {
                "   (double-stepping)"
            } else {
                ""
            },
            dim(),
        ),
    ]));
    lines.push(Line::from(""));

    // Spindle speed, with a meter against the nearer standard speed.
    let nominal = if status.rpm.unwrap_or(300.0) >= 330.0 { 360.0 } else { 300.0 };
    let rpm_colour = match status.rpm_in_range() {
        Some(true) => theme().success,
        Some(false) => theme().danger,
        None => theme().dim,
    };
    let mut rpm_line = vec![
        Span::styled("  RPM    ", dim()),
        Span::styled(
            match (status.motor, status.rpm) {
                (false, _) => "motor off".to_string(),
                (true, None) => "no index".to_string(),
                (true, Some(rpm)) => format!("{rpm:.2}"),
            },
            Style::default().fg(rpm_colour).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(rpm) = status.rpm {
        rpm_line.push(Span::styled(format!("{:width$}", "", width = 3), dim()));
        rpm_line.extend(meter(rpm, nominal, 16, rpm_colour));
        rpm_line.push(Span::styled(format!("  nominal {nominal:.0}"), dim()));
    }
    lines.push(Line::from(rpm_line));

    // Sector health for the track under the head.
    let sect_colour = match status.track_is_clean() {
        Some(true) => theme().success,
        Some(false) => theme().danger,
        None => theme().dim,
    };
    lines.push(Line::from(vec![
        Span::styled("  Sect   ", dim()),
        Span::styled(
            format!(
                "{}/{}",
                status.sect,
                status.secs.map(|s| s.to_string()).unwrap_or("?".into())
            ),
            Style::default().fg(sect_colour).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            match status.track_is_clean() {
                Some(true) => "        every expected sector read cleanly",
                Some(false) => "        short read — alignment, speed or media",
                None => "        expected count unknown (set sectors/track)",
            },
            dim(),
        ),
    ]));

    // Off-track sectors: the head is reading somewhere it shouldn't be.
    lines.push(Line::from(vec![
        Span::styled("  Stray  ", dim()),
        if status.off_track.is_empty() {
            Span::styled("none", Style::default().fg(theme().success))
        } else {
            Span::styled(
                status
                    .off_track
                    .iter()
                    .map(|(cyl, n)| format!("{n} from track {cyl}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
            )
        },
        Span::styled(
            if status.off_track.is_empty() {
                ""
            } else {
                "   the head is mistracking"
            },
            dim(),
        ),
    ]));

    // RPM trend.
    if job.rpm_history.iter().any(Option::is_some) {
        let mut trend = vec![Span::styled("  Trend  ", dim())];
        trend.extend(rpm_trend(&job.rpm_history, nominal));
        lines.push(Line::from(trend));
    }
    lines.push(Line::from(""));

    // Interface lines. Raw level plus what it means, since the bus is
    // active-low and the raw level alone misleads.
    let onoff = |on: bool| -> Span<'static> {
        Span::styled(
            if on { "on " } else { "off" }.to_string(),
            Style::default().fg(if on { theme().success } else { theme().dim }),
        )
    };
    let tri = |level: Option<bool>, when_low: &str, when_high: &str| -> Span<'static> {
        match level {
            None => Span::styled("unknown".to_string(), dim()),
            Some(true) => Span::styled(when_high.to_string(), base()),
            Some(false) => Span::styled(when_low.to_string(), base()),
        }
    };
    lines.push(Line::from(vec![
        Span::styled("  SEL ", dim()),
        onoff(status.sel),
        Span::styled("   MOT ", dim()),
        onoff(status.motor),
        Span::styled("   WP ", dim()),
        match status.write_protected {
            Some(true) => Span::styled(
                "protected".to_string(),
                Style::default().fg(theme().warning),
            ),
            Some(false) => Span::styled("writable".to_string(), base()),
            None => Span::styled("unknown".to_string(), dim()),
        },
    ]));
    lines.push(Line::from(vec![
        Span::styled("  TK0 ", dim()),
        match status.at_track0 {
            Some(true) => Span::styled(
                "at track 0".to_string(),
                Style::default().fg(theme().success),
            ),
            Some(false) => Span::styled("off track 0".to_string(), base()),
            None => Span::styled("unknown".to_string(), dim()),
        },
        Span::styled("   DEN ", dim()),
        Span::styled(
            if status.density { "high" } else { "low " }.to_string(),
            base(),
        ),
        Span::styled("   DC34 ", dim()),
        tri(status.dc, "low", "high"),
    ]));

    // Notices from the tool, newest last.
    if !job.notices.is_empty() {
        lines.push(Line::from(""));
        for (is_error, text) in &job.notices {
            lines.push(Line::from(Span::styled(
                format!("  {text}"),
                if *is_error {
                    Style::default().fg(theme().danger)
                } else {
                    dim()
                },
            )));
        }
    }

    if let Some(reason) = job.failed.as_ref() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  {reason}"),
            Style::default().fg(theme().danger).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            "  Press any key to return to the menu.",
            dim(),
        )));
    }

    frame.render_widget(para(lines).block(bordered("Drive diagnostic — live")), area);
}

#[cfg(test)]
mod render_smoke {
    use super::*;
    use crate::app::App;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    use ratatui::Terminal;

    #[test]
    fn file_browse_dir_mode_renders() {
        let mut app = App::new(crate::app::test_core());
        // Drive the real path: Settings → storage row → Enter opens the dir picker.
        app.screen = Screen::Settings;
        app.settings_index = 1;
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::FileBrowse);
        assert!(app.file_browse_is_dir_mode());
        for name in ["dark", "borland"] {
            app.theme = crate::theme::by_name(name);
            let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
            t.draw(|f| render(&mut app, f)).unwrap();
        }
    }

    /// The diagnostic screens must render from job state alone, with no
    /// device attached and no session running: the options form, the
    /// "starting up" state before the first reading, and a full live frame.
    #[test]
    fn diag_screens_render() {
        let mut app = App::new(crate::app::test_core());
        app.screen = Screen::DiagOptions;
        for row in 0..App::DIAG_OPT_ROWS {
            app.diag_opt_row = row;
            let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
            t.draw(|f| render(&mut app, f)).unwrap();
        }

        // The live screen with no job at all must not panic either — that is
        // the state a stale Screen::Diag would leave behind.
        app.screen = Screen::Diag;
        let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
        t.draw(|f| render(&mut app, f)).unwrap();
    }

    /// A live frame built from a real status record, including the failure
    /// banner, so the layout is exercised without hardware.
    #[test]
    fn diag_live_frame_renders_from_a_status_record() {
        use gwm_core::diag::{parse_line, DiagEvent};

        // Built through the real parser rather than by hand, so the record
        // this screen is drawn from stays the record the tool actually sends.
        let status = parse_line(
            r#"{"t":"status","drive":"A","cyl":17,"head":1,"rpm":297.53,
                "motor":true,"sect":8,"secs":9,"off_track":[[16,2]],
                "sel":true,"density":false,"wp":true,"write_protected":false,
                "tk0":true,"at_track0":false,"dc":null}"#,
        )
        .expect("a status event");

        let mut app = App::new(crate::app::test_core());
        app.screen = Screen::Diag;
        let mut job = crate::diag_job::DiagJob::detached_for_test();
        job.absorb(status);
        job.absorb(DiagEvent::Notice {
            is_error: true,
            text: "Seek failed".to_string(),
        });
        job.absorb(DiagEvent::Failed("the session ended".to_string()));
        app.diag_job = Some(job);

        for name in ["dark", "borland"] {
            app.theme = crate::theme::by_name(name);
            let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
            t.draw(|f| render(&mut app, f)).unwrap();
        }
    }

    #[test]
    fn archive_screens_render() {
        use gwm_core::archive::{RemoteFile, SearchHit};
        let mut app = App::new(crate::app::test_core());

        // Menu → "Import from archive.org" → search screen. Found by name so
        // moving menu items around doesn't silently retarget this test, and
        // reached through the columns (→ to its column, ↓ to its row).
        let archive = MENU_ITEMS
            .iter()
            .position(|item| item.contains("archive.org"))
            .expect("the archive.org menu item");
        let (col, row) = menu_position(archive);
        for _ in 0..col {
            app.test_key(KeyCode::Right, KeyModifiers::NONE);
        }
        for _ in 0..row {
            app.test_key(KeyCode::Down, KeyModifiers::NONE);
        }
        app.test_key(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.screen, Screen::ArchiveSearch);
        for c in "amiga".chars() {
            app.test_key(KeyCode::Char(c), KeyModifiers::NONE);
        }

        // Populate results + files as the workers would, and render each screen.
        app.archive_hits = vec![SearchHit {
            identifier: "some-item".into(),
            title: "Some Amiga Disks".into(),
            downloads: 1234,
            mediatype: "software".into(),
        }];
        app.archive_hits_state.select(Some(0));
        app.archive_files = vec![RemoteFile {
            name: "Workbench.adz".into(),
            size: 901_120,
            sha1: None,
            identifier: "some-item".into(),
        }];
        app.archive_files_state.select(Some(0));
        app.archive_item_title = "Some Amiga Disks".into();

        for screen in [
            Screen::ArchiveSearch,
            Screen::ArchiveFetching,
            Screen::ArchiveResults,
            Screen::ArchiveFiles,
            Screen::ArchiveDownloading,
        ] {
            app.screen = screen;
            let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
            t.draw(|f| render(&mut app, f)).unwrap();
        }
    }
}
