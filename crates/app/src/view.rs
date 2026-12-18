//! Draws the whole screen from `AppState`.

use ggt_model::HeadState;
use ggt_ui::{BannerHitMap, Gap, GraphView, SourceControlHitMap, Theme};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Widget};

use crate::state::{AppState, Dialog, DialogHits, Find, Level, MIN_WIDTH_FOR_PANE};

/// Key hints shown at the right of the status bar.
const HINTS: &str =
    "j/k move  enter details  m menu  / find  c commit  tab toolbar  H head  r refresh  q quit";

/// Most lines the inline details panel takes.
/// Rows of the toolbar: its buttons sit on the middle one, with a blank row
/// above and below.
const TOOLBAR_HEIGHT: u16 = 3;
const DETAILS_HEIGHT: u16 = 12;

/// Graph lines kept visible above and below an open details panel.
const MIN_GRAPH_LINES: u16 = 3;

/// The full-area panels drawn over the graph: git output, worktrees, reflog
/// and interactive rebase. Each records the area its rows took.
fn draw_panels(frame: &mut Frame<'_>, graph_area: Rect, state: &mut AppState, theme: &Theme) {
    if let Some(view) = &mut state.output_view {
        view.page =
            crate::panels::draw_output(frame, graph_area, &state.git_output, view.offset, theme);
    }
    if let Some(view) = &mut state.worktrees {
        view.area = crate::panels::draw_worktrees(frame, graph_area, view, theme);
    }
    if let Some(view) = &mut state.reflog {
        view.area = crate::panels::draw_reflog(frame, graph_area, view, theme);
    }
    if let Some(view) = &mut state.rebase {
        view.area = crate::panels::draw_rebase(frame, graph_area, view, theme);
    }
}

/// Narrowest the Source Control pane gets when dragged.
const MIN_PANE_WIDTH: u16 = 20;
/// Columns always left for the graph beside the pane.
const MIN_GRAPH_AREA: u16 = 50;

/// Width of the Source Control pane: the dragged width, or a quarter of the
/// terminal; within bounds either way.
fn pane_width(total: u16, chosen: Option<u16>) -> u16 {
    chosen.unwrap_or((total / 4).clamp(30, 44)).clamp(
        MIN_PANE_WIDTH,
        total.saturating_sub(MIN_GRAPH_AREA).max(MIN_PANE_WIDTH),
    )
}

/// Draws the Source Control pane and, beside it, the toolbar and the graph;
/// then the status bar and whatever is open on top. Updates the viewport
/// height and stores the hit-maps that mouse events resolve against.
#[expect(clippy::too_many_lines, reason = "composes the screen and overlays")]
pub fn draw(frame: &mut Frame<'_>, state: &mut AppState, theme: &Theme) {
    let [main_area, status_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(frame.area());
    let right_area = draw_source_control(frame, main_area, state, theme);
    state.toolbar.more = !state.source_control.visible;
    let banner = state.banner();
    let banner_height = u16::from(banner.is_some());
    let [toolbar_area, banner_area, graph_area] = Layout::vertical([
        Constraint::Length(TOOLBAR_HEIGHT),
        Constraint::Length(banner_height),
        Constraint::Fill(1),
    ])
    .areas(right_area);
    state.toolbar.hits = state
        .toolbar
        .widget()
        .render(toolbar_area, frame.buffer_mut(), theme);
    state.banner_hits = banner.map_or_else(BannerHitMap::default, |b| {
        b.render(banner_area, frame.buffer_mut(), theme)
    });
    let gap = state.details_display_index().map(|after| Gap {
        after,
        height: DETAILS_HEIGHT.min(graph_area.height.saturating_sub(MIN_GRAPH_LINES)),
    });
    let gap_height = gap.map_or(0, |g| g.height);
    state.viewport_height = GraphView::rows_fitting(graph_area.height - gap_height);

    let refs = state.visible_refs();
    let view = GraphView {
        commits: &state.commits,
        rows: state.graph.rows(),
        refs: &refs,
        head: state.head.as_ref(),
        detached: state.status.head == HeadState::Detached,
        uncommitted: state.status.changed_files(),
        offset: state.offset,
        selected: state.selected,
        gap,
        widths: state.columns,
        matches: state.find.as_ref().map_or(&[], |f| f.matches.as_slice()),
        hidden: &state.hidden_columns,
    };
    state.graph_hits = view.render(graph_area, frame.buffer_mut(), theme);
    draw_empty_hint(frame, graph_area, state);
    if let (Some(area), Some(details)) = (state.graph_hits.gap(), &mut state.details) {
        details.hits = if let Some(view) = &details.view {
            Some(view.render(area, frame.buffer_mut(), theme))
        } else {
            Clear.render(area, frame.buffer_mut());
            let loading = if details.compare.is_some() {
                " Loading the comparison…"
            } else {
                " Loading commit details…"
            };
            Paragraph::new(loading.dim()).render(area, frame.buffer_mut());
            None
        };
    }
    draw_status(frame, status_area, state, theme);
    let screen = frame.area();
    if let Some(diff) = &mut state.diff {
        Clear.render(graph_area, frame.buffer_mut());
        let block = Block::bordered().title(" diff · s side by side · esc closes ");
        let inner = block.inner(graph_area);
        block.render(graph_area, frame.buffer_mut());
        diff.hits = Some(diff.view.render(inner, frame.buffer_mut(), theme));
    }
    draw_panels(frame, graph_area, state, theme);
    if let Some(menu) = &state.menu {
        state.menu_hits = Some(menu.render(screen, frame.buffer_mut(), theme));
    }
    if let Some(picker) = &mut state.picker {
        let hits = picker.view.render(screen, frame.buffer_mut(), theme);
        if let Some(cursor) = hits.cursor() {
            frame.set_cursor_position(cursor);
        }
        picker.hits = Some(hits);
    }
    if state.update_panel {
        let version = state.update_available.as_deref().unwrap_or("unknown");
        let buttons = state.update_panel_buttons();
        state.update_buttons =
            crate::panels::draw_update(frame, screen, version, state.install, &buttons, theme);
    } else {
        state.update_buttons.clear();
    }
    if let Some(info) = &state.info {
        crate::panels::draw_info(frame, screen, info, theme);
    }
    match &state.dialog {
        Some(Dialog::Input { view, .. }) => {
            let hits = view.render(screen, frame.buffer_mut(), theme);
            if let Some(cursor) = hits.cursor() {
                frame.set_cursor_position(cursor);
            }
            state.dialog_hits = Some(DialogHits::Input(hits));
        }
        Some(Dialog::Confirm { view, .. }) => {
            let hits = view.render(screen, frame.buffer_mut(), theme);
            state.dialog_hits = Some(DialogHits::Confirm(hits));
        }
        None => {}
    }
}

/// Draws the pane and a divider when the terminal is wide enough, and returns
/// the area left for the graph.
fn draw_source_control(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &mut AppState,
    theme: &Theme,
) -> Rect {
    state.source_control.visible = area.width >= MIN_WIDTH_FOR_PANE;
    if !state.source_control.visible {
        state.source_control.divider = None;
        state.source_control.focus = false;
        state.source_control.hits = SourceControlHitMap::default();
        return area;
    }
    let width = pane_width(area.width, state.source_control.width);
    if state.source_control.width.is_some() {
        state.source_control.width = Some(width);
    }
    let [pane, divider, rest] = Layout::horizontal([
        Constraint::Length(width),
        Constraint::Length(1),
        Constraint::Fill(1),
    ])
    .areas(area);
    let hits = state.source_control.view.render(
        pane,
        frame.buffer_mut(),
        theme,
        state.source_control.focus,
    );
    if let Some(cursor) = hits.cursor() {
        frame.set_cursor_position(cursor);
    }
    state.source_control.hits = hits;
    state.source_control.divider = Some(divider.x);
    for y in divider.top()..divider.bottom() {
        frame.buffer_mut()[(divider.x, y)]
            .set_char('│')
            .set_fg(theme.muted);
    }
    rest
}

/// The find bar, on the status line while find is open.
fn draw_find(frame: &mut Frame<'_>, area: Rect, find: &Find, theme: &Theme) {
    let label = " Find: ";
    let count = match (find.query.text().is_empty(), find.matches.len()) {
        (true, _) => String::new(),
        _ if find.searching.is_some() => "Searching older history…".to_owned(),
        (false, 0) => "No matches".to_owned(),
        (false, n) => format!("{} of {n}", find.current + 1),
    };
    let line = Line::from(vec![
        Span::styled(label, Style::new().add_modifier(Modifier::BOLD)),
        Span::raw(find.query.text().to_owned()),
        Span::raw("  "),
        Span::styled(count, Style::new().fg(theme.tag)),
    ]);
    frame.render_widget(line, area);
    frame.render_widget(
        Line::from("enter next  ↑ previous  esc close ".dim()).right_aligned(),
        area,
    );
    let cursor = label.len() + find.query.width_before_cursor();
    frame.set_cursor_position((area.x + u16::try_from(cursor).unwrap_or(u16::MAX), area.y));
}

/// A repository with no commits says so, once the first reads are done.
fn draw_empty_hint(frame: &mut Frame<'_>, graph_area: Rect, state: &AppState) {
    if !state.commits.is_empty() || state.head.is_some() || state.is_loading() {
        return;
    }
    // Below the column header and the uncommitted row.
    let hint = Rect::new(
        graph_area.x + 2,
        graph_area.y + 3,
        graph_area.width.saturating_sub(2),
        1,
    )
    .intersection(graph_area);
    Paragraph::new(" No commits yet: commit from Source Control, or with git.".dim())
        .render(hint, frame.buffer_mut());
}

fn draw_status(frame: &mut Frame<'_>, area: Rect, state: &mut AppState, theme: &Theme) {
    state.update_hit = None;
    if let Some(find) = &state.find {
        draw_find(frame, area, find, theme);
        return;
    }
    let branch = match &state.status.head {
        HeadState::Branch(name) => name.clone(),
        HeadState::Detached => "detached HEAD".to_owned(),
        HeadState::Unborn => "no commits yet".to_owned(),
    };
    let repo = state.repo.file_name().map_or_else(
        || state.repo.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );

    let mut spans = vec![
        Span::styled(
            format!(" {repo} "),
            Style::new().add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {branch} "), Style::new().fg(theme.lane(0))),
    ];
    if state.is_loading() {
        spans.push(Span::styled(" loading… ", Style::new().fg(theme.muted)));
    }
    if let Some(message) = &state.message {
        spans.push(Span::styled(
            format!(" {message} "),
            Style::new().fg(match state.message_level {
                Level::Success => theme.success,
                Level::Warning => theme.warning,
                Level::Error => theme.error,
                Level::Info => theme.text,
            }),
        ));
    }
    if let Some(version) = &state.update_available {
        let label = format!(" ↑ {version} update [U] ");
        let offset: usize = spans.iter().map(Span::width).sum();
        let start = u16::try_from(offset).unwrap_or(u16::MAX);
        let width = u16::try_from(label.chars().count())
            .unwrap_or(u16::MAX)
            .min(area.width.saturating_sub(start));
        if width > 0 {
            state.update_hit = Some(Rect::new(area.x + start, area.y, width, 1));
        }
        spans.push(Span::styled(
            label,
            Style::new().fg(theme.link).add_modifier(Modifier::BOLD),
        ));
    }
    let left = Line::from(spans);
    let room_for_hints = usize::from(area.width) > left.width() + HINTS.len() + 2;
    frame.render_widget(left, area);
    if room_for_hints {
        frame.render_widget(Line::from(HINTS.dim()).right_aligned(), area);
    }
}

#[cfg(test)]
mod tests {
    use ggt_testkit::FixtureRepo;
    use ggt_ui::HitTarget;
    use pretty_assertions::assert_eq;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::testing::Harness;

    fn screen(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn update_panel_shows_upgrade_guidance() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        h.state.install = crate::upgrade::Install::Homebrew;
        h.state.update_available = Some("v9.0.0".into());
        h.state.update_panel = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
        terminal
            .draw(|f| draw(f, &mut h.state, &Theme::default()))
            .unwrap();
        let buf = terminal.backend().buffer();
        let popup = (3..13)
            .map(|y| (4..76).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        insta::assert_snapshot!(popup.replace(env!("CARGO_PKG_VERSION"), "<VERSION>"));
        // Two columns of equal buttons, a blank line between the rows; a
        // click on any cell of a button presses it.
        let cells: Vec<Rect> = h.state.update_buttons.iter().map(|(r, _)| *r).collect();
        assert_eq!(cells.len(), 4);
        assert!(cells.iter().all(|c| c.width == cells[0].width), "{cells:?}");
        assert_eq!((cells[0].y, cells[1].y), (cells[2].y - 2, cells[3].y - 2));
        assert_eq!((cells[0].x, cells[1].x), (cells[2].x, cells[3].x));
        assert!(cells[1].x > cells[0].right(), "{cells:?}");
    }

    /// Too narrow for two columns of buttons: one button per row.
    #[test]
    fn update_panel_buttons_stack_when_narrow() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        h.state.install = crate::upgrade::Install::Homebrew;
        h.state.update_available = Some("v9.0.0".into());
        h.state.update_panel = true;
        let mut terminal = Terminal::new(TestBackend::new(40, 24)).unwrap();
        terminal
            .draw(|f| draw(f, &mut h.state, &Theme::default()))
            .unwrap();
        let cells: Vec<Rect> = h.state.update_buttons.iter().map(|(r, _)| *r).collect();
        assert_eq!(cells.len(), 4, "{cells:?}");
        assert!(cells.iter().all(|c| c.x == cells[0].x), "{cells:?}");
        assert!(cells.windows(2).all(|w| w[1].y == w[0].y + 2), "{cells:?}");
        let text = screen(&terminal);
        assert!(text.contains("Skip this version (d)"), "{text}");
    }

    #[test]
    fn update_panel_wraps_the_install_script_command() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        h.state.install = crate::upgrade::Install::ShellInstaller;
        h.state.update_available = Some("v9.0.0".into());
        h.state.update_panel = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 18)).unwrap();
        terminal
            .draw(|f| draw(f, &mut h.state, &Theme::default()))
            .unwrap();
        let buf = terminal.backend().buffer();
        let popup = (3..14)
            .map(|y| (4..76).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        insta::assert_snapshot!(popup.replace(env!("CARGO_PKG_VERSION"), "<VERSION>"));
    }

    #[test]
    fn whole_screen_of_the_sample_repo() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        let mut terminal = Terminal::new(TestBackend::new(110, 10)).unwrap();
        terminal
            .draw(|f| {
                draw(f, &mut h.state, &Theme::default());
            })
            .unwrap();
        let text = screen(&terminal);
        let last = text.lines().last().unwrap();
        assert!(last.contains(" main "), "{last}");
        assert!(last.contains("q quit"), "{last}");
        // The repo name is a random temp dir; snapshot everything above the status bar.
        let graph: Vec<&str> = text.lines().take(9).collect();
        insta::assert_snapshot!(graph.join("\n"));
    }

    #[test]
    fn viewport_height_follows_the_terminal() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        let mut terminal = Terminal::new(TestBackend::new(80, 8)).unwrap();
        terminal
            .draw(|f| {
                draw(f, &mut h.state, &Theme::default());
            })
            .unwrap();
        assert_eq!(
            h.state.viewport_height, 2,
            "the toolbar takes three lines, the status bar and column header one each; rows take two"
        );
    }

    #[test]
    fn hit_map_reflects_scrolling() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        let mut terminal = Terminal::new(TestBackend::new(80, 6)).unwrap();
        terminal
            .draw(|f| {
                draw(f, &mut h.state, &Theme::default());
            })
            .unwrap();
        h.key(crossterm::event::KeyCode::Char('G'));
        terminal
            .draw(|f| draw(f, &mut h.state, &Theme::default()))
            .unwrap();
        // Three toolbar lines, 2 graph lines, status bar; the last row (index
        // 7, after the fixture's stash row) is on the bottom graph line.
        assert_eq!(h.state.graph_hits.hit(40, 4), Some(&HitTarget::Commit(7)));
    }

    #[test]
    fn an_empty_repository_says_it_has_no_commits() {
        let repo = FixtureRepo::new();
        let mut h = Harness::open(&repo);
        let mut terminal = Terminal::new(TestBackend::new(110, 10)).unwrap();
        terminal
            .draw(|f| draw(f, &mut h.state, &Theme::default()))
            .unwrap();
        assert!(
            screen(&terminal).contains("No commits yet"),
            "{}",
            screen(&terminal)
        );

        // Not once there are commits.
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        terminal
            .draw(|f| draw(f, &mut h.state, &Theme::default()))
            .unwrap();
        assert!(!screen(&terminal).contains("No commits yet"));
    }

    #[test]
    fn errors_show_in_the_status_bar() {
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        h.state.message = Some("Authentication failed.".into());
        let mut terminal = Terminal::new(TestBackend::new(110, 5)).unwrap();
        terminal
            .draw(|f| {
                draw(f, &mut h.state, &Theme::default());
            })
            .unwrap();
        assert!(
            screen(&terminal)
                .lines()
                .last()
                .unwrap()
                .contains("Authentication failed.")
        );
    }

    #[test]
    fn status_messages_are_green_orange_or_red_by_outcome() {
        let theme = Theme::default();
        let repo = FixtureRepo::sample();
        let mut h = Harness::open(&repo);
        let mut terminal = Terminal::new(TestBackend::new(110, 5)).unwrap();
        for (level, text, color) in [
            (Level::Success, "✓ Checkout main", theme.success),
            (Level::Warning, "Nothing to commit.", theme.warning),
            (Level::Error, "Push failed: rejected", theme.error),
        ] {
            h.state.notify(level, text);
            terminal.draw(|f| draw(f, &mut h.state, &theme)).unwrap();
            let buf = terminal.backend().buffer();
            let row = buf.area.height - 1;
            let len = u16::try_from(text.chars().count()).unwrap();
            let x = (0..buf.area.width - len)
                .find(|&x| {
                    (0..len)
                        .map(|i| buf[(x + i, row)].symbol().to_owned())
                        .collect::<String>()
                        == text
                })
                .unwrap_or_else(|| panic!("{text} not on the status bar"));
            assert_eq!(buf[(x, row)].fg, color, "{text}");
        }
    }
}
