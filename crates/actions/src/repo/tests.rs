use std::path::Path;

use ggt_git::CommandKind;
use pretty_assertions::assert_eq;

use super::*;
use crate::{Action, InputError, InputId, InputValue, Plan};

fn commands(action: &RepoAction) -> Vec<(CommandKind, Vec<String>)> {
    let Plan::Git(commands) = action.plan(Path::new("/r")) else {
        panic!("expected git commands for {action:?}");
    };
    commands
        .iter()
        .map(|c| (c.kind(), c.argv()[6..].to_vec()))
        .collect()
}

fn network(argv: &[&str]) -> (CommandKind, Vec<String>) {
    (
        CommandKind::Network,
        argv.iter().map(|a| (*a).to_owned()).collect(),
    )
}

fn write(argv: &[&str]) -> (CommandKind, Vec<String>) {
    (
        CommandKind::Write,
        argv.iter().map(|a| (*a).to_owned()).collect(),
    )
}

#[test]
fn fetch_and_prune_talk_to_every_remote() {
    assert_eq!(
        commands(&RepoAction::Fetch { prune: false }),
        [network(&["fetch", "--all"])]
    );
    assert_eq!(
        commands(&RepoAction::Fetch { prune: true }),
        [network(&["fetch", "--all", "--prune"])]
    );
    assert_eq!(
        commands(&RepoAction::PruneRemotes {
            remotes: vec!["origin".into(), "upstream".into()]
        }),
        [
            network(&["remote", "prune", "--", "origin"]),
            network(&["remote", "prune", "--", "upstream"]),
        ]
    );
}

#[test]
fn add_and_remove_remotes() {
    let mut add = RepoAction::AddRemote {
        name: String::new(),
        url: String::new(),
    };
    assert_eq!(
        add.inputs().iter().map(|i| i.id).collect::<Vec<_>>(),
        [InputId::Name, InputId::Url]
    );
    assert!(matches!(
        add.set_input(InputId::Name, InputValue::Text("bad name".into())),
        Err(InputError::InvalidName(_))
    ));
    assert_eq!(
        add.set_input(InputId::Url, InputValue::Text(" ".into())),
        Err(InputError::Required(InputId::Url))
    );
    add.set_input(InputId::Name, InputValue::Text("upstream".into()))
        .unwrap();
    add.set_input(
        InputId::Url,
        InputValue::Text("git@example.com:team/app.git".into()),
    )
    .unwrap();
    assert_eq!(
        commands(&add),
        [write(&[
            "remote",
            "add",
            "--",
            "upstream",
            "git@example.com:team/app.git"
        ])]
    );

    let remove = RepoAction::RemoveRemote {
        name: "upstream".into(),
    };
    assert_eq!(
        commands(&remove),
        [write(&["remote", "remove", "--", "upstream"])]
    );
    assert!(remove.is_destructive());
    assert_eq!(
        remove.confirmation().unwrap().message,
        "Remove the remote 'upstream'? Its remote-tracking branches (upstream/*) are deleted here; the remote repository is not touched."
    );
}

#[test]
fn tags_and_latest_stash() {
    assert_eq!(
        commands(&RepoAction::PushTags {
            remote: "origin".into()
        }),
        [network(&["push", "--tags", "--", "origin"])]
    );
    assert_eq!(
        commands(&RepoAction::ApplyLatestStash),
        [write(&["stash", "apply"])]
    );
    assert_eq!(
        commands(&RepoAction::PopLatestStash),
        [write(&["stash", "pop"])]
    );
}

#[test]
fn only_remove_remote_needs_confirmation() {
    for action in [
        RepoAction::PullUpstream { rebase: true },
        RepoAction::Fetch { prune: true },
        RepoAction::PushTags {
            remote: "origin".into(),
        },
        RepoAction::PopLatestStash,
    ] {
        assert!(!action.is_destructive(), "{action:?}");
        assert_eq!(action.confirmation(), None, "{action:?}");
    }
}

#[test]
fn picked_names_become_actions() {
    assert_eq!(
        PickPurpose::DeleteBranch.action_for("topic"),
        Some(Action::DeleteBranch {
            name: "topic".into(),
            force: false
        })
    );
    assert_eq!(
        PickPurpose::RemoveRemote.action_for("upstream"),
        Some(Action::Repo(RepoAction::RemoveRemote {
            name: "upstream".into()
        }))
    );
    assert_eq!(
        PickPurpose::Checkout.action_for("main"),
        None,
        "checkout depends on the ref kind, which the app knows"
    );
}

#[test]
fn pull_push_and_fetch_follow_the_git_config_without_a_dialog() {
    assert_eq!(
        commands(&RepoAction::Sync),
        [network(&["pull"]), network(&["push"])]
    );
    assert_eq!(
        commands(&RepoAction::PullUpstream { rebase: false }),
        [network(&["pull"])]
    );
    assert_eq!(
        commands(&RepoAction::PullUpstream { rebase: true }),
        [network(&["pull", "--rebase"])]
    );
    assert_eq!(commands(&RepoAction::Push), [network(&["push"])]);
    assert_eq!(
        commands(&RepoAction::FetchDefault { prune: false }),
        [network(&["fetch"])]
    );
    assert_eq!(
        commands(&RepoAction::FetchDefault { prune: true }),
        [network(&["fetch", "--prune"])]
    );
    for action in [
        RepoAction::Sync,
        RepoAction::PullUpstream { rebase: true },
        RepoAction::Push,
        RepoAction::FetchDefault { prune: true },
    ] {
        assert!(action.inputs().is_empty(), "{action:?}");
        assert!(action.confirmation().is_none(), "{action:?}");
    }
}

#[test]
fn pull_from_asks_for_the_remote_and_branch() {
    let mut action = RepoAction::PullFrom {
        remote: "origin".into(),
        branch: "main".into(),
    };
    let ids: Vec<InputId> = action.inputs().iter().map(|i| i.id).collect();
    assert_eq!(ids, [InputId::Remote, InputId::Name]);
    action
        .set_input(InputId::Name, InputValue::Text("develop".into()))
        .unwrap();
    assert_eq!(
        commands(&action),
        [network(&["pull", "--", "origin", "develop"])]
    );
    assert!(matches!(
        action.set_input(InputId::Name, InputValue::Text("bad name".into())),
        Err(InputError::InvalidName(_))
    ));
}

#[test]
fn delete_remote_branch_pushes_a_delete_after_asking() {
    let action = RepoAction::DeleteRemoteBranch {
        remote: "origin".into(),
        branch: "feature/x".into(),
    };
    assert_eq!(
        commands(&action),
        [network(&[
            "push",
            "--delete",
            "--",
            "origin",
            "refs/heads/feature/x"
        ])]
    );
    assert!(action.is_destructive());
    let confirmation = action.confirmation().unwrap();
    assert!(
        confirmation.message.contains("'feature/x' on 'origin'"),
        "{confirmation:?}"
    );
}

#[test]
fn drop_all_stashes_clears_the_list_after_asking() {
    let action = RepoAction::DropAllStashes;
    assert_eq!(commands(&action), [write(&["stash", "clear"])]);
    assert!(action.is_destructive());
    assert!(action.confirmation().is_some());
}

#[test]
fn clone_asks_for_a_url_and_a_parent_folder() {
    let mut action = RepoAction::Clone {
        url: String::new(),
        parent: "/work".into(),
    };
    let ids: Vec<InputId> = action.inputs().iter().map(|i| i.id).collect();
    assert_eq!(ids, [InputId::Url, InputId::Path]);
    assert_eq!(
        action.set_input(InputId::Url, InputValue::Text(String::new())),
        Err(InputError::Required(InputId::Url))
    );
    action
        .set_input(
            InputId::Url,
            InputValue::Text("https://github.com/allient/git-graph-tui.git".into()),
        )
        .unwrap();
    assert_eq!(
        commands(&action),
        [network(&[
            "clone",
            "--",
            "https://github.com/allient/git-graph-tui.git",
            "/work/git-graph-tui"
        ])]
    );
    assert_eq!(action.destination().as_deref(), Some("/work/git-graph-tui"));
}

#[test]
fn clone_names_the_folder_after_the_repository() {
    let dest = |url: &str| {
        RepoAction::Clone {
            url: url.into(),
            parent: "/w/".into(),
        }
        .destination()
    };
    assert_eq!(dest("git@github.com:a/b.git").as_deref(), Some("/w/b"));
    assert_eq!(dest("https://host/x/repo/").as_deref(), Some("/w/repo"));
    assert_eq!(dest("../local").as_deref(), Some("/w/local"));
    assert_eq!(dest(""), None);
}

#[test]
fn force_push_uses_the_lease_and_asks_first() {
    let action = RepoAction::PushForce;
    assert_eq!(
        commands(&action),
        [network(&["push", "--force-with-lease"])]
    );
    assert!(action.is_destructive());
    assert!(action.inputs().is_empty(), "{action:?}");
    let confirmation = action.confirmation().expect("a force push is confirmed");
    assert_eq!(confirmation.title, "Force Push");
    assert!(confirmation.message.contains("--force-with-lease"));
    // The plain push is untouched: no force, no question.
    assert_eq!(commands(&RepoAction::Push), [network(&["push"])]);
    assert!(!RepoAction::Push.is_destructive());
}
