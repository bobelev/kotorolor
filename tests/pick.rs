//! Ctrl+R through real bash, the real widget, the real binary and real fzf, in a pty.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod common;
use common::{Opts, Pty};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn has_fzf() -> bool {
    std::process::Command::new("fzf")
        .arg("--version")
        .output()
        .is_ok()
}

/// A shell in a directory with a near command, a more recent far one, and a multi-line one.
fn shell() -> Option<Pty> {
    shell_with(&[])
}

fn shell_with(extra_env: &[(&str, &str)]) -> Option<Pty> {
    if !has_fzf() {
        eprintln!("skipped: fzf is not in PATH");
        return None;
    }
    // Full screen: a partial-height fzf asks the terminal for the cursor position and waits.
    let mut env = vec![("FZF_DEFAULT_OPTS", "--height=100%")];
    env.extend_from_slice(extra_env);
    let s = Pty::start(&Opts {
        term: Some("xterm-256color"),
        env: &env,
        ..Opts::default()
    });
    let cwd = s.cwd();
    let t = now();
    s.seed(&[
        (t - 300, &cwd, "echo near-marker"),
        (t - 60, "/elsewhere/far", "echo far-marker"),
        (t - 500, &cwd, "echo ml-1\necho ml-2"),
    ]);
    Some(s)
}

/// fzf reloads after every keystroke and mode switch. The screen shows the old list until
/// then, so a test that picks too early would pick from stale rows.
fn settle() {
    std::thread::sleep(Duration::from_millis(500));
}

/// Picks the top row, runs it, returns what the shell printed after the picker closed.
fn pick_and_run(s: &mut Pty) -> String {
    settle();
    s.keys("\r");
    std::thread::sleep(Duration::from_millis(300));
    s.p.send_line("").unwrap();
    let out = s.p.exp_string(common::PROMPT).unwrap();
    // Fullscreen fzf leaves the alternate screen right before the shell prints again.
    out.rsplit("\x1b[?1049l").next().unwrap().to_owned()
}

/// Bug caught: the widget fills the wrong command, or ranking by directory does not reach
/// the screen (far-marker is the more recent one).
#[test]
fn ctrl_r_offers_the_nearest_directory_command_first() {
    let Some(mut s) = shell() else { return };
    s.keys("\x12");
    s.p.exp_string("near-marker").unwrap();
    let out = pick_and_run(&mut s);
    assert!(
        out.contains("\r\nnear-marker\r\n") && !out.contains("far-marker"),
        "{out:?}"
    );
}

/// Bug caught: the cursor lands at the start (or mid-line) after a pick, so the next
/// keystroke edits the wrong place. Multibyte text in a UTF-8 locale is the hard case.
#[test]
fn the_cursor_ends_up_after_the_picked_command() {
    let Some(mut s) = shell_with(&[("LC_ALL", "en_US.UTF-8")]) else {
        return;
    };
    let cwd = s.cwd();
    s.seed(&[(now() - 10, &cwd, "echo héllo-marker")]);
    s.keys("\x12");
    // rexpect reads bytes as chars, so match the ASCII tail of the multibyte word.
    s.p.exp_string("llo-marker").unwrap();
    settle();
    s.keys("\r");
    std::thread::sleep(Duration::from_millis(300));
    s.keys("Z");
    s.p.send_line("").unwrap();
    let out = s.p.exp_string(common::PROMPT).unwrap();
    assert!(out.contains("llo-markerZ\r\n"), "{out:?}");
}

/// Bug caught: the text already on the command line is dropped, or the query does not filter.
#[test]
fn ctrl_r_starts_from_what_you_already_typed() {
    let Some(mut s) = shell() else { return };
    s.keys("far-m");
    s.keys("\x12");
    s.p.exp_string("far-marker").unwrap();
    // The query is on the line, so the list holds the far command alone.
    let out = pick_and_run(&mut s);
    assert!(out.contains("\r\nfar-marker\r\n"), "{out:?}");
}

/// Bug caught: Ctrl+R inside the picker does not change the mode, or changes the prompt
/// but keeps reloading with the old mode.
#[test]
fn ctrl_r_inside_the_picker_switches_to_global() {
    let Some(mut s) = shell() else { return };
    s.keys("\x12");
    s.p.exp_string("dir>").unwrap();
    settle();
    s.keys("\x12");
    s.p.exp_string("global>").unwrap();
    // Typing reloads with the mode named in the prompt, not the one the picker started in.
    s.keys("marker");
    // Global mode has no directory signal, so the more recent far command leads.
    let out = pick_and_run(&mut s);
    assert!(out.contains("\r\nfar-marker\r\n"), "{out:?}");
}

/// Bug caught: Here mode lists commands from other directories, or the cycle never gets
/// to it (dir, global, here).
#[test]
fn here_mode_in_the_picker_hides_commands_from_other_directories() {
    let Some(mut s) = shell() else { return };
    s.keys("far-m");
    s.keys("\x12");
    s.p.exp_string("dir>").unwrap();
    settle();
    s.keys("\x12");
    s.p.exp_string("global>").unwrap();
    settle();
    s.keys("\x12");
    s.p.exp_string("here>").unwrap();
    settle();
    // Nothing in this directory matches "far-m": fzf exits empty and the line stays as typed.
    s.keys("\r");
    std::thread::sleep(Duration::from_millis(300));
    s.p.send_line("").unwrap();
    let out = s.p.exp_string(common::PROMPT).unwrap();
    let shown = out.rsplit("\x1b[?1049l").next().unwrap();
    assert!(shown.contains("far-m: command not found"), "{shown:?}");
}

/// Bug caught: a multi-line command is cut at the newline on its way through fzf and the
/// widget.
#[test]
fn multi_line_command_survives_the_picker() {
    let Some(mut s) = shell() else { return };
    s.keys("\x12");
    s.keys("ml-1");
    s.p.exp_string("ml-2").unwrap();
    let out = pick_and_run(&mut s);
    assert!(out.contains("ml-1\r\nml-2\r\n"), "{out:?}");
}

/// Bug caught: Esc in the picker wipes or runs what you had typed.
#[test]
fn aborting_leaves_the_command_line_alone() {
    let Some(mut s) = shell() else { return };
    s.keys("echo keep-me");
    s.keys("\x12");
    s.p.exp_string("dir>").unwrap();
    s.keys("\x1b");
    std::thread::sleep(std::time::Duration::from_millis(500));
    s.p.send_line("").unwrap();
    let out = s.p.exp_string(common::PROMPT).unwrap();
    assert!(out.contains("\r\nkeep-me\r\n"), "{out:?}");
}
