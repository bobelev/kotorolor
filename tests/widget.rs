//! Ctrl+R through real bash, the real widget and the real binary, in a pty.

use std::time::{SystemTime, UNIX_EPOCH};

mod common;
use common::{Opts, Pty};

/// The picker ends every frame with this (synchronized update end).
const FRAME_END: &str = "\x1b[?2026l";
/// The picker's last act is to wipe its area from the cursor down, and nothing else
/// emits this. Keys sent after it reach readline, not the picker.
const PICKER_GONE: &str = "\x1b[J";

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A shell in a directory with a near command, a more recent far one, and a multi-line one.
fn shell(env: &[(&str, &str)]) -> Pty {
    let s = Pty::start(&Opts {
        term: Some("xterm-256color"),
        env,
        ..Opts::default()
    });
    let cwd = s.cwd();
    let t = now();
    s.seed(&[
        (t - 300, &cwd, "echo near-marker"),
        (t - 60, "/elsewhere/far", "echo far-marker"),
        (t - 500, &cwd, "echo ml-1\necho ml-2"),
    ]);
    s
}

/// Ctrl+R, and the first frame.
fn open(s: &mut Pty) {
    s.keys("\x12");
    s.p.exp_string(FRAME_END).unwrap();
}

/// Types in the picker and waits for the redraw.
fn type_in_picker(s: &mut Pty, text: &str) {
    s.keys(text);
    s.p.exp_string(FRAME_END).unwrap();
}

/// Enter in the picker, then Enter in the shell: runs what the picker put on the line.
fn pick_and_run(s: &mut Pty, expect: &str) {
    s.keys("\r");
    s.p.exp_string(PICKER_GONE).unwrap();
    s.keys("\r");
    s.p.exp_string(expect).unwrap();
}

/// Bug caught: the widget fills the wrong command, or ranking by directory does not reach
/// the screen (far-marker is the more recent one).
#[test]
fn ctrl_r_offers_the_nearest_directory_command_first() {
    let mut s = shell(&[]);
    open(&mut s);
    // The picker opens in global mode, where far-marker is newest. Ctrl+R switches to dir.
    type_in_picker(&mut s, "\x12");
    pick_and_run(&mut s, "\r\nnear-marker\r\n");
}

/// Bug caught: the cursor lands at the start (or mid-line) after a pick, so the next
/// keystroke edits the wrong place. Multibyte text in a UTF-8 locale is the hard case.
#[test]
fn the_cursor_ends_up_after_the_picked_command() {
    let mut s = shell(&[("LC_ALL", "en_US.UTF-8")]);
    let cwd = s.cwd();
    s.seed(&[(now() - 10, &cwd, "echo héllo-marker")]);
    open(&mut s);
    s.keys("\r");
    s.p.exp_string(PICKER_GONE).unwrap();
    s.keys("Z\r");
    // rexpect reads bytes as chars, so match the ASCII tail of the multibyte word.
    s.p.exp_string("llo-markerZ\r\n").unwrap();
}

/// Bug caught: the text already on the command line is dropped, or the query does not filter.
#[test]
fn ctrl_r_starts_from_what_you_already_typed() {
    let mut s = shell(&[]);
    s.keys("near-m");
    open(&mut s);
    // Global mode alone would put far-marker first, so near-marker proves the query was seeded.
    pick_and_run(&mut s, "\r\nnear-marker\r\n");
}

/// Bug caught: a multi-line command is cut at the newline on its way through the widget.
#[test]
fn a_multi_line_command_survives_the_widget() {
    let mut s = shell(&[]);
    open(&mut s);
    type_in_picker(&mut s, "ml-1");
    pick_and_run(&mut s, "\r\nml-1\r\nml-2\r\n");
}

/// Bug caught: Esc in the picker wipes or runs what you had typed.
#[test]
fn aborting_leaves_the_command_line_alone() {
    let mut s = shell(&[]);
    s.keys("echo keep-me");
    open(&mut s);
    s.keys("\x1b");
    s.p.exp_string(PICKER_GONE).unwrap();
    s.keys("\r");
    s.p.exp_string("\r\nkeep-me\r\n").unwrap();
}
