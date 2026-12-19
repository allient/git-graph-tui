//! Running actions: input dialog → confirmation → git steps → refresh.

use std::collections::VecDeque;

use crossterm::event::{KeyCode, KeyEvent};
use ggt_actions::{Action, InputId, InputValue, Plan, RepoAction, UiEffect, WorkingTreeAction};
use ggt_git::{ExecError, Failure, GitCommand, Output};
use ggt_ui::{
    ConfirmDialog, DialogHitMap, DialogOutcome, InputDialog, InputHitMap, InputOutcome, Key,
};

use super::{AppState, Command, Comparison, Info, Level, Request};

/// A modal dialog on top of everything else.
#[derive(Debug)]
pub enum Dialog {
    /// Asks for the action's inputs (names, options).
    Input {
        view: InputDialog,
        action: Action,
        label: String,
    },
    /// Asks to confirm the action (spec S13).
    Confirm {
        view: ConfirmDialog,
        action: Action,
        label: String,
    },
}

impl Dialog {
    fn into_parts(self) -> (Action, String) {
        match self {
            Self::Input { action, label, .. } | Self::Confirm { action, label, .. } => {
                (action, label)
            }
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Input { label, .. } | Self::Confirm { label, .. } => label.clone(),
        }
    }
}

/// The open dialog's hit-map from the last frame.
#[derive(Debug, Clone)]
pub enum DialogHits {
    Input(InputHitMap),
    Confirm(DialogHitMap),
}

/// An action whose git steps are running, one at a time.
#[derive(Debug)]
pub(super) struct Running {
    label: String,
    action: Action,
    remaining: VecDeque<GitCommand>,
    /// Starts once every step succeeded (Commit & Push's push); dropped
    /// when one fails.
    then: Option<(Action, String)>,
}

/// What a dialog answered.
enum Step {
    Stay,
    Cancel,
    /// Inputs are complete; confirm (if needed) and run.
    Submitted(Action),
    Confirmed,
}

impl AppState {
    /// Starts an action chosen from a menu: asks for inputs, then confirms,
    /// then runs it. Only one action runs at a time.
    /// Checking out a remote branch whose name a local branch already has
    /// would fail on the name clash, so offer the local branch instead, with
    /// a pull when it differs from the remote branch (like VS Code's Git
    /// Graph). The double-click, the menus and the toolbar all come here.
    fn offer_existing_branch(&self, action: Action) -> Action {
        let Action::CheckoutRemoteBranch {
            remote,
            branch,
            local_name,
        } = &action
        else {
            return action;
        };
        let target = |full_name: String| {
            self.refs
                .iter()
                .find(|r| r.full_name == full_name)
                .map(|r| &r.target)
        };
        let Some(local) = target(format!("refs/heads/{local_name}")) else {
            return action;
        };
        let pull = target(format!("refs/remotes/{remote}/{branch}")) != Some(local);
        Action::CheckoutExistingBranch {
            name: local_name.clone(),
            remote: remote.clone(),
            branch: branch.clone(),
            pull,
        }
    }

    pub fn start_action(&mut self, mut action: Action, label: String) -> Vec<Command> {
        // Clone suggests the folder that holds this repository.
        if let Action::Repo(RepoAction::Clone { parent, .. }) = &mut action
            && parent.is_empty()
            && let Some(dir) = self.repo.parent()
        {
            *parent = dir.display().to_string();
        }
        let action = self.offer_existing_branch(action);
        if self.running.is_some() {
            self.notify(Level::Warning, "Wait for the current action to finish.");
            return Vec::new();
        }
        if let Some(why) = self.refused_during_operation(&action) {
            self.notify(Level::Warning, why);
            return Vec::new();
        }
        if let Some(view) = InputDialog::for_action(&label, &action) {
            let view = view.with_remotes(&self.menu_context().remotes);
            self.open_dialog(Dialog::Input {
                view,
                action,
                label,
            });
            return Vec::new();
        }
        self.confirm_or_run(action, label)
    }

    fn confirm_or_run(&mut self, action: Action, label: String) -> Vec<Command> {
        if let Some(view) = ConfirmDialog::for_action(&action) {
            self.open_dialog(Dialog::Confirm {
                view,
                action,
                label,
            });
            return Vec::new();
        }
        self.run_action(action, label)
    }

    /// Queues `action` after the action that just started, to run only
    /// when all its steps succeed. Nothing happens when nothing started
    /// (the action was refused, or waits in a dialog).
    pub(super) fn run_after_success(&mut self, action: Action, label: String) {
        if let Some(running) = &mut self.running {
            running.then = Some((action, label));
        }
    }

    fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        self.dialog_hits = None;
    }

    fn run_action(&mut self, action: Action, label: String) -> Vec<Command> {
        // The panel's edits are in the action now; a conflict shows the banner.
        if matches!(action, Action::InteractiveRebase(_)) {
            self.rebase = None;
        }
        match action.plan(&self.repo) {
            Plan::Git(commands) => {
                let mut remaining: VecDeque<GitCommand> = commands.into();
                let Some(first) = remaining.pop_front() else {
                    return Vec::new();
                };
                self.notify(Level::Info, format!("{label}…"));
                self.running = Some(Running {
                    label,
                    action,
                    remaining,
                    then: None,
                });
                vec![Command::Run(first)]
            }
            Plan::Clipboard(text) => {
                self.notify(Level::Success, format!("Copied to the clipboard: {text}"));
                vec![Command::Clipboard(text)]
            }
            Plan::Ui(UiEffect::ToggleBranchFilter { branch }) => self.toggle_branch_filter(branch),
            Plan::Ui(UiEffect::ShowTag { name }) => self.show_tag(name),
            Plan::Ui(UiEffect::OpenSourceControl) => {
                self.focus_source_control();
                Vec::new()
            }
            Plan::Ui(UiEffect::PickRef { purpose }) => {
                self.pick_ref(purpose);
                Vec::new()
            }
            Plan::Ui(UiEffect::Commit {
                scope,
                amend,
                signoff,
                then,
            }) => self.commit(scope, amend, signoff, then),
            Plan::Ui(UiEffect::SetChangesView(view)) => {
                self.source_control.view.set_view(view);
                Vec::new()
            }
            Plan::Ui(UiEffect::SetChangesSort(sort)) => {
                self.source_control.view.set_sort(sort);
                Vec::new()
            }
            Plan::Ui(UiEffect::ShowGitOutput) => self.show_git_output(),
            Plan::Ui(UiEffect::CheckForUpdates) => {
                self.check_for_updates();
                Vec::new()
            }
            Plan::Ui(UiEffect::Quit) => {
                self.should_quit = true;
                Vec::new()
            }
            Plan::Ui(UiEffect::ShowReflog) => self.show_reflog(),
            Plan::Ui(UiEffect::ShowWorktrees) => self.show_worktrees(),
            Plan::Ui(UiEffect::OpenInteractiveRebase { base }) => {
                self.open_interactive_rebase(base);
                Vec::new()
            }
            Plan::Ui(UiEffect::CreatePullRequest { remote, branch }) => {
                vec![Command::Git(Request::RemoteUrl { remote, branch })]
            }
            Plan::Ui(UiEffect::SelectForCompare { commit }) => {
                self.select_for_compare(commit);
                Vec::new()
            }
            Plan::Ui(UiEffect::CompareWithSelected { base, commit }) => {
                let other = Some(commit.clone());
                self.open_comparison(commit, Comparison { base, other })
            }
            Plan::Ui(UiEffect::ToggleColumn { column }) => {
                self.toggle_column(column);
                Vec::new()
            }
            Plan::Ui(UiEffect::CompareWithWorkingTree { commit }) => {
                let base = commit.clone();
                self.open_comparison(commit, Comparison { base, other: None })
            }
        }
    }

    /// The result of one git step of the running action.
    pub(super) fn on_action_result(
        &mut self,
        command: &GitCommand,
        result: Result<Output, ExecError>,
    ) -> Vec<Command> {
        self.record_output(command, &result);
        let Some(mut running) = self.running.take() else {
            return Vec::new();
        };
        match result {
            Ok(_) => {
                if let Some(next) = running.remaining.pop_front() {
                    self.running = Some(running);
                    return vec![Command::Run(next)];
                }
                let done = match &running.action {
                    Action::Repo(clone @ RepoAction::Clone { .. }) => {
                        let dest = clone.destination().unwrap_or_default();
                        format!("✓ Cloned into {dest}. Open it with: ggt {dest}")
                    }
                    _ => format!("✓ {}", running.label),
                };
                self.notify(Level::Success, done);
                if matches!(
                    running.action,
                    Action::WorkingTree(WorkingTreeAction::Commit { .. })
                ) {
                    self.source_control.view.clear_message();
                }
                let mut commands = self.refresh();
                if let Some((action, label)) = running.then {
                    commands.extend(self.start_action(action, label));
                }
                commands
            }
            Err(err) => {
                // `branch -d` refuses unmerged branches: offer a force delete.
                if let (
                    ExecError::Failed {
                        failure: Failure::NotFullyMerged,
                        ..
                    },
                    Action::DeleteBranch { force: false, .. },
                ) = (&err, &running.action)
                {
                    let mut forced = running.action.clone();
                    if forced
                        .set_input(InputId::Force, InputValue::Bool(true))
                        .is_ok()
                    {
                        self.notify(Level::Warning, err.user_message());
                        return self.confirm_or_run(forced, "Force Delete Branch".into());
                    }
                }
                // Not a failure: git is waiting for the conflicts to be resolved.
                let conflicted = matches!(
                    &err,
                    ExecError::Failed {
                        failure: Failure::Conflict,
                        ..
                    }
                );
                let raced = rebase_raced(&err, &running.action);
                if conflicted && raced.is_none() {
                    self.notify(
                        Level::Warning,
                        format!(
                            "{} stopped on conflicts: resolve them, then Continue or Abort.",
                            running.label
                        ),
                    );
                    return self.refresh();
                }
                // The rebase race explains itself; other failures name the action.
                let (why, text) = if let Some(raced) = raced {
                    (raced.clone(), raced)
                } else {
                    let why =
                        fetch_rejected(&err, &running.action).unwrap_or_else(|| err.user_message());
                    let text = format!("{} failed: {why}", running.label);
                    (why, text)
                };
                // A status-bar line is easy to miss, and a failed push or
                // pull needs git's own words: say it in a dialog (#88).
                self.info = Some(failure_info(&running.label, &why, &err));
                self.notify(Level::Error, text);
                // Earlier steps may have changed the repository.
                self.refresh()
            }
        }
    }

    pub(super) fn on_dialog_key(&mut self, key: KeyEvent) -> Vec<Command> {
        let Some(key) = widget_key(key) else {
            return Vec::new();
        };
        let Some(mut dialog) = self.dialog.take() else {
            return Vec::new();
        };
        let step = match &mut dialog {
            Dialog::Input { view, .. } => input_step(view.handle_key(key)),
            Dialog::Confirm { view, .. } => confirm_step(view.handle_key(key)),
        };
        self.apply_step(dialog, step)
    }

    pub(super) fn on_dialog_click(&mut self, x: u16, y: u16) -> Vec<Command> {
        let Some(mut dialog) = self.dialog.take() else {
            return Vec::new();
        };
        let step = match (&mut dialog, self.dialog_hits.as_ref()) {
            (Dialog::Input { view, .. }, Some(DialogHits::Input(hits))) => {
                input_step(view.handle_click(hits, x, y))
            }
            (Dialog::Confirm { view, .. }, Some(DialogHits::Confirm(hits))) => {
                confirm_step(view.handle_click(hits, x, y))
            }
            _ => Step::Stay,
        };
        self.apply_step(dialog, step)
    }

    fn apply_step(&mut self, dialog: Dialog, step: Step) -> Vec<Command> {
        match step {
            Step::Stay => {
                self.dialog = Some(dialog);
                Vec::new()
            }
            Step::Cancel => {
                self.dialog_hits = None;
                self.notify(Level::Info, format!("{} cancelled.", dialog.label()));
                Vec::new()
            }
            Step::Submitted(action) => {
                self.dialog_hits = None;
                self.confirm_or_run(action, dialog.label())
            }
            Step::Confirmed => {
                self.dialog_hits = None;
                let (action, label) = dialog.into_parts();
                self.run_action(action, label)
            }
        }
    }
}

/// Git's non-fast-forward wording is about pushing; a fetch into a local
/// branch is refused the other way round.
fn fetch_rejected(err: &ExecError, action: &Action) -> Option<String> {
    let (
        ExecError::Failed {
            failure: Failure::NonFastForward,
            ..
        },
        Action::FetchIntoLocal {
            remote,
            branch,
            local_name,
            ..
        },
    ) = (err, action)
    else {
        return None;
    };
    Some(format!(
        "'{local_name}' has commits that aren't on {remote}/{branch}. Turn on Force fetch to overwrite them."
    ))
}

/// The panel's todo list misses a commit only when HEAD moved after the
/// panel opened; git then stops before replaying anything, with the rebase
/// still in progress.
fn rebase_raced(err: &ExecError, action: &Action) -> Option<String> {
    matches!(
        (err, action),
        (
            ExecError::Failed {
                failure: Failure::CommitsMissingFromTodo,
                ..
            },
            Action::InteractiveRebase(_),
        )
    )
    .then(|| {
        "The branch changed after the rebase panel opened, so nothing was rewritten. \
         Abort the rebase (A) and open the panel again."
            .to_owned()
    })
}

fn input_step(outcome: InputOutcome) -> Step {
    match outcome {
        InputOutcome::Pending => Step::Stay,
        InputOutcome::Cancelled => Step::Cancel,
        InputOutcome::Submitted(action) => Step::Submitted(action),
    }
}

fn confirm_step(outcome: DialogOutcome) -> Step {
    match outcome {
        DialogOutcome::Pending => Step::Stay,
        DialogOutcome::Cancelled => Step::Cancel,
        DialogOutcome::Confirmed => Step::Confirmed,
    }
}

/// Maps a terminal key to the widget key set, unchanged (dialogs need every letter).
/// Lines of git's error the failure dialog shows; the rest is in "Show Git
/// Output".
const FAILURE_STDERR_LINES: usize = 12;

/// The dialog a failed action opens: why, git's error, and where the full
/// output is.
fn failure_info(label: &str, why: &str, err: &ExecError) -> Info {
    let mut lines = vec![why.to_owned()];
    if let ExecError::Failed { stderr, .. } = err {
        let stderr: Vec<&str> = stderr
            .lines()
            .map(str::trim_end)
            // Skip what the first line already says (git's own message).
            .filter(|l| !l.is_empty() && !why.contains(l.trim()))
            .collect();
        if !stderr.is_empty() {
            lines.push(String::new());
            lines.extend(
                stderr
                    .iter()
                    .take(FAILURE_STDERR_LINES)
                    .map(|l| (*l).to_owned()),
            );
            if stderr.len() > FAILURE_STDERR_LINES {
                lines.push("…".to_owned());
            }
        }
    }
    lines.push(String::new());
    lines.push("The full output is in Show Git Output (repository menu).".to_owned());
    Info {
        title: format!("{label} failed"),
        lines,
    }
}

pub(super) fn widget_key(key: KeyEvent) -> Option<Key> {
    Some(match key.code {
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Char(c) => Key::Char(c),
        _ => return None,
    })
}

impl AppState {
    /// Opens the pull request page once the remote's URL is known.
    pub(super) fn on_remote_url(&mut self, remote: &str, branch: &str, url: &str) -> Vec<Command> {
        let url = url.trim();
        if let Some(page) = ggt_actions::pull_request_url(url, branch) {
            self.notify(Level::Info, format!("Opening {page}"));
            return vec![Command::OpenUrl(page)];
        }
        self.notify(
            Level::Warning,
            format!(
                "Can't open a pull request page for '{remote}' ({url}): only GitHub, GitLab or Bitbucket remotes have one."
            ),
        );
        Vec::new()
    }
}
