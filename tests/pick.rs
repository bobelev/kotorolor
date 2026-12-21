//! `kotorolor pick` in a real pty, started the way bash's $(...) starts it: stdout is a
//! pipe, stdin, stderr and the controlling terminal are the pty.

use std::num::NonZeroU16;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use rexpect::session::{PtySession, spawn_command};

mod common;
use common::BIN;

/// The picker ends every frame with this (synchronized update end), so waiting for it
/// waits for exactly one redraw.
const FRAME_END: &str = "\x1b[?2026l";

/// Records in two directories. Near /w/a: zebra --stripes (newest of the zebras), the
/// multi-line one, the one with an ESC and a very wide one. /w/b holds zebra --other.
fn history() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("history");
    std::fs::create_dir(&dir).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let wide = format!("echo {} end", "日本語".repeat(30));
    let records = [
        (now - 100, "/w/a", "echo alpha"),
        (now - 200, "/w/a", "zebra --stripes"),
        (now - 300, "/w/b", "zebra --other"),
        (now - 400, "/w/a", "cat <<EOF\nzz line\nEOF"),
        (now - 500, "/w/a", "printf '\x1b[31mred\x1b[0m' # esc"),
        (now - 600, "/w/a", wide.as_str()),
    ];
    let bytes: Vec<u8> = records
        .iter()
        .flat_map(|(ts, cwd, cmd)| kotorolor::record::encode(*ts, cwd, cmd))
        .collect();
    std::fs::write(dir.join("shell"), bytes).unwrap();
    (tmp, dir)
}

/// What a finished run left behind.
struct Done {
    /// Exit status of the picker.
    rc: i32,
    /// What it printed on stdout.
    out: String,
    /// stty -a before and after were the same.
    restored: bool,
    /// Every byte the picker wrote to the terminal, before the shell printed the result.
    bytes: Vec<u8>,
    rows: u16,
    cols: u16,
}

impl Done {
    /// The screen as a terminal shows it once the picker is gone.
    fn screen(&self) -> vt100::Parser {
        let mut term = vt100::Parser::new(
            NonZeroU16::new(self.rows).unwrap(),
            NonZeroU16::new(self.cols).unwrap(),
            1000,
        );
        term.process(&self.bytes);
        term
    }
}

struct Run {
    p: PtySession,
    seen: Vec<u8>,
    rows: u16,
    cols: u16,
}

/// rexpect hands back each byte as a char.
fn as_bytes(s: &str) -> impl Iterator<Item = u8> + '_ {
    s.chars().map(|c| c as u8)
}

impl Run {
    /// Starts the picker after `filler` lines of shell output and a prompt, in a `rows` x
    /// `cols` terminal.
    fn start(dir: &Path, args: &[&str], rows: u16, cols: u16, filler: usize) -> Run {
        Run::launch(dir, args, rows, cols, filler, false)
    }

    /// Like `start`, but the picker runs as a background job of the wrapper, which writes its
    /// pid to a file next to the history directory and reports how it died. The test sends the signal. (The job gets the terminal
    /// back as stdin: a picker with no tty on stdin cannot poll /dev/tty on macOS.)
    fn start_background(dir: &Path, args: &[&str], rows: u16, cols: u16, filler: usize) -> Run {
        Run::launch(dir, args, rows, cols, filler, true)
    }

    fn launch(
        dir: &Path,
        args: &[&str],
        rows: u16,
        cols: u16,
        filler: usize,
        background: bool,
    ) -> Run {
        let run = if background {
            r#"exec 3<&0; "$@" <&3 & pid=$!; echo $pid > "$KTR_PID"; wait $pid 2>/dev/null; rc=$?; out="""#
        } else {
            r#"out=$("$@"); rc=$?"#
        };
        let script = format!(
            r#"stty rows {rows} cols {cols}
            same() {{ stty -a | sed -E 's/ -?pendin//g'; }}
            before=$(same)
            i=0; while [ $i -lt {filler} ]; do echo "filler $i"; i=$((i+1)); done
            printf 'PROMPT$ '
            {run}
            [ "$(same)" = "$before" ] && same=1 || same=0
            printf 'RC=%s SAME=%s HEX=%s\n' "$rc" "$same" "$(printf %s "$out" | od -An -v -tx1 | tr -d ' \n')""#
        );
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script, "sh", BIN, "pick", "--dir"])
            .arg(dir)
            .args(args)
            .env("TERM", "xterm-256color")
            .env("KTR_PID", dir.with_file_name("pid"))
            .env("HOME", "/home/test")
            .env_remove("KOTOROLOR_MODE")
            .env_remove("KOTOROLOR_W_DIR")
            .env_remove("KOTOROLOR_W_RECENCY")
            .env_remove("KOTOROLOR_W_FREQ")
            .env_remove("KOTOROLOR_W_BOUNDARY")
            .env_remove("KOTOROLOR_W_START")
            .env_remove("KOTOROLOR_W_IMPORT_RECENCY")
            .env_remove("KOTOROLOR_MAX_TYPOS");
        let p = spawn_command(cmd, Some(10_000)).unwrap();
        Run {
            p,
            seen: Vec::new(),
            rows,
            cols,
        }
    }

    /// Waits for the next redraw.
    fn frame(&mut self) {
        let before = self.p.exp_string(FRAME_END).unwrap();
        self.seen.extend(as_bytes(&before));
        self.seen.extend(FRAME_END.bytes());
    }

    /// Sends one key (or a burst) and waits for the redraw it causes.
    fn key(&mut self, keys: &str) {
        self.send(keys);
        self.frame();
    }

    fn send(&mut self, keys: &str) {
        self.p.send(keys).unwrap();
        self.p.flush().unwrap();
    }

    fn finish(mut self) -> Done {
        let (before, hit) = self
            .p
            .exp_regex(r"RC=\d+ SAME=\d HEX=[0-9a-f]*\r?\n")
            .unwrap();
        self.seen.extend(as_bytes(&before));
        let field = |name: &str| {
            let tail = &hit[hit.find(name).unwrap() + name.len()..];
            tail.split([' ', '\r', '\n']).next().unwrap().to_owned()
        };
        let hex = field("HEX=");
        let out: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        Done {
            rc: field("RC=").parse().unwrap(),
            out: String::from_utf8(out).unwrap(),
            restored: field("SAME=") == "1",
            bytes: self.seen,
            rows: self.rows,
            cols: self.cols,
        }
    }
}

/// Sends each key and waits for its redraw, then Enter, and returns the result.
fn session(keys: &[&str], cwd: &str) -> Done {
    let (_tmp, dir) = history();
    let mut r = Run::start(&dir, &["--cwd", cwd], 24, 80, 0);
    r.frame();
    for k in keys {
        r.key(k);
    }
    r.send("\r");
    r.finish()
}

/// Bug caught: typing and Enter in one write (a paste, a fast typist, or a script) picks the
/// row of the previous query, because the re-rank waits for the end of the batch.
#[test]
fn typing_and_enter_in_one_write_take_the_new_querys_top_row() {
    let (_tmp, dir) = history();
    let mut r = Run::start(&dir, &["--cwd", "/w/a"], 24, 80, 0);
    r.frame();
    r.send("zebra\r");
    let done = r.finish();
    assert_eq!((done.rc, done.out.as_str()), (0, "zebra --stripes"));
    assert!(done.restored);
}

/// Bug caught: Ctrl+R skips a mode or the cycle does not close, or a mode keeps ranking
/// with the previous mode's rows. From /w/b the nearest zebra is --other, the newest is
/// --stripes, and Here drops everything outside /w/b.
#[test]
fn ctrl_r_cycles_global_dir_here_and_back_to_global() {
    let pick = |ctrl_rs: usize| {
        let mut keys = vec!["zebra"];
        keys.extend(vec!["\x12"; ctrl_rs]);
        keys.push("\r");
        let (_tmp, dir) = history();
        let mut r = Run::start(&dir, &["--cwd", "/w/b"], 24, 80, 0);
        r.frame();
        for k in &keys[..keys.len() - 1] {
            r.key(k);
        }
        r.send("\r");
        r.finish().out
    };
    assert_eq!(pick(0), "zebra --stripes", "global");
    assert_eq!(pick(1), "zebra --other", "dir");
    assert_eq!(pick(2), "zebra --other", "here");
    assert_eq!(pick(3), "zebra --stripes", "global again");
}

/// Bug caught: a key does nothing, moves the wrong way, runs off the list, or edits the
/// query wrongly. Each case picks "zebra" (stripes first, then other) after the keys.
#[test]
fn navigation_and_editing_keys() {
    const DOWN: &str = "\x1b[B";
    const UP: &str = "\x1b[A";
    const STRIPES: &str = "zebra --stripes";
    const OTHER: &str = "zebra --other";
    const LEFT: &str = "\x1b[D";
    let cases: Vec<(&str, &[&str], &str)> = vec![
        ("Down", &["zebra", DOWN], OTHER),
        ("Ctrl-N", &["zebra", "\x0e"], OTHER),
        ("Tab", &["zebra", "\t"], OTHER),
        ("Down then Up", &["zebra", DOWN, UP], STRIPES),
        ("Down then Ctrl-P", &["zebra", DOWN, "\x10"], STRIPES),
        ("Tab then Shift-Tab", &["zebra", "\t", "\x1b[Z"], STRIPES),
        (
            "Down past the end stays on the last",
            &["zebra", DOWN, DOWN, DOWN, DOWN],
            OTHER,
        ),
        ("Up at the top stays on the first", &["zebra", UP], STRIPES),
        (
            "Ctrl-U clears the query",
            &["zebra", "\x15", "alpha"],
            "echo alpha",
        ),
        (
            "Ctrl-W drops the last word",
            &["alpha zebra", "\x17", "\x17", "stripes"],
            STRIPES,
        ),
        ("Backspace", &["zebraX", "\x7f"], STRIPES),
        // Alt keys reach us as ESC + key in one write. Alt-Backspace is ESC DEL: one char
        // would leave "alpha zebr", which matches nothing.
        (
            "Alt-Backspace deletes a word",
            &["alpha zebra", "\x1b\x7f"],
            "echo alpha",
        ),
        (
            "Left inserts at the cursor",
            &["zbra", LEFT, LEFT, LEFT, "e"],
            STRIPES,
        ),
        ("Home and Delete", &["xzebra", "\x1b[H", "\x1b[3~"], STRIPES),
        (
            "Ctrl-A, Alt-F, Ctrl-K",
            &["zebra junk", "\x01", "\x1bf", "\x0b"],
            STRIPES,
        ),
        (
            "Alt-B then Ctrl-U",
            &["junk zebra", "\x1bb", "\x15"],
            STRIPES,
        ),
        (
            "Ctrl-A then Alt-D",
            &["junk zebra", "\x01", "\x1bd"],
            STRIPES,
        ),
        (
            "Ctrl-D deletes under the cursor",
            &["zebrax", LEFT, "\x04"],
            STRIPES,
        ),
        (
            "Ctrl-D on an empty query is not an abort",
            &["\x04", "zebra"],
            STRIPES,
        ),
        (
            "Ctrl-C clears the query and stays",
            &["zebra", "\x03", "alpha"],
            "echo alpha",
        ),
    ];
    for (name, keys, want) in cases {
        let done = session(keys, "/w/a");
        // Ctrl-W twice empties "alpha zebra", so "stripes" is typed afresh.
        assert_eq!((done.rc, done.out.as_str()), (0, want), "{name}");
    }
}

/// Bug caught: Esc, Ctrl-C (on an empty query) or Ctrl-G leaves the terminal raw, exits 0 (the
/// widget would paste an empty command) or prints something. Enter with nothing matching
/// must abort too, and a second Ctrl-C after clearing the query must leave.
#[test]
fn abort_keys_and_enter_on_no_match_exit_1_with_no_output_and_a_restored_terminal() {
    for (name, keys) in [
        ("Esc", vec!["zebra", "\x1b"]),
        ("Ctrl-C on an empty query", vec!["\x03"]),
        ("Ctrl-C twice", vec!["zebra", "\x03", "\x03"]),
        ("Ctrl-G", vec!["zebra", "\x07"]),
        ("Enter, no match", vec!["qqqqzzzz", "\r"]),
    ] {
        let (_tmp, dir) = history();
        let mut r = Run::start(&dir, &["--cwd", "/w/a"], 24, 80, 0);
        r.frame();
        let (last, rest) = keys.split_last().unwrap();
        for k in rest {
            r.key(k);
        }
        r.send(last);
        let done = r.finish();
        assert_eq!(
            (done.rc, done.out.as_str(), done.restored),
            (1, "", true),
            "{name}"
        );
    }
}

/// Bug caught: a multi-line command is cut at its first newline on the way out, or drawn as
/// several rows that tear the area.
#[test]
fn a_multi_line_command_comes_back_whole_and_shows_as_one_row() {
    let (_tmp, dir) = history();
    let mut r = Run::start(&dir, &["--cwd", "/w/a"], 24, 80, 0);
    r.frame();
    r.key("zz line");
    let shown = String::from_utf8_lossy(&r.seen).into_owned();
    assert!(shown.contains("cat <<EOF↵zz line↵EOF"), "{shown:?}");
    r.send("\r");
    let done = r.finish();
    assert_eq!(done.out, "cat <<EOF\nzz line\nEOF");
}

/// Bug caught: an ESC (or other control byte) in a command reaches the terminal and
/// restyles it, or is lost on the way back (fzf --ansi used to strip it from the pick).
#[test]
fn an_escape_in_a_command_never_reaches_the_screen_and_comes_back_untouched() {
    let (_tmp, dir) = history();
    let mut r = Run::start(&dir, &["--cwd", "/w/a"], 24, 80, 0);
    r.frame();
    r.key("# esc");
    assert!(!String::from_utf8_lossy(&r.seen).contains("\x1b[31mred"));
    r.send("\r");
    let done = r.finish();
    assert_eq!(done.out, "printf '\x1b[31mred\x1b[0m' # esc");
}

/// Bug caught: a row wider than the terminal (narrow window, wide characters) wraps and
/// tears the area.
#[test]
fn no_row_wraps_in_a_narrow_terminal_or_with_wide_characters() {
    for cols in [20u16, 37, 60, 120] {
        let (_tmp, dir) = history();
        let mut r = Run::start(&dir, &["--cwd", "/w/a", "--query", "e"], 30, cols, 0);
        r.frame();
        let mut term = vt100::Parser::new(
            NonZeroU16::new(30).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            0,
        );
        term.process(&r.seen);
        let wrapped: Vec<u16> = (0..30)
            .filter(|&row| term.screen().row_wrapped(row))
            .collect();
        assert!(
            wrapped.is_empty(),
            "{cols} columns, wrapped rows {wrapped:?}"
        );
        r.send("\x1b");
        r.finish();
    }
}

/// A 24x80 screen with the prompt on its last row: the picker's 10 row area had to scroll the
/// screen by 9. What must be left: the last 14 filler lines above the area, nothing in
/// it, the cursor on its top row and shown, and stty as before.
const ROWS: u16 = 24;
const COLS: u16 = 80;
const FILLER: usize = 23;

fn assert_terminal_back(done: &Done) {
    assert!(done.restored, "stty -a differs after the picker");
    let term = done.screen();
    let screen = term.screen();
    let area_top = ROWS - 10;
    let shown: Vec<String> = screen.rows(0, COLS).collect();
    let above: Vec<String> = (FILLER - area_top as usize..FILLER)
        .map(|i| format!("filler {i}"))
        .collect();
    assert_eq!(shown[..area_top as usize], above[..]);
    assert!(
        shown[area_top as usize..].iter().all(|l| l.is_empty()),
        "area not wiped: {:?}",
        &shown[area_top as usize..]
    );
    assert_eq!(screen.cursor_position(), (area_top, 0));
    assert!(!screen.hide_cursor(), "cursor left hidden");
}

/// Bug caught: the picker leaves raw mode on, the cursor hidden, rows of its list on the
/// screen, or the shell output above it scrolled or eaten. Started on the last row of a
/// full screen, so the area has to scroll the screen to make room.
#[test]
fn the_terminal_is_restored_and_the_area_wiped_at_the_bottom_of_a_full_screen() {
    let (_tmp, dir) = history();
    let mut r = Run::start(&dir, &["--cwd", "/w/a"], ROWS, COLS, FILLER);
    r.frame();
    r.key("zebra");
    r.send("\x1b");
    assert_terminal_back(&r.finish());
}

/// Bug caught: a kill, a closing window or `kill -INT` ends the picker with the terminal
/// still raw, the cursor hidden and its list on the screen. The process must still die by
/// the signal, so the shell sees 128 + n.
#[test]
fn a_signal_restores_the_terminal_before_the_picker_dies() {
    for (name, flag, signo) in [
        ("SIGTERM", "-TERM", 15),
        ("SIGHUP", "-HUP", 1),
        ("SIGINT", "-INT", 2),
    ] {
        let (_tmp, dir) = history();
        let mut r = Run::start_background(&dir, &["--cwd", "/w/a"], ROWS, COLS, FILLER);
        r.frame();
        r.key("zebra");
        let pid = std::fs::read_to_string(dir.with_file_name("pid")).unwrap();
        let sent = Command::new("kill")
            .args([flag, pid.trim()])
            .status()
            .unwrap();
        assert!(sent.success(), "{name}: kill failed");
        let done = r.finish();
        assert_eq!(done.rc, 128 + signo, "{name}: exit status");
        assert_terminal_back(&done);
    }
}

/// Bug caught: the terminal cursor sits at the char count instead of the display column, so
/// editing a query with wide characters looks off by the width of each one.
#[test]
fn the_terminal_cursor_follows_the_text_cursor_in_display_columns() {
    let (_tmp, dir) = history();
    let mut r = Run::start(&dir, &["--cwd", "/w/a", "--query", "日本語"], 24, 80, 0);
    r.frame();
    r.key("\x1b[D");
    let mut term = vt100::Parser::new(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        0,
    );
    term.process(&r.seen);
    // "global> " is 8 columns, then two wide characters before the cursor.
    assert_eq!(term.screen().cursor_position(), (0, 12));
    r.send("\x1b");
    r.finish();
}

/// Bug caught: a first run, before any command was recorded, errors out instead of showing
/// an empty list.
#[test]
fn a_missing_history_directory_is_an_empty_list() {
    let tmp = tempfile::tempdir().unwrap();
    let mut r = Run::start(&tmp.path().join("none"), &[], 24, 80, 0);
    r.frame();
    r.key("x");
    r.send("\r");
    let done = r.finish();
    assert_eq!((done.rc, done.out.as_str(), done.restored), (1, "", true));
}
