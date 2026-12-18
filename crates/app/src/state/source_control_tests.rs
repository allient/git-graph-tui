//! The Source Control pane beside the graph, against real fixture repositories.

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ggt_actions::MenuItem;
use ggt_testkit::FixtureRepo;
use pretty_assertions::assert_eq;

use super::*;
use crate::testing::Harness;

const W: u16 = 110;
const H: u16 = 24;

fn open(repo: &FixtureRepo) -> Harness {
    let mut h = Harness::open(repo);
    h.draw(W, H);
    h
}

fn press(h: &mut Harness, code: KeyCode) {
    h.key(code);
    h.draw(W, H);
}

fn type_text(h: &mut Harness, text: &str) {
    for ch in text.chars() {
        press(h, KeyCode::Char(ch));
    }
}

fn click(h: &mut Harness, x: u16, y: u16) {
    let commands = h.state.update(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }));
    h.settle(commands);
    h.draw(W, H);
}

fn find(h: &Harness, text: &str) -> (u16, u16) {
    h.find_on_screen(text)
        .unwrap_or_else(|| panic!("{text:?} not on screen"))
}

/// The `+`/`−` button at the end of the pane line showing `text`.
/// A button (`+`, `−`, `↶`) on the pane line showing `text`.
fn button_on(h: &Harness, text: &str, button: &str) -> (u16, u16) {
    let (_, y) = find(h, text);
    let pane = h.state.source_control.hits.clone();
    let x = (0..W)
        .take_while(|&x| pane.contains(x, y))
        .filter(|&x| h.screen[(x, y)].symbol() == button)
        .last()
        .unwrap_or_else(|| panic!("no {button:?} on the {text:?} line"));
    (x, y)
}

fn status(repo: &FixtureRepo) -> String {
    repo.git(&["status", "--porcelain", "--untracked-files=all"])
}

#[test]
fn source_control_and_the_graph_sit_side_by_side() {
    let repo = FixtureRepo::sample();
    let h = open(&repo);
    let (pane_x, pane_y) = find(&h, "SOURCE CONTROL");
    let (graph_x, graph_y) = find(&h, "Graph");
    assert_eq!((pane_x, pane_y), (1, 0));
    assert_eq!(
        graph_y, 3,
        "the toolbar is above the graph, the pane beside both"
    );
    assert!(graph_x > 30, "{graph_x}");
    // The sample repo's untracked notes.txt is listed under Changes.
    let (_, changes) = find(&h, "▾ Changes");
    let (x, notes) = find(&h, "notes.txt");
    assert!(x < graph_x && notes == changes + 1);
}

#[test]
fn stage_a_file_type_a_message_and_commit() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    let (x, y) = button_on(&h, "notes.txt", "+");
    click(&mut h, x, y);
    assert_eq!(status(&repo), "A  notes.txt");
    assert!(h.find_on_screen("▾ Staged Changes").is_some());

    assert!(
        h.state.source_control.focus,
        "a click in the pane takes the keyboard"
    );
    let (x, y) = find(&h, " Message");
    click(&mut h, x + 2, y);
    type_text(&mut h, "Add notes");
    press(&mut h, KeyCode::Enter);

    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Add notes");
    assert_eq!(status(&repo), "");
    assert_eq!(
        h.state.source_control.view.message(),
        "",
        "cleared after the commit"
    );
    assert!(h.find_on_screen("notes.txt").is_none());
    let message = h.state.message.clone().unwrap_or_default();
    assert!(message.contains("✓ Commit"), "{message}");
}

#[test]
fn keys_stage_and_unstage_files() {
    let repo = FixtureRepo::sample();
    repo.write_file("README.md", "changed\n");
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('c'));
    // Message → Commit button → Changes header → README.md.
    for _ in 0..3 {
        press(&mut h, KeyCode::Down);
    }
    press(&mut h, KeyCode::Char(' '));
    assert!(
        status(&repo).starts_with("M  README.md"),
        "{}",
        status(&repo)
    );
    // README.md moved to Staged Changes, the first file of the list.
    press(&mut h, KeyCode::Home);
    press(&mut h, KeyCode::Down);
    press(&mut h, KeyCode::Char('-'));
    assert!(
        status(&repo).starts_with(" M README.md"),
        "{}",
        status(&repo)
    );
}

#[test]
fn committing_needs_a_message_and_staged_files() {
    let repo = FixtureRepo::sample();
    let before = repo.git(&["rev-parse", "HEAD"]);
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('c'));
    press(&mut h, KeyCode::Enter);
    assert_eq!(
        h.state.message.as_deref(),
        Some("Type a commit message first.")
    );
    type_text(&mut h, "Nothing");
    press(&mut h, KeyCode::Enter);
    assert_eq!(
        h.state.message.as_deref(),
        Some("Nothing staged: stage files with + first.")
    );
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(
        h.state.source_control.view.message(),
        "Nothing",
        "kept for later"
    );
}

#[test]
fn escape_leaves_the_pane_without_quitting() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('c'));
    type_text(&mut h, "q");
    assert!(!h.state.should_quit, "q is typed into the message");
    press(&mut h, KeyCode::Esc);
    assert!(!h.state.source_control.focus);
    assert!(!h.state.should_quit);
    press(&mut h, KeyCode::Char('j'));
    assert_eq!(h.state.selected, 1, "keys go to the graph again");
}

#[test]
fn clicking_the_graph_takes_the_keyboard_back() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    let (x, y) = find(&h, " Message");
    click(&mut h, x + 2, y);
    assert!(h.state.source_control.focus);
    let (_, row) = find(&h, "Update docs");
    click(&mut h, 100, row);
    assert!(!h.state.source_control.focus);
    assert_eq!(h.selected_subject(), Some("Update docs"));
}

#[test]
fn open_source_control_from_the_uncommitted_menu_focuses_the_message() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('m'));
    let (x, y) = find(&h, "Open Source Control");
    click(&mut h, x, y);
    assert!(h.state.source_control.focus);
}

#[test]
fn a_narrow_terminal_hides_the_pane() {
    let repo = FixtureRepo::sample();
    let mut h = Harness::open(&repo);
    h.draw(80, H);
    assert!(h.find_on_screen("SOURCE CONTROL").is_none());
    h.key(KeyCode::Char('c'));
    assert!(!h.state.source_control.focus);
    assert_eq!(
        h.state.message.as_deref(),
        Some("Widen the terminal to at least 90 columns to show Source Control.")
    );
}

#[test]
fn discard_asks_first_then_throws_the_change_away() {
    let repo = FixtureRepo::sample();
    repo.write_file("README.md", "changed\n");
    let mut h = open(&repo);
    let (x, y) = button_on(&h, "README.md", "↶");
    click(&mut h, x, y);
    assert!(matches!(h.state.dialog, Some(Dialog::Confirm { .. })));
    assert!(status(&repo).contains(" M README.md"), "nothing yet");
    // Destructive: focus starts on Cancel.
    press(&mut h, KeyCode::Left);
    press(&mut h, KeyCode::Enter);
    assert_eq!(status(&repo), "?? notes.txt");
}

#[test]
fn header_buttons_refresh_and_open_the_repository_menu() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    repo.write_file("later.txt", "x\n");
    let (x, y) = find(&h, "✓ ↻ …");
    click(&mut h, x + 2, y);
    assert!(h.find_on_screen("later.txt").is_some(), "refreshed");
    click(&mut h, x + 4, y);
    assert!(h.state.menu.is_some(), "the repository menu");
    assert!(h.find_on_screen("Checkout to...").is_some());
}

#[test]
fn alt_enter_writes_a_multi_line_commit_message() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    let (x, y) = button_on(&h, "notes.txt", "+");
    click(&mut h, x, y);
    let (x, y) = find(&h, " Message");
    click(&mut h, x + 2, y);
    type_text(&mut h, "Add notes");
    let commands = h
        .state
        .update(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)));
    h.settle(commands);
    type_text(&mut h, "With a body.");
    press(&mut h, KeyCode::Enter);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%B"]),
        "Add notes\nWith a body."
    );
}

#[test]
fn after_a_menu_choice_from_the_pane_keys_go_back_to_the_graph() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    let (x, y) = find(&h, "✓ ↻ …");
    click(&mut h, x + 4, y);
    let (x, y) = find(&h, "View as Tree");
    click(&mut h, x + 1, y);
    assert!(h.state.menu.is_none());
    press(&mut h, KeyCode::Char('j'));
    assert_eq!(
        h.state.source_control.view.message(),
        "",
        "not typed into the message"
    );
    assert!(!h.state.source_control.focus);
}

/// Labels of the open popup menu, `---` for separators.
fn menu_labels(h: &Harness) -> Vec<String> {
    h.state.menu.as_ref().map_or_default(|m| {
        m.items()
            .iter()
            .map(|item| match item {
                MenuItem::Entry(e) => e.label.clone(),
                _ => "---".to_owned(),
            })
            .collect()
    })
}

fn open_commit_menu(h: &mut Harness) {
    let (x, y) = find(h, "│⌄");
    click(h, x + 1, y);
}

/// Stages notes.txt and types `message`.
fn stage_notes(h: &mut Harness, message: &str) {
    let (x, y) = button_on(h, "notes.txt", "+");
    click(h, x, y);
    let (x, y) = find(h, " Message");
    click(h, x + 2, y);
    type_text(h, message);
}

/// Clicks the menu entry `label`: the first line below the Commit button's
/// chevron that holds it (the button itself is also called "Commit").
fn choose(h: &mut Harness, label: &str) {
    let (_, button_y) = find(h, "│⌄");
    let area = h.screen.area;
    let (x, y) = (button_y + 1..area.bottom())
        .find_map(|y| {
            let line: String = (area.left()..area.right())
                .map(|x| h.screen[(x, y)].symbol())
                .collect();
            let x = u16::try_from(line[..line.find(label)?].chars().count()).ok()?;
            Some((x, y))
        })
        .unwrap_or_else(|| panic!("{label:?} not in the menu"));
    click(h, x + 1, y);
}

fn origin_main(repo: &FixtureRepo) -> String {
    repo.git(&["ls-remote", "origin", "refs/heads/main"])
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_commit_chevron_opens_the_commit_menu_and_esc_closes_it() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    open_commit_menu(&mut h);
    assert_eq!(
        menu_labels(&h),
        [
            "Commit",
            "Commit (Amend)",
            "---",
            "Commit & Push",
            "Commit & Sync"
        ]
    );
    press(&mut h, KeyCode::Esc);
    assert!(h.state.menu.is_none());
}

#[test]
fn the_keyboard_opens_the_commit_menu_from_the_chevron() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('c'));
    press(&mut h, KeyCode::Tab);
    press(&mut h, KeyCode::Tab);
    press(&mut h, KeyCode::Enter);
    assert_eq!(menu_labels(&h).first().map(String::as_str), Some("Commit"));
}

#[test]
fn commit_from_the_menu_is_the_buttons_commit() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    stage_notes(&mut h, "Add notes");
    let pushed = origin_main(&repo);
    open_commit_menu(&mut h);
    choose(&mut h, "Commit");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Add notes");
    assert_eq!(origin_main(&repo), pushed, "not pushed");
}

#[test]
fn commit_amend_with_an_empty_message_keeps_the_last_one() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let subject = repo.git(&["log", "-1", "--format=%s"]);
    stage_notes(&mut h, "");
    open_commit_menu(&mut h);
    choose(&mut h, "Commit (Amend)");
    assert_ne!(repo.git(&["rev-parse", "HEAD"]), head, "amended");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), subject);
    let files = repo.git(&["show", "--format=", "--name-only", "HEAD"]);
    assert!(files.lines().any(|f| f == "notes.txt"), "{files}");
}

#[test]
fn commit_and_push_pushes_the_new_commit() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    stage_notes(&mut h, "Add notes");
    open_commit_menu(&mut h);
    choose(&mut h, "Commit & Push");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Add notes");
    assert_eq!(origin_main(&repo), repo.git(&["rev-parse", "HEAD"]));
    assert_eq!(h.state.message.as_deref(), Some("✓ Push"));
    assert_eq!(h.state.source_control.view.message(), "");
}

#[test]
fn commit_and_sync_pulls_then_pushes_the_new_commit() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    stage_notes(&mut h, "Add notes");
    open_commit_menu(&mut h);
    choose(&mut h, "Commit & Sync");
    assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "Add notes");
    assert_eq!(origin_main(&repo), repo.git(&["rev-parse", "HEAD"]));
    assert_eq!(h.state.message.as_deref(), Some("✓ Sync"));
}

#[test]
fn commit_and_push_pushes_nothing_when_the_commit_is_refused() {
    let repo = FixtureRepo::sample();
    let mut h = open(&repo);
    let pushed = origin_main(&repo);
    // No message, then nothing staged: the commit never starts.
    open_commit_menu(&mut h);
    choose(&mut h, "Commit & Push");
    assert_eq!(
        h.state.message.as_deref(),
        Some("Type a commit message first.")
    );
    type_text(&mut h, "Nothing");
    open_commit_menu(&mut h);
    choose(&mut h, "Commit & Push");
    assert_eq!(
        h.state.message.as_deref(),
        Some("Nothing staged: stage files with + first.")
    );
    assert_eq!(origin_main(&repo), pushed);
    assert!(h.state.running.is_none());
}

#[cfg(unix)]
#[test]
fn commit_and_sync_does_not_sync_when_the_commit_fails() {
    use std::os::unix::fs::PermissionsExt;

    let repo = FixtureRepo::sample();
    // A pre-commit hook makes the commit step itself fail.
    let hook = repo.path().join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho 'hook says no' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut h = open(&repo);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let pushed = origin_main(&repo);
    stage_notes(&mut h, "Add notes");
    open_commit_menu(&mut h);
    choose(&mut h, "Commit & Sync");
    let message = h.state.message.clone().unwrap_or_default();
    assert!(message.starts_with("Commit failed"), "{message}");
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(origin_main(&repo), pushed);
    assert!(h.state.running.is_none(), "no pull or push started");
    assert_eq!(h.state.source_control.view.message(), "Add notes");
}

fn wheel(h: &mut Harness, kind: MouseEventKind, x: u16, y: u16) {
    let commands = h.state.update(Event::Mouse(MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }));
    h.settle(commands);
    h.draw(W, H);
}

/// `s` on the graph goes straight to the file list, where `s` stages the
/// selected file: no mouse, no walking down from the message box (#88).
#[test]
fn s_moves_to_the_files_and_stages_from_the_keyboard() {
    let repo = FixtureRepo::sample();
    repo.write_file("other.txt", "more\n");
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('s'));
    assert!(h.state.source_control.focus);
    press(&mut h, KeyCode::Char('j'));
    press(&mut h, KeyCode::Char('s'));
    assert_eq!(status(&repo), "A  other.txt\n?? notes.txt");
    // Now: Staged Changes, other.txt, Changes, notes.txt (the last item).
    press(&mut h, KeyCode::Char('G'));
    press(&mut h, KeyCode::Char('s'));
    assert_eq!(status(&repo), "A  notes.txt\nA  other.txt");
    assert!(h.state.source_control.focus, "the list keeps the keyboard");
}

/// With a file's diff open, a click on another file shows that one (#88).
#[test]
fn clicking_another_file_replaces_the_open_diff() {
    let repo = FixtureRepo::sample();
    repo.write_file("other.txt", "more\n");
    let mut h = open(&repo);
    let (x, y) = find(&h, "notes.txt");
    click(&mut h, x, y);
    assert!(h.find_on_screen("notes.txt (working tree)").is_some());
    let (x, y) = find(&h, "other.txt");
    click(&mut h, x, y);
    assert!(h.state.diff.is_some());
    assert!(h.find_on_screen("other.txt (working tree)").is_some());
    assert!(h.find_on_screen("notes.txt (working tree)").is_none());
}

/// The wheel over the pane scrolls its file list, and the list stays
/// where it was scrolled to (#88).
#[test]
fn the_wheel_scrolls_the_file_list() {
    let repo = FixtureRepo::sample();
    for i in 0..30 {
        repo.write_file(&format!("file{i:02}.txt"), "x\n");
    }
    let mut h = open(&repo);
    let (x, y) = find(&h, "file00.txt");
    assert!(h.find_on_screen("notes.txt").is_none(), "below the pane");
    wheel(&mut h, MouseEventKind::ScrollDown, x, y);
    wheel(&mut h, MouseEventKind::ScrollDown, x, y);
    wheel(&mut h, MouseEventKind::ScrollDown, x, y);
    wheel(&mut h, MouseEventKind::ScrollDown, x, y);
    wheel(&mut h, MouseEventKind::ScrollDown, x, y);
    wheel(&mut h, MouseEventKind::ScrollDown, x, y);
    assert!(h.find_on_screen("file00.txt").is_none(), "scrolled away");
    assert!(
        h.find_on_screen("notes.txt").is_some(),
        "the last file shows"
    );
    assert_eq!(h.state.selected, 0, "the graph didn't move");
    h.draw(W, H);
    assert!(h.find_on_screen("notes.txt").is_some(), "still scrolled");
    wheel(&mut h, MouseEventKind::ScrollUp, x, y);
    wheel(&mut h, MouseEventKind::ScrollUp, x, y);
    wheel(&mut h, MouseEventKind::ScrollUp, x, y);
    wheel(&mut h, MouseEventKind::ScrollUp, x, y);
    wheel(&mut h, MouseEventKind::ScrollUp, x, y);
    wheel(&mut h, MouseEventKind::ScrollUp, x, y);
    assert!(h.find_on_screen("file00.txt").is_some(), "back at the top");
}

/// The keyboard scrolls the list too: `PgDn` and `G` reach the last file.
#[test]
fn the_keyboard_scrolls_the_file_list() {
    let repo = FixtureRepo::sample();
    for i in 0..30 {
        repo.write_file(&format!("file{i:02}.txt"), "x\n");
    }
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('s'));
    press(&mut h, KeyCode::PageDown);
    assert!(h.find_on_screen("file00.txt").is_none(), "a page down");
    press(&mut h, KeyCode::PageUp);
    assert!(h.find_on_screen("file00.txt").is_some(), "a page up");
    press(&mut h, KeyCode::Char('G'));
    assert!(h.find_on_screen("notes.txt").is_some(), "the last file");
}

/// With nothing changed there is no file list: `s` leaves the keyboard on
/// the graph and says so, instead of typing into the commit message.
#[test]
fn s_with_no_changes_says_so_and_keeps_the_graph() {
    let repo = FixtureRepo::sample();
    std::fs::remove_file(repo.path().join("notes.txt")).unwrap();
    let mut h = open(&repo);
    press(&mut h, KeyCode::Char('s'));
    assert!(!h.state.source_control.focus);
    assert_eq!(
        h.state.message.as_deref(),
        Some("Nothing to stage: no files have changed.")
    );
    press(&mut h, KeyCode::Char('s'));
    press(&mut h, KeyCode::Char('j'));
    assert_eq!(h.state.source_control.view.message(), "", "nothing typed");
}

/// Staging moves the file to the other section; the selection goes to the
/// next file of the section it left, so `s` `s` stages two files in a row,
/// and never lands on the blank line between the sections.
#[test]
fn the_selection_follows_the_list_after_staging() {
    let repo = FixtureRepo::sample();
    repo.write_file("k1.txt", "one\n");
    let mut h = open(&repo);
    // Changes: k1.txt, notes.txt.
    press(&mut h, KeyCode::Char('s'));
    press(&mut h, KeyCode::Char('s'));
    assert_eq!(status(&repo), "A  k1.txt\n?? notes.txt");
    press(&mut h, KeyCode::Char('s'));
    assert_eq!(status(&repo), "A  k1.txt\nA  notes.txt");
    // Changes is empty now: the selection is on a staged file.
    press(&mut h, KeyCode::Char('u'));
    let left = status(&repo);
    assert!(
        left.lines().filter(|l| l.starts_with('A')).count() == 1,
        "{left}"
    );
}
