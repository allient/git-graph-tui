//! Application state and the pure `update` function: input and git results
//! go in, git requests come out. Rendering reads the state; nothing else
//! changes it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ggt_actions::{CommitTarget, GraphColumn, MenuContext, MenuItem, Operation, Target, menu_for};
use ggt_git::show::{self, FileChange};
use ggt_git::{CancelToken, ExecError, GitCommand, in_progress, log, refs, status};
use ggt_graph::Graph;
use ggt_model::{Commit, Oid, Ref, RefKind, Stash, WorkingTreeStatus, split_remote};
use ggt_ui::{
    BadgeKind, BannerHitMap, ColumnWidths, HitMap, HitTarget, Key, MenuHitMap, MenuOutcome,
    PopupMenu, badges_for,
};
use ratatui::layout::{Position, Rect};

use crate::external::External;
use crate::git::{JobHandle, JobId, JobResult};
use crate::watch::Change;

/// How the status bar colors a message: green for what worked, orange for
/// what needs attention, red for what failed, plain for everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

mod actions;
mod compare;
mod details;
mod find;
mod info;
mod list;
mod operation;
mod output;
mod rebase;
mod reflog;
mod resize;
mod source_control;
pub use find::Find;
pub use source_control::{MIN_WIDTH_FOR_PANE, SourceControlState};
mod toolbar;
mod update;
mod working_diff;
mod worktrees;

use actions::Running;
pub use actions::{Dialog, DialogHits};
pub use compare::Comparison;
use details::PreviousDetails;
pub use details::{Details, DiffPanel};
pub use info::Info;
pub use output::{GitOutput, OutputLine, OutputView};
pub use rebase::RebaseView;
pub use reflog::ReflogView;
pub use toolbar::{OpenPicker, ToolbarState};
pub use update::UpdateButton;
pub use worktrees::{WorktreeEntry, WorktreesView};

/// Commits loaded per `git log` call.
pub const DEFAULT_PAGE_SIZE: usize = 500;

/// Reflog entries the reflog view loads.
pub const REFLOG_ENTRIES: usize = ggt_git::reflog::DEFAULT_MAX_COUNT;

/// Lines scrolled per mouse-wheel step.
pub const SCROLL_LINES: usize = 3;

/// Longest gap between the two clicks of a double-click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Something that happened.
#[derive(Debug)]
pub enum Event {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Git(JobResult),
    /// Reload refs, status and history from the start.
    Refresh,
    /// Something outside the app changed the repository, starting at `since`.
    RepoChanged {
        change: Change,
        since: Instant,
    },
    /// Time to look for edited files (`git status`).
    StatusTick,
    /// The upgrade from the update panel finished successfully.
    Upgraded,
}

/// Bookkeeping for `git status` reads.
#[derive(Debug, Default)]
struct StatusPoll {
    /// When the last read was asked for: an index change seen before then is
    /// already in it.
    read_at: Option<Instant>,
    /// How long the last read took, to space out the polling on
    /// repositories where it is slow.
    cost: Duration,
    /// An index change arrived while a read was already running, which may
    /// have read the index before it changed: read again.
    again: bool,
}

/// Something for the outside world to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// A background read (refresh, history page).
    Git(Request),
    /// One git step of the running action.
    Run(GitCommand),
    /// Text to put on the system clipboard.
    Clipboard(String),
    /// A web page to open in the browser.
    OpenUrl(String),
    /// A program to run with the terminal handed over (a diff pager or
    /// `git difftool`).
    External(External),
}

/// What a tracked job is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    Read(Request),
    Action,
}

/// A git read the app needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Head,
    Refs,
    Status,
    /// Which merge, rebase, cherry-pick or revert is in progress.
    InProgress,
    /// A page of history starting `skip` commits from the newest.
    Log {
        skip: usize,
        max_count: usize,
        revisions: log::Revisions,
    },
    /// Metadata and message of a commit, for the details panel.
    Details(Oid),
    /// Files a commit changed, for the details panel.
    Files(Oid),
    /// The diff of one file in a commit.
    Diff(Oid, FileChange),
    /// A file's whole content as it was in a commit (`v` in the details).
    FileAt(Oid, String),
    /// Files that differ between the two sides of a comparison.
    CompareFiles(Comparison),
    /// The diff of one file between the two sides of a comparison.
    CompareDiff(Comparison, FileChange),
    /// A tag's target and annotation, for its info dialog.
    Tag(String),
    /// A remote's URL, to open a pull request page for `branch`.
    RemoteUrl {
        remote: String,
        branch: String,
    },
    /// The origin's URL, to open the page of issue `number` (S20).
    IssueUrl {
        number: String,
    },
    /// HEAD's newest reflog entries, for the reflog view (S20).
    Reflog,
    /// The repository's worktrees, for the worktrees view (S20).
    Worktrees,
    /// Uncommitted changes for the Source Control pane: the working tree
    /// against the index, or (`staged`) the index against HEAD, limited to
    /// `paths` (all files when empty).
    WorkingDiff {
        staged: bool,
        paths: Vec<String>,
    },
    /// An untracked file against nothing: every line added.
    UntrackedDiff(String),
    /// The stash list, for the Stash submenu's pickers.
    Stashes,
    /// A stash's changes (`stash@{n}`), for "View Stash...".
    StashDiff(String),
}

impl Request {
    /// The git command for this request in `repo`.
    pub fn command(&self, repo: &Path) -> GitCommand {
        match self {
            Self::Head => GitCommand::read(repo, ["rev-parse", "--verify", "--quiet", "HEAD"]),
            Self::Refs => GitCommand::read(repo, refs::args()),
            Self::Status => GitCommand::read(repo, status::args()),
            Self::InProgress => GitCommand::read(repo, in_progress::args()),
            Self::Log {
                skip,
                max_count,
                revisions,
            } => GitCommand::read(
                repo,
                log::args(&log::LogQuery {
                    max_count: *max_count,
                    skip: *skip,
                    revisions: revisions.clone(),
                }),
            ),
            Self::Details(id) => GitCommand::read(repo, show::details_args(id)),
            Self::Files(id) => GitCommand::read(repo, show::files_args(id)),
            Self::Diff(id, file) => GitCommand::read(repo, show::diff_args(id, file)),
            Self::FileAt(id, path) => GitCommand::read(repo, show::file_at_args(id, path)),
            Self::CompareFiles(c) => GitCommand::read(repo, c.files_args()),
            Self::CompareDiff(c, file) => GitCommand::read(repo, c.diff_args(file)),
            Self::Tag(name) => GitCommand::read(repo, ggt_git::tag::args(name)),
            Self::RemoteUrl { remote, .. } => {
                GitCommand::read(repo, ["remote", "get-url", remote.as_str()])
            }
            Self::IssueUrl { .. } => GitCommand::read(repo, ["remote", "get-url", "origin"]),
            Self::Reflog => GitCommand::read(repo, ggt_git::reflog::args(REFLOG_ENTRIES)),
            Self::Worktrees => GitCommand::read(repo, ggt_git::worktree::args()),
            Self::WorkingDiff { staged, paths } => {
                GitCommand::read(repo, show::working_diff_args(*staged, paths))
            }
            Self::Stashes => GitCommand::read(repo, ggt_git::stash::args()),
            Self::StashDiff(selector) => {
                GitCommand::read(repo, ggt_git::stash::show_args(selector))
            }
            // `diff --no-index` exits 1 when the file has content.
            Self::UntrackedDiff(path) => {
                GitCommand::read(repo, show::untracked_diff_args(path)).succeeding_with(1)
            }
        }
    }

    /// Part of a refresh (history and status), which a newer refresh replaces.
    fn is_refresh(&self) -> bool {
        matches!(
            self,
            Self::Head
                | Self::Refs
                | Self::Status
                | Self::InProgress
                | Self::Stashes
                | Self::Log { .. }
        )
    }
}

/// Everything the UI shows and every in-flight git request.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent UI modes and update requests are state flags"
)]
pub struct AppState {
    pub repo: PathBuf,
    pub commits: Vec<Commit>,
    pub graph: Graph,
    pub refs: Vec<Ref>,
    /// The stash list, newest first.
    pub stashes: Vec<Stash>,
    /// The stashes as commits (first parent only), shown as rows above
    /// the commit each was made on.
    stash_commits: Vec<Commit>,
    /// How many commits the history pages have loaded: `commits` without
    /// the stash rows, for paging.
    log_loaded: usize,
    pub status: WorkingTreeStatus,
    pub head: Option<Oid>,
    /// Selected display row (0 is the uncommitted row when the tree is dirty).
    pub selected: usize,
    /// First visible display row.
    pub offset: usize,
    /// Rows the graph view can show; set by the renderer every frame.
    pub viewport_height: usize,
    pub page_size: usize,
    /// True once `git log` returned a short page (no older commits).
    pub history_complete: bool,
    /// Status-bar message: the outcome of the last action or git error.
    pub message: Option<String>,
    /// Decides the color of `message`; set together with it by `notify`.
    pub message_level: Level,
    pub update_available: Option<String>,
    pub update_panel: bool,
    pub update_requested: bool,
    pub update_dismissed: Option<String>,
    pub update_hit: Option<Rect>,
    /// The update panel's buttons, where the last frame drew them.
    pub update_buttons: Vec<(Rect, UpdateButton)>,
    /// How this binary was installed: decides the upgrade command.
    pub install: crate::upgrade::Install,
    pub should_quit: bool,
    /// Quitting after an in-app upgrade: `main` starts the new binary.
    pub restart: bool,
    /// The open context menu, if any.
    pub menu: Option<PopupMenu>,
    /// What the last frame drew where; mouse events resolve against these.
    pub graph_hits: HitMap,
    pub menu_hits: Option<MenuHitMap>,
    /// The open modal dialog (inputs or confirmation), above any menu.
    pub dialog: Option<Dialog>,
    pub dialog_hits: Option<DialogHits>,
    /// The commit details panel, open below its commit's row.
    pub details: Option<Details>,
    /// The diff view, drawn over the whole screen.
    pub diff: Option<DiffPanel>,
    /// A read-only info dialog (tag details), above everything but dialogs.
    pub info: Option<Info>,
    /// Git commands actions ran, for "Show Git Output".
    pub git_output: GitOutput,
    /// The open git output view, drawn over the graph.
    pub output_view: Option<OutputView>,
    /// The open reflog view, drawn over the graph.
    pub reflog: Option<ReflogView>,
    /// The open worktrees view, drawn over the graph.
    pub worktrees: Option<WorktreesView>,
    /// The open interactive rebase panel, drawn over the graph.
    pub rebase: Option<RebaseView>,
    /// The toolbar's branch filter, remote toggle and keyboard focus.
    pub toolbar: ToolbarState,
    /// The open ref picker (branch filter, "Checkout to...", ...), above any menu.
    pub picker: Option<OpenPicker>,
    /// The Source Control pane beside the graph.
    pub source_control: SourceControlState,
    /// The open find bar (`/`).
    pub find: Option<Find>,
    /// Longest gap between the two clicks of a double-click.
    pub double_click: Duration,
    /// The last left click on the graph, to spot a double-click.
    last_click: Option<(Instant, HitTarget)>,
    /// The details panel the last single click closed or replaced, so the
    /// double-click it starts can put it back: a double-click only checks out.
    details_before_click: Option<PreviousDetails>,
    /// The graph's column widths, set by dragging the header dividers.
    pub columns: ColumnWidths,
    /// Columns hidden from the header's right-click menu, in column order.
    pub hidden_columns: Vec<GraphColumn>,
    /// The commit marked with "Select for Compare".
    pub compare_base: Option<Oid>,
    /// Shell command the diffs are piped into (S12); None uses the built-in view.
    pub pager: Option<String>,
    /// Shell command "Open File" opens a file with (`$VISUAL`, `$EDITOR`, `vi`).
    pub editor: String,
    /// Diffs show old and new side by side (`s` in the diff view), for the
    /// rest of the session.
    pub side_by_side: bool,
    /// Source Control diffs being read, shown once every part arrived.
    working_diff: Option<working_diff::WorkingDiffLoad>,
    /// Where issue references in commit messages link to (S20).
    pub issues: crate::config::Issues,
    /// Where dates are shown (and searched): the user's local time zone in
    /// the app, UTC by default so tests don't depend on the machine.
    pub time_zone: ggt_ui::TimeZone,
    /// The merge, rebase, cherry-pick or revert git stopped in the middle of.
    pub operation: Option<Operation>,
    /// The conflict banner's buttons as last drawn.
    pub banner_hits: BannerHitMap,
    drag: Option<resize::Drag>,
    running: Option<Running>,
    pending: HashMap<JobId, (Job, CancelToken)>,
    /// HEAD from the refresh in progress; applied together with its first log page.
    refreshing_head: Option<Oid>,
    /// When the last full refresh and the last status read were asked for:
    /// a change seen before then is already in what they read.
    refreshed_at: Option<Instant>,
    status_poll: StatusPoll,
    /// Commit to keep selected across a refresh (None keeps the uncommitted row).
    keep_selected: Option<Oid>,
    /// A commit to select once history paging reaches it (a parent jump).
    jump_target: Option<Oid>,
    /// The selected commit a reload pushed out of the loaded history (new
    /// commits came in above it): paging continues until it is back.
    reselect: Option<Oid>,
}

impl AppState {
    /// `U` and the "..." menu's Check for Updates: shows the update that is
    /// known, or asks the main loop to look again right now.
    pub(super) fn check_for_updates(&mut self) {
        if self.update_available.is_some() {
            self.update_panel = true;
        } else {
            self.update_requested = true;
            self.notify(Level::Info, "Checking for updates…");
        }
    }

    /// Shows `text` in the status bar, colored by `level`.
    pub fn notify(&mut self, level: Level, text: impl Into<String>) {
        self.message = Some(text.into());
        self.message_level = level;
    }

    pub fn new(repo: PathBuf) -> Self {
        Self {
            repo,
            commits: Vec::new(),
            graph: Graph::new(None),
            refs: Vec::new(),
            stashes: Vec::new(),
            stash_commits: Vec::new(),
            log_loaded: 0,
            status: WorkingTreeStatus::default(),
            head: None,
            selected: 0,
            offset: 0,
            viewport_height: 1,
            page_size: DEFAULT_PAGE_SIZE,
            history_complete: false,
            message: None,
            message_level: Level::Info,
            update_available: None,
            update_panel: false,
            update_requested: false,
            update_dismissed: None,
            update_hit: None,
            update_buttons: Vec::new(),
            install: crate::upgrade::Install::Unknown,
            should_quit: false,
            restart: false,
            menu: None,
            graph_hits: HitMap::default(),
            menu_hits: None,
            dialog: None,
            dialog_hits: None,
            details: None,
            diff: None,
            info: None,
            git_output: GitOutput::default(),
            output_view: None,
            reflog: None,
            worktrees: None,
            rebase: None,
            toolbar: ToolbarState::default(),
            picker: None,
            source_control: SourceControlState::default(),
            find: None,
            double_click: DOUBLE_CLICK,
            last_click: None,
            details_before_click: None,
            columns: ColumnWidths::default(),
            hidden_columns: Vec::new(),
            compare_base: None,
            pager: None,
            editor: "vi".to_owned(),
            side_by_side: false,
            working_diff: None,
            issues: crate::config::Issues::default(),
            time_zone: ggt_ui::TimeZone::UTC,
            operation: None,
            banner_hits: BannerHitMap::default(),
            drag: None,
            running: None,
            pending: HashMap::new(),
            refreshing_head: None,
            refreshed_at: None,
            status_poll: StatusPoll::default(),
            keep_selected: None,
            jump_target: None,
            reselect: None,
        }
    }

    /// Records a submitted request so its result can be matched, and so a
    /// newer refresh can cancel it.
    pub fn track(&mut self, job: &JobHandle, request: Request) {
        self.pending
            .insert(job.id, (Job::Read(request), job.cancel.clone()));
    }

    /// Records a submitted step of the running action.
    pub fn track_action(&mut self, job: &JobHandle) {
        self.pending
            .insert(job.id, (Job::Action, job.cancel.clone()));
    }

    pub fn is_loading(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Display rows: the uncommitted row (when dirty) plus the commits.
    pub fn display_len(&self) -> usize {
        self.commits.len() + usize::from(!self.status.is_clean())
    }

    /// Commit index of a display row; None for the uncommitted row.
    pub fn commit_index(&self, display: usize) -> Option<usize> {
        if self.status.is_clean() {
            Some(display)
        } else {
            display.checked_sub(1)
        }
    }

    pub fn selected_commit(&self) -> Option<&Commit> {
        self.commit_index(self.selected)
            .and_then(|i| self.commits.get(i))
    }

    pub fn update(&mut self, event: Event) -> Vec<Command> {
        match event {
            Event::Refresh => self.refresh(),
            Event::RepoChanged { change, since } => self.on_repo_changed(change, since),
            Event::StatusTick => self.on_status_tick(),
            Event::Key(key) => self.on_key(key),
            Event::Mouse(mouse) => self.on_mouse(mouse),
            Event::Git(result) => self.on_git(result),
            Event::Upgraded => self.on_upgraded(),
        }
    }

    fn refresh(&mut self) -> Vec<Command> {
        // Cancel in-flight reads; any result that still arrives is ignored as
        // stale. A running action is never cancelled: stopping git halfway
        // through a merge or rebase would leave the repository in a mess.
        // Details reads are not part of a refresh and keep going.
        self.pending.retain(|_, (job, cancel)| {
            let read = matches!(job, Job::Read(r) if r.is_refresh());
            if read {
                cancel.cancel();
            }
            !read
        });
        self.keep_selected = self.selected_commit().map(|c| c.id.clone());
        self.reselect = None;
        self.refreshing_head = None;
        let now = Instant::now();
        self.refreshed_at = Some(now);
        self.status_poll.read_at = Some(now);
        // An open reflog view reloads too: actions add entries to it.
        let reflog = self.reflog.is_some().then_some(Request::Reflog);
        // So does an open worktrees view: worktree actions change it.
        let worktrees = self.worktrees.is_some().then_some(Request::Worktrees);
        [
            Request::Head,
            Request::Refs,
            Request::Status,
            Request::InProgress,
            Request::Stashes,
        ]
        .into_iter()
        .chain(reflog)
        .chain(worktrees)
        .map(Command::Git)
        .collect()
    }

    /// A change made outside the app: a commit in another terminal, an
    /// editor staging a file. Refs reload everything, the index only the status.
    fn on_repo_changed(&mut self, change: Change, since: Instant) -> Vec<Command> {
        // The running action's own writes: its result reloads everything.
        if self.running.is_some() {
            return Vec::new();
        }
        let covered = |at: Option<Instant>| at.is_some_and(|at| at >= since);
        match change {
            Change::Refs if !covered(self.refreshed_at) => self.refresh(),
            Change::Index if !covered(self.status_poll.read_at) => {
                let commands = self.read_status();
                // A read already running may predate the change.
                self.status_poll.again |= commands.is_empty();
                commands
            }
            Change::Refs | Change::Index => Vec::new(),
        }
    }

    fn on_status_tick(&mut self) -> Vec<Command> {
        if self.running.is_some() {
            return Vec::new();
        }
        self.read_status()
    }

    /// Reads the working-tree status, unless a read is already on its way.
    fn read_status(&mut self) -> Vec<Command> {
        let reading = self
            .pending
            .values()
            .any(|(job, _)| matches!(job, Job::Read(Request::Status)));
        if reading {
            return Vec::new();
        }
        self.status_poll.read_at = Some(Instant::now());
        vec![Command::Git(Request::Status)]
    }

    /// Time between `git status` polls: `base`, or longer where `git status`
    /// is slow, so polling never takes more than a tenth of the time.
    pub fn status_poll_interval(&self, base: Duration) -> Duration {
        base.max(self.status_poll.cost * 10)
    }

    fn on_key(&mut self, key: KeyEvent) -> Vec<Command> {
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        if self.update_panel {
            return self.on_update_panel_key(key.code);
        }
        if self.dialog.is_some() {
            return self.on_dialog_key(key);
        }
        if self.info.is_some() {
            return self.on_info_key(key);
        }
        if self.picker.is_some() {
            return self.on_picker_key(key);
        }
        if self.menu.is_some() {
            return match menu_key(key) {
                Some(key) => self.on_menu_outcome(|menu| menu.handle_key(key)),
                None => Vec::new(),
            };
        }
        if self.rebase.is_some() {
            return self.on_rebase_key(key);
        }
        if self.reflog.is_some() {
            return self.on_reflog_key(key);
        }
        if self.worktrees.is_some() {
            return self.on_worktrees_key(key);
        }
        if self.output_view.is_some() {
            return self.on_output_key(key);
        }
        if self.diff.is_some() {
            return self.on_diff_key(key);
        }
        if self.toolbar.focus.is_some() {
            return self.on_toolbar_key(key);
        }
        if self.find.is_some() {
            return self.on_find_key(key);
        }
        if self.source_control.focus {
            return self.on_source_control_key(key);
        }
        if let Some(commands) = self.on_details_key(key) {
            return commands;
        }
        let page = self.viewport_height.max(1);
        let last = self.display_len().saturating_sub(1);
        match (key.code, key.modifiers) {
            (KeyCode::Char('c'), KeyModifiers::CONTROL) | (KeyCode::Char('q'), _) => {
                self.should_quit = true;
                return Vec::new();
            }
            // Esc backs out of panels and menus; pressed once too often it
            // must not throw the user out of the app (#88).
            (KeyCode::Esc, _) => self.notify(Level::Info, "Press q to quit."),
            (KeyCode::Char('U'), _) => {
                self.check_for_updates();
            }
            (KeyCode::Char('r'), _) => {
                // A manual refresh clears old messages; automatic ones keep the
                // result of the action that triggered them.
                self.message = None;
                return self.refresh();
            }
            (KeyCode::Char('j') | KeyCode::Down, _) => self.select(self.selected + 1),
            (KeyCode::Char('k') | KeyCode::Up, _) => self.select(self.selected.saturating_sub(1)),
            (KeyCode::PageDown, _) => self.select(self.selected + page),
            (KeyCode::PageUp, _) => self.select(self.selected.saturating_sub(page)),
            (KeyCode::Enter, _) => return self.toggle_details(),
            (KeyCode::Tab, _) => self.focus_toolbar(),
            (KeyCode::Char('c'), _) => self.focus_source_control(),
            (KeyCode::Char('s'), _) => self.focus_source_control_files(),
            (KeyCode::Char('C'), _) => return self.continue_operation(),
            (KeyCode::Char('A'), _) => return self.abort_operation(),
            (KeyCode::Char('/'), _) => self.open_find(),
            (KeyCode::Char('g') | KeyCode::Home, _) => self.select(0),
            (KeyCode::Char('G') | KeyCode::End, _) => self.select(last),
            (KeyCode::Char('m') | KeyCode::Menu, _) | (KeyCode::F(10), KeyModifiers::SHIFT) => {
                self.open_menu_for_selected();
            }
            (KeyCode::Char('H'), _) => {
                if let Some(index) = self.head_display_index() {
                    self.select(index);
                }
            }
            _ => {}
        }
        self.load_more_if_needed()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "routes mouse input across the app modes"
    )]
    fn on_mouse(&mut self, mouse: MouseEvent) -> Vec<Command> {
        let (x, y) = (mouse.column, mouse.row);
        if self.update_panel {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                return self.on_update_panel_click(x, y);
            }
            return Vec::new();
        }
        if self.dialog.is_none()
            && self.info.is_none()
            && self.menu.is_none()
            && self.picker.is_none()
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self
                .update_hit
                .is_some_and(|r| r.contains(Position { x, y }))
        {
            self.update_panel = true;
            return Vec::new();
        }
        if self.dialog.is_some() {
            return match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => self.on_dialog_click(x, y),
                _ => Vec::new(),
            };
        }
        if self.info.is_some() {
            return self.on_info_mouse(mouse);
        }
        if self.picker.is_some() {
            return match mouse.kind {
                MouseEventKind::Down(_) => self.on_picker_click(x, y),
                _ => Vec::new(),
            };
        }
        if self.menu.is_some() {
            let Some(hits) = self.menu_hits.clone() else {
                return Vec::new();
            };
            match mouse.kind {
                MouseEventKind::Moved => {
                    if let Some(menu) = &mut self.menu {
                        menu.handle_hover(&hits, x, y);
                    }
                }
                MouseEventKind::Down(_) if !hits.contains(x, y) => self.close_menu(),
                MouseEventKind::Down(_) => {
                    return self.on_menu_outcome(|menu| menu.handle_click(&hits, x, y));
                }
                _ => {}
            }
            return Vec::new();
        }
        if self.rebase.is_some() {
            return self.on_rebase_mouse(mouse);
        }
        if self.reflog.is_some() {
            return self.on_reflog_mouse(mouse);
        }
        if self.worktrees.is_some() {
            return self.on_worktrees_mouse(mouse);
        }
        if self.output_view.is_some() {
            return self.on_output_mouse(mouse);
        }
        if self.diff.is_some() {
            // The diff covers the graph, not the pane beside it: the pane
            // still scrolls, and a click on another file shows that one.
            if let Some(commands) = self.on_source_control_wheel(mouse) {
                return commands;
            }
            if mouse.kind == MouseEventKind::Down(MouseButton::Left)
                && let Some(commands) = self.on_source_control_click(x, y)
            {
                return commands;
            }
            return self.on_diff_mouse(mouse);
        }
        if let Some(commands) = self.on_resize_mouse(mouse) {
            return commands;
        }
        if let Some(commands) = self.on_source_control_wheel(mouse) {
            return commands;
        }
        if let Some(commands) = self.on_details_wheel(mouse) {
            return commands;
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && let Some(commands) = self
                .on_source_control_click(x, y)
                .or_else(|| self.on_toolbar_click(x, y))
                .or_else(|| self.on_banner_click(x, y))
                .or_else(|| self.on_details_click(x, y))
        {
            return commands;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Right) if self.graph_hits.is_header(x, y) => {
                self.open_column_menu(Position { x, y: y + 1 });
                Vec::new()
            }
            MouseEventKind::Down(button @ (MouseButton::Left | MouseButton::Right)) => {
                let Some(target) = self.graph_hits.hit(x, y).cloned() else {
                    return Vec::new();
                };
                self.select(self.display_index(&target));
                if button == MouseButton::Right {
                    self.open_menu(&target, Position { x, y });
                    return Vec::new();
                }
                self.on_graph_left_click(&target)
            }
            MouseEventKind::ScrollDown => {
                let max = self.display_len().saturating_sub(self.viewport_height);
                self.offset = (self.offset + SCROLL_LINES).min(max);
                self.load_more_if_needed()
            }
            MouseEventKind::ScrollUp => {
                self.offset = self.offset.saturating_sub(SCROLL_LINES);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Double-clicking a branch, or a commit a branch points at, checks it
    /// out, like VS Code; a single click toggles the commit's details.
    fn on_graph_left_click(&mut self, target: &HitTarget) -> Vec<Command> {
        if let Some(branch) = self.double_clicked_branch(target) {
            // Undo the first click: a double-click only checks out.
            if let Some(PreviousDetails(previous)) = self.details_before_click.take() {
                self.details = previous;
            }
            return self.checkout_ref(&branch);
        }
        if *target == HitTarget::Uncommitted {
            self.details_before_click = None;
            return Vec::new();
        }
        let (commands, previous) = self.toggle_details_keeping_previous();
        self.details_before_click = previous;
        commands
    }

    /// The branch badge to check out when this left click on `target`
    /// completes a double-click: the badge itself, or the first branch on a
    /// commit row (the current branch first, then local, then remote ones).
    fn double_clicked_branch(&mut self, target: &HitTarget) -> Option<HitTarget> {
        let now = Instant::now();
        let double = self.last_click.as_ref().is_some_and(|(at, last)| {
            last == target && now.duration_since(*at) < self.double_click
        });
        self.last_click = (!double).then(|| (now, target.clone()));
        if !double {
            return None;
        }
        match target {
            HitTarget::Ref { .. } => Some(target.clone()),
            HitTarget::Commit(index) => {
                let commit = self.commits.get(*index)?;
                badges_for(&commit.id, &self.refs)
                    .into_iter()
                    .find(|b| {
                        matches!(
                            b.kind,
                            BadgeKind::Head | BadgeKind::Branch | BadgeKind::Remote
                        )
                    })
                    .map(|b| HitTarget::Ref {
                        commit: *index,
                        full_name: b.full_name,
                    })
            }
            HitTarget::Uncommitted => None,
        }
    }

    /// Checks out the branch a badge shows (a remote one asks for the local name).
    fn checkout_ref(&mut self, target: &HitTarget) -> Vec<Command> {
        let HitTarget::Ref { full_name, .. } = target else {
            return Vec::new();
        };
        let Some(branch) = self
            .refs
            .iter()
            .find(|r| &r.full_name == full_name)
            .filter(|r| matches!(r.kind, RefKind::LocalBranch | RefKind::RemoteBranch))
            .map(|r| r.short_name().to_owned())
        else {
            return Vec::new();
        };
        if self.menu_context().is_current_branch(&branch) {
            self.notify(Level::Info, format!("Already on {branch}."));
            return Vec::new();
        }
        match self.checkout_action(&branch) {
            Some(action) => self.start_action(action, format!("Checkout {branch}")),
            None => Vec::new(),
        }
    }

    /// Display row a hit target belongs to.
    fn display_index(&self, target: &HitTarget) -> usize {
        let dirty = usize::from(!self.status.is_clean());
        match target {
            HitTarget::Uncommitted => 0,
            HitTarget::Commit(index) | HitTarget::Ref { commit: index, .. } => index + dirty,
        }
    }

    fn open_menu_for_selected(&mut self) {
        let target = match self.commit_index(self.selected) {
            Some(index) => HitTarget::Commit(index),
            None => HitTarget::Uncommitted,
        };
        // Anchor just below the selected row as last drawn, in from the left edge.
        let y = self.graph_hits.area_of(&target).map_or(0, Rect::bottom);
        let anchor = Position { x: 4, y };
        let badges = match &target {
            HitTarget::Commit(index) => self.badge_submenus(*index),
            HitTarget::Uncommitted | HitTarget::Ref { .. } => Vec::new(),
        };
        self.open_menu(&target, anchor);
        // The mouse reaches a badge's menu by right-clicking it; the keyboard
        // gets each badge on the row as a submenu above the commit's entries.
        if let (Some(menu), false) = (&self.menu, badges.is_empty()) {
            let mut items = badges;
            items.push(MenuItem::Separator);
            items.extend(menu.items().iter().cloned());
            self.menu = Some(PopupMenu::new(items, anchor));
        }
    }

    /// One submenu per branch, remote branch and tag badge on commit row
    /// `index`, named after it (`Branch main`, `Remote origin/main`).
    fn badge_submenus(&self, index: usize) -> Vec<MenuItem> {
        let Some(commit) = self.commits.get(index) else {
            return Vec::new();
        };
        if self.stashes.iter().any(|s| s.id == commit.id) {
            return Vec::new(); // A stash row's menu is the stash menu already.
        }
        let ctx = self.menu_context();
        let mut items = Vec::new();
        for badge in badges_for(&commit.id, &self.visible_refs()) {
            let mut refs = vec![(badge.kind, badge.label.clone(), badge.full_name.clone())];
            refs.extend(badge.remotes.iter().map(|remote| {
                (
                    BadgeKind::Remote,
                    format!("{remote}/{}", badge.label),
                    format!("refs/remotes/{remote}/{}", badge.label),
                )
            }));
            for (kind, label, full_name) in refs {
                let kind_name = match kind {
                    BadgeKind::Head | BadgeKind::Branch => "Branch",
                    BadgeKind::Remote => "Remote",
                    BadgeKind::Tag => "Tag",
                    BadgeKind::RemoteHead | BadgeKind::Stash => continue,
                };
                let hit = HitTarget::Ref {
                    commit: index,
                    full_name,
                };
                let Some(target) = self.menu_target(&hit) else {
                    continue;
                };
                items.push(MenuItem::Submenu {
                    label: format!("{kind_name} {label}"),
                    items: menu_for(&target, &ctx),
                });
            }
        }
        items
    }

    fn open_menu(&mut self, target: &HitTarget, anchor: Position) {
        let Some(target) = self.menu_target(target) else {
            return;
        };
        let items = menu_for(&target, &self.menu_context());
        if items.iter().all(|i| matches!(i, MenuItem::Separator)) {
            self.notify(Level::Info, "No actions here yet.");
            return;
        }
        self.menu = Some(PopupMenu::new(items, anchor));
        self.menu_hits = None;
    }

    fn menu_target(&self, target: &HitTarget) -> Option<Target> {
        match target {
            HitTarget::Uncommitted => Some(Target::Uncommitted),
            HitTarget::Commit(index) => {
                let commit = self.commits.get(*index)?;
                if let Some(stash) = self.stashes.iter().find(|s| s.id == commit.id) {
                    return Some(Target::Stash(stash.clone()));
                }
                let in_head_ancestry = self
                    .graph
                    .rows()
                    .get(*index)
                    .is_some_and(|r| r.in_head_ancestry);
                Some(Target::Commit(CommitTarget {
                    id: commit.id.clone(),
                    subject: commit.subject.clone(),
                    parent_count: commit.parents.len(),
                    is_head_ancestor: in_head_ancestry,
                    linear_to_head: in_head_ancestry && self.linear_range(&commit.id).is_some(),
                }))
            }
            HitTarget::Ref { full_name, .. } => {
                if let Some(stash) = self.stash_named(full_name) {
                    return Some(Target::Stash(stash.clone()));
                }
                let r = self.refs.iter().find(|r| &r.full_name == full_name)?;
                Target::from_ref(r)
            }
        }
    }

    fn menu_context(&self) -> MenuContext {
        let mut remotes: Vec<String> = self
            .refs
            .iter()
            .filter(|r| matches!(r.kind, RefKind::RemoteBranch | RefKind::RemoteHead))
            .filter_map(|r| split_remote(&r.full_name).map(|(remote, _)| remote.to_owned()))
            .collect();
        remotes.sort();
        remotes.dedup();
        MenuContext {
            head: self.status.head.clone(),
            head_commit: self.head.clone(),
            remotes,
            branch_filter: self.toolbar.branch_filter.clone(),
            compare_base: self.compare_base.clone(),
            operation: self.operation,
            changes: self.source_control.view.layout(),
        }
    }

    /// Applies a menu outcome: closing, reporting a disabled entry, or a choice.
    fn on_menu_outcome(
        &mut self,
        handle: impl FnOnce(&mut PopupMenu) -> MenuOutcome,
    ) -> Vec<Command> {
        let Some(menu) = &mut self.menu else {
            return Vec::new();
        };
        match handle(menu) {
            MenuOutcome::Open => Vec::new(),
            MenuOutcome::Disabled(reason) => {
                self.notify(Level::Warning, reason);
                Vec::new()
            }
            MenuOutcome::Closed => {
                self.close_menu();
                Vec::new()
            }
            MenuOutcome::Chosen(action) => {
                // The chosen entry at the deepest level (submenus included).
                let label = menu
                    .selected_label()
                    .unwrap_or_default()
                    .trim_end_matches("...")
                    .to_owned();
                self.close_menu();
                self.start_action(action, label)
            }
        }
    }

    fn close_menu(&mut self) {
        self.menu = None;
        self.menu_hits = None;
    }

    fn on_git(&mut self, result: JobResult) -> Vec<Command> {
        let Some((job, _)) = self.pending.remove(&result.id) else {
            return Vec::new(); // Superseded by a newer refresh.
        };
        let request = match job {
            Job::Read(request) => request,
            Job::Action => return self.on_action_result(&result.command, result.result),
        };
        let JobResult {
            command, result, ..
        } = result;
        match (request, result) {
            (Request::Head, Ok(out)) => self.on_head(Oid::parse(out.stdout.trim()).ok()),
            // `rev-parse --verify --quiet HEAD` fails silently in a repo with no commits.
            (Request::Head, Err(ExecError::Failed { .. })) => self.on_head(None),
            (Request::Refs, Ok(out)) => {
                self.parsed(refs::parse(&out.stdout), |s, refs| s.refs = refs);
                Vec::new()
            }
            (Request::Stashes, Ok(out)) => {
                self.parsed(
                    ggt_git::stash::parse_commits(&out.stdout),
                    Self::apply_stashes,
                );
                Vec::new()
            }
            (Request::Status, Ok(out)) => {
                if let Some(at) = self.status_poll.read_at {
                    self.status_poll.cost = at.elapsed();
                }
                self.parsed(status::parse(&out.stdout), Self::apply_status);
                if std::mem::take(&mut self.status_poll.again) {
                    return self.read_status();
                }
                Vec::new()
            }
            (Request::InProgress, Ok(out)) => {
                self.on_in_progress(&out.stdout);
                Vec::new()
            }
            (
                Request::Log {
                    skip, max_count, ..
                },
                Ok(out),
            ) => self.on_log_read(skip, max_count, &out.stdout),
            (Request::Reflog, Ok(out)) => {
                self.on_reflog_read(&out.stdout);
                Vec::new()
            }
            (Request::Worktrees, Ok(out)) => {
                self.on_worktrees_read(&out.stdout);
                Vec::new()
            }
            (Request::Tag(name), Ok(out)) => {
                self.on_tag_read(&name, &out.stdout);
                Vec::new()
            }
            (Request::RemoteUrl { remote, branch }, Ok(out)) => {
                self.on_remote_url(&remote, &branch, &out.stdout)
            }
            (Request::IssueUrl { number }, result) => {
                let origin = result.ok().map(|out| out.stdout);
                self.on_issue_remote_url(&number, origin.as_deref())
            }
            (
                request @ (Request::Details(_)
                | Request::Files(_)
                | Request::Diff(..)
                | Request::FileAt(..)),
                Ok(out),
            ) => {
                self.on_details_read(request, &out.stdout);
                Vec::new()
            }
            (
                request @ (Request::WorkingDiff { .. }
                | Request::UntrackedDiff(_)
                | Request::StashDiff(_)),
                Ok(out),
            ) => {
                self.on_working_diff_read(&request, out.stdout);
                Vec::new()
            }
            (request @ (Request::CompareFiles(_) | Request::CompareDiff(..)), Ok(out)) => {
                self.on_compare_read(request, &out.stdout);
                Vec::new()
            }
            (request, Err(err)) => {
                if matches!(request, Request::Log { .. }) {
                    // Paging stopped: don't jump later, out of the blue.
                    self.jump_target = None;
                }
                if matches!(
                    request,
                    Request::WorkingDiff { .. } | Request::UntrackedDiff(_) | Request::StashDiff(_)
                ) {
                    // A part failed: the rest of that diff is not shown.
                    self.working_diff = None;
                }
                self.notify(Level::Error, format!("{} ({command})", err.user_message()));
                Vec::new()
            }
        }
    }

    /// Replaces the working-tree status. The uncommitted row may appear or
    /// disappear above the commits: a selected commit stays selected, and a
    /// selection on the top row stays on the (new) top row. Status and log
    /// results arrive in either order, so this must not depend on which came first.
    fn apply_status(&mut self, status: WorkingTreeStatus) {
        let keep = (self.selected > 0)
            .then(|| self.selected_commit().map(|c| c.id.clone()))
            .flatten();
        self.status = status;
        self.update_source_control();
        if keep.is_some() {
            self.restore_selection(keep.as_ref());
        } else {
            self.reselect_keeping_view(0);
        }
    }

    fn on_head(&mut self, head: Option<Oid>) -> Vec<Command> {
        let has_commits = head.is_some();
        self.refreshing_head = head;
        // Reload as much as was loaded (at least a page), so a refresh (often
        // one nobody asked for, from the watcher) keeps the place in history.
        // Never more: a reload must not grow the history each time.
        let reload = self.log_request(0).map(|command| match command {
            Command::Git(Request::Log {
                skip,
                max_count,
                revisions,
            }) => Command::Git(Request::Log {
                skip,
                max_count: max_count.max(self.log_loaded),
                revisions,
            }),
            other => other,
        });
        match reload {
            Some(request) if has_commits => vec![request],
            // No commits yet, or a branch filter that matches nothing: nothing to load.
            _ => {
                self.on_log_page(0, Vec::new(), self.page_size);
                Vec::new()
            }
        }
    }

    fn on_log_read(&mut self, skip: usize, max_count: usize, stdout: &str) -> Vec<Command> {
        match log::parse(stdout) {
            Ok(page) => self.on_log_page(skip, page, max_count),
            Err(err) => self.notify(Level::Error, format!("Could not read git log: {err}")),
        }
        // A pending parent jump, or a find in older history, does
        // its own paging.
        self.continue_jump()
            .or_else(|| self.continue_find())
            .or_else(|| self.continue_reselect())
            .unwrap_or_else(|| self.load_more_if_needed())
    }

    /// Pages on while the selected commit a reload pushed out isn't back.
    fn continue_reselect(&mut self) -> Option<Vec<Command>> {
        self.reselect.as_ref()?;
        if self.history_complete {
            self.reselect = None;
            return None;
        }
        Some(self.next_log_page())
    }

    /// A page of `max_count` commits or fewer, `skip` from the newest.
    fn on_log_page(&mut self, skip: usize, page: Vec<Commit>, max_count: usize) {
        let complete = page.len() < max_count;
        if skip == 0 {
            let head = self.refreshing_head.take();
            self.graph = Graph::new(head.clone());
            self.head = head;
            self.log_loaded = page.len();
            self.commits = self.with_stash_rows(page);
            self.graph.extend(&self.commits);
            let keep = self.keep_selected.take();
            self.restore_selection(keep.as_ref());
            self.reselect =
                keep.filter(|id| !complete && !self.commits.iter().any(|c| &c.id == id));
            self.drop_details_if_gone();
        } else if skip == self.log_loaded {
            self.log_loaded += page.len();
            let page = self.with_stash_rows(page);
            self.graph.extend(&page);
            self.commits.extend(page);
            if let Some(id) = self.reselect.clone()
                && self.commits.iter().any(|c| c.id == id)
            {
                self.reselect = None;
                self.restore_selection(Some(&id));
            }
        } else {
            return; // A page for a history that has since been reloaded.
        }
        self.history_complete = complete;
        self.refind(skip > 0);
    }

    /// `page` with each stash inserted just above the commit it was made on,
    /// newest stash first.
    fn with_stash_rows(&self, page: Vec<Commit>) -> Vec<Commit> {
        let mut rows = Vec::with_capacity(page.len() + self.stash_commits.len());
        for commit in page {
            rows.extend(
                self.stash_commits
                    .iter()
                    .filter(|stash| stash.parents.first() == Some(&commit.id))
                    .cloned(),
            );
            rows.push(commit);
        }
        rows
    }

    /// A new stash list: the stash rows are laid out again when history is
    /// already loaded (the list usually arrives first).
    fn apply_stashes(&mut self, commits: Vec<Commit>) {
        self.stashes = commits
            .iter()
            .enumerate()
            .map(|(index, commit)| Stash {
                id: commit.id.clone(),
                index,
                subject: commit.subject.clone(),
            })
            .collect();
        let old: Vec<Oid> = self.stash_commits.iter().map(|c| c.id.clone()).collect();
        self.stash_commits = commits;
        if self.commits.is_empty() {
            return;
        }
        let keep = self.selected_commit().map(|c| c.id.clone());
        let history: Vec<Commit> = std::mem::take(&mut self.commits)
            .into_iter()
            .filter(|c| !old.contains(&c.id))
            .collect();
        self.graph = Graph::new(self.head.clone());
        self.commits = self.with_stash_rows(history);
        self.graph.extend(&self.commits);
        self.restore_selection(keep.as_ref());
    }

    fn parsed<T>(
        &mut self,
        parsed: Result<T, ggt_git::ParseError>,
        apply: impl FnOnce(&mut Self, T),
    ) {
        match parsed {
            Ok(value) => apply(self, value),
            Err(err) => self.notify(Level::Error, format!("Could not read git output: {err}")),
        }
    }

    fn log_request(&self, skip: usize) -> Option<Command> {
        Some(Command::Git(Request::Log {
            skip,
            max_count: self.page_size,
            revisions: self.log_revisions()?,
        }))
    }

    /// Whether a log page is being read.
    fn loading_log(&self) -> bool {
        self.pending
            .values()
            .any(|(job, _)| matches!(job, Job::Read(Request::Log { .. })))
    }

    /// Asks for the next log page, unless one is already being read.
    fn next_log_page(&self) -> Vec<Command> {
        if self.loading_log() {
            return Vec::new();
        }
        self.log_request(self.log_loaded).into_iter().collect()
    }

    /// Asks for the next page when the selection is within half a page of the end.
    fn load_more_if_needed(&mut self) -> Vec<Command> {
        let loading_log = self.loading_log();
        let margin = (self.page_size / 2).max(1);
        let bottom = (self.offset + self.viewport_height).max(self.selected);
        let near_end = self
            .commit_index(bottom)
            .is_some_and(|i| i + margin >= self.commits.len());
        if self.history_complete || loading_log || self.commits.is_empty() || !near_end {
            return Vec::new();
        }
        self.log_request(self.log_loaded).into_iter().collect()
    }

    fn head_display_index(&self) -> Option<usize> {
        let head = self.head.as_ref()?;
        let index = self.commits.iter().position(|c| &c.id == head)?;
        Some(index + usize::from(!self.status.is_clean()))
    }

    fn restore_selection(&mut self, keep: Option<&Oid>) {
        let found = keep.and_then(|id| self.commits.iter().position(|c| &c.id == id));
        let display = match found {
            Some(index) => index + usize::from(!self.status.is_clean()),
            None => self.selected,
        };
        self.reselect_keeping_view(display);
    }

    /// Like [`Self::select`] for reloads (refresh, status, stashes): a
    /// selection on screen is scrolled to, but a view the wheel moved away
    /// from the selection stays put. Rows that appear above shift it along,
    /// so it keeps showing the same commits.
    fn reselect_keeping_view(&mut self, display: usize) {
        let height = self.viewport_height.max(1);
        let on_screen = (self.offset..self.offset + height).contains(&self.selected);
        if on_screen {
            self.select(display);
            return;
        }
        let len = self.display_len();
        let selected = display.min(len.saturating_sub(1));
        let offset = (self.offset + selected).saturating_sub(self.selected);
        self.selected = selected;
        self.offset = offset.min(len.saturating_sub(height));
    }

    /// Selects a display row (clamped) and scrolls it into view.
    fn select(&mut self, display: usize) {
        self.selected = display.min(self.display_len().saturating_sub(1));
        let height = self.viewport_height.max(1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + height {
            self.offset = self.selected + 1 - height;
        }
    }
}

/// Maps a terminal key for menus: like dialogs, plus vim keys to move.
fn menu_key(key: KeyEvent) -> Option<Key> {
    match key.code {
        KeyCode::Char('k') => Some(Key::Up),
        KeyCode::Char('j') => Some(Key::Down),
        _ => actions::widget_key(key),
    }
}

#[cfg(test)]
mod action_tests;
#[cfg(test)]
mod compare_tests;
#[cfg(test)]
mod details_tests;
#[cfg(test)]
mod find_tests;
#[cfg(test)]
mod info_tests;
#[cfg(test)]
mod jump_tests;
#[cfg(test)]
mod mouse_tests;
#[cfg(test)]
mod operation_tests;
#[cfg(test)]
mod output_tests;
#[cfg(test)]
mod pager_tests;
#[cfg(test)]
mod rebase_tests;
#[cfg(test)]
mod reflog_tests;
#[cfg(test)]
mod refresh_tests;
#[cfg(test)]
mod resize_tests;
#[cfg(test)]
mod source_control_tests;
#[cfg(test)]
mod stash_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod toolbar_tests;
#[cfg(test)]
mod update_tests;
#[cfg(test)]
mod working_diff_tests;
#[cfg(test)]
mod worktrees_tests;
