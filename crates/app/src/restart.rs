//! Starting the new version after an in-app upgrade: once the old app has
//! quit and restored the terminal, this process becomes the new binary
//! (`exec`), with the same arguments, in the same terminal or pane.

use std::ffi::{OsStr, OsString};
use std::path::Path;

/// The binary's name, looked up on PATH.
const NAME: &str = "ggt";

/// The program and arguments to start again, from this run's `args`
/// (`argv[0]` first): the same command as typed. A path that no longer
/// exists (Homebrew removes the old version's folder) becomes `ggt`, which
/// `exec` finds on PATH. None without even `argv[0]`.
pub fn command(
    args: &[OsString],
    exists: &dyn Fn(&Path) -> bool,
) -> Option<(OsString, Vec<OsString>)> {
    let (first, rest) = args.split_first()?;
    let path = Path::new(first);
    let is_path = path.components().count() > 1;
    let program = if is_path && !exists(path) {
        OsString::from(NAME)
    } else {
        first.clone()
    };
    Some((program, rest.to_vec()))
}

/// Replaces this process with the new version. Only returns when that
/// failed, after saying how to start it by hand.
#[expect(
    clippy::print_stderr,
    reason = "the terminal is restored and the app is exiting; stderr is all that is left"
)]
pub fn exec() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let Some((program, rest)) = command(&args, &|p| p.exists()) else {
        eprintln!("ggt: upgraded. Run {NAME} again to use the new version.");
        return;
    };
    let err = replace(&program, &rest);
    eprintln!(
        "ggt: upgraded, but could not start {}: {err}. Run {NAME} again.",
        program.to_string_lossy()
    );
}

#[cfg(unix)]
fn replace(program: &OsStr, args: &[OsString]) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(program).args(args).exec()
}

/// Windows never upgrades in place (a running `ggt.exe` can't be replaced).
#[cfg(not(unix))]
fn replace(_program: &OsStr, _args: &[OsString]) -> std::io::Error {
    std::io::Error::other("restarting is not supported here")
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn restarts_with_the_command_and_arguments_it_was_started_with() {
        let (program, args) =
            command(&os(&["ggt", "--icons", "unicode", "../repo"]), &|_| true).expect("command");
        assert_eq!(program, "ggt");
        assert_eq!(args, os(&["--icons", "unicode", "../repo"]));
    }

    /// Homebrew deletes the old version's folder: a path into it is gone,
    /// so the restart looks `ggt` up on PATH, where the new one is.
    #[test]
    fn a_path_the_upgrade_removed_falls_back_to_the_name() {
        let old = "/opt/homebrew/Cellar/git-graph-tui/0.7.5/bin/ggt";
        let gone = |p: &Path| p != Path::new(old);
        let (program, _) = command(&os(&[old, "."]), &gone).expect("command");
        assert_eq!(program, "ggt");
        let kept = "/opt/homebrew/bin/ggt";
        let (program, _) = command(&os(&[kept]), &gone).expect("command");
        assert_eq!(program, kept, "a path that still exists is kept");
    }

    #[test]
    fn no_arguments_means_no_restart() {
        assert_eq!(command(&[], &|_| true), None);
    }
}
