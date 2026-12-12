//! Real bash, real binary. Interactive cases run in a pty, because PS0 and PROMPT_COMMAND
//! only fire at a prompt.
//!
//! Each pty case runs twice: once with the bash 5.3 no-fork capture and once with the
//! fork form that bash older than 5.3 uses (KOTOROLOR_NO_FUNSUB). Remote hosts run the
//! second one.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rexpect::session::{PtySession, spawn_command};
use tempfile::TempDir;

mod common;
use common::stored;

const BIN: &str = env!("CARGO_BIN_EXE_kotorolor");
const PROMPT: &str = "READY> ";

fn bash() -> Command {
    let mut cmd = Command::new("bash");
    cmd.env_remove("KOTOROLOR_NO_FUNSUB")
        .env_remove("KOTOROLOR_FILE");
    cmd
}

// ---------------------------------------------------------------- concurrency

/// Bug caught: shells appending at once lose records or splice them together. Single-line
/// records below the stdio buffer (1 KB on macOS) must stay whole. Longer or multi-line
/// records can tear, see the shortcut in shell/kotorolor.bash.
#[test]
fn eight_shells_appending_at_once_keep_every_record_whole() {
    const SHELLS: usize = 8;
    const RUNS: usize = 300;
    for size in [100usize, 800] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("history");
        let script = r#"eval "$("$KTR_BIN" init bash)"
            payload=$(printf '%*s' "$SIZE" '' | tr ' ' "$ID")
            for ((i = 0; i < RUNS; i++)); do __ktr_append "$payload"; done"#
            .replace("RUNS", &RUNS.to_string());
        let children: Vec<_> = (0..SHELLS)
            .map(|n| {
                let cwd = dir.path().join(format!("w{n}"));
                std::fs::create_dir(&cwd).unwrap();
                bash()
                    .args(["-c", &script])
                    .current_dir(cwd)
                    .env("KTR_BIN", BIN)
                    .env("KOTOROLOR_FILE", &file)
                    .env("SIZE", size.to_string())
                    .env("ID", char::from(b'a' + n as u8).to_string())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }

        let records = stored(&file);
        assert_eq!(records.len(), SHELLS * RUNS, "size {size}: records lost");
        for (_, cwd, cmd) in &records {
            let id = cmd.chars().next().unwrap();
            assert_eq!(cmd.len(), size, "size {size}: wrong length, record torn");
            assert!(
                cmd.chars().all(|c| c == id),
                "size {size}: two shells mixed in one record"
            );
            assert!(
                cwd.ends_with(&format!("/w{}", id as u8 - b'a')),
                "size {size}: cwd {cwd} does not match shell {id}"
            );
        }
    }
}

// ----------------------------------------------------------------------- pty

#[derive(Default)]
struct Opts<'a> {
    /// rc lines that run before the integration loads (a prompt tool, HISTCONTROL).
    before: &'a str,
    /// rc lines that run after it.
    after: &'a str,
    hist_control: Option<&'a str>,
    fork: bool,
}

struct Pty {
    p: PtySession,
    home: TempDir,
    file: PathBuf,
}

impl Pty {
    fn start(o: &Opts) -> Pty {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("history");
        let rc = home.path().join("rc");
        std::fs::write(
            &rc,
            format!(
                "PS1='{PROMPT}'\nHISTFILE=\"$HOME/bash_history\"\nHISTCONTROL={}\n{}\neval \"$(\"$KTR_BIN\" init bash)\"\n{}\n",
                o.hist_control.unwrap_or("ignorespace"),
                o.before,
                o.after
            ),
        )
        .unwrap();
        let mut cmd = bash();
        cmd.args(["--noprofile", "--rcfile", rc.to_str().unwrap(), "-i"])
            .current_dir(home.path())
            .env("HOME", home.path())
            .env("TERM", "dumb")
            .env("INPUTRC", "/dev/null")
            .env("KTR_BIN", BIN)
            .env("KOTOROLOR_FILE", &file);
        if o.fork {
            cmd.env("KOTOROLOR_NO_FUNSUB", "1");
        }
        let mut p = spawn_command(cmd, Some(10_000)).unwrap();
        p.exp_string(PROMPT).unwrap();
        Pty { p, home, file }
    }

    /// Sends keys without a newline. rexpect buffers them until flushed.
    fn keys(&mut self, keys: &str) {
        self.p.send(keys).unwrap();
        self.p.flush().unwrap();
    }

    /// Types a line, waits for the next prompt, returns what the shell printed.
    fn run(&mut self, line: &str) -> String {
        self.p.send_line(line).unwrap();
        self.p.exp_string(PROMPT).unwrap()
    }

    fn cmds(&self) -> Vec<String> {
        stored(&self.file).into_iter().map(|r| r.2).collect()
    }

    fn cwd(&self) -> String {
        std::fs::canonicalize(self.home.path())
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }
}

/// Bash ignores SIGTERM at a prompt, so dropping the session would wait out its timeout.
impl Drop for Pty {
    fn drop(&mut self) {
        quit(&mut self.p);
    }
}

fn quit(p: &mut PtySession) {
    let _ = p.send_line("exit");
    let _ = p.exp_eof();
}

fn has_funsub() -> bool {
    let out = bash()
        .args(["-c", "((BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 3))) && echo yes"])
        .output()
        .unwrap();
    out.stdout == b"yes\n"
}

fn both(test: impl Fn(bool)) {
    test(false);
    test(true);
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn records_the_command_with_directory_and_time() {
    both(|fork| {
        let t0 = now();
        let mut s = Pty::start(&Opts {
            fork,
            ..Opts::default()
        });
        s.run("echo one");
        let rows = stored(&s.file);
        assert_eq!(rows.len(), 1, "fork={fork}: {rows:?}");
        let (ts, cwd, cmd) = &rows[0];
        assert_eq!((cwd.as_str(), cmd.as_str()), (s.cwd().as_str(), "echo one"));
        assert!((t0..=now()).contains(ts), "ts {ts} outside the run");
    });
}

/// Bug caught: a space-prefixed command (the "do not record" convention) lands in the
/// file, or its dropped line makes the hook record the previous command a second time.
#[test]
fn ignorespace_command_is_not_recorded_and_the_previous_one_is_not_repeated() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            ..Opts::default()
        });
        s.run("echo one");
        s.run(" echo secret-token");
        s.run("echo two");
        assert_eq!(s.cmds(), ["echo one", "echo two"], "fork={fork}");
    });
}

/// Bug caught: multi-line commands are cut at the first newline, or joined differently
/// from what bash keeps in its history.
#[test]
fn multiline_command_round_trips_with_lithist() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            before: "shopt -s cmdhist lithist",
            ..Opts::default()
        });
        s.p.send_line("if true; then").unwrap();
        s.p.send_line("  echo multi").unwrap();
        s.p.send_line("fi").unwrap();
        s.p.exp_string(PROMPT).unwrap();
        assert_eq!(s.cmds(), ["if true; then\n  echo multi\nfi"], "fork={fork}");
    });
}

/// Bug caught: recording at the end of the command, so a running `ssh host` (or a crash)
/// leaves nothing for the other terminals to find.
#[test]
fn record_exists_while_the_command_still_runs() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            ..Opts::default()
        });
        let start = Instant::now();
        s.p.send_line("sleep 3").unwrap();
        let seen = loop {
            if s.cmds() == ["sleep 3"] {
                break true;
            }
            if start.elapsed() > Duration::from_millis(2500) {
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            seen,
            "fork={fork}: nothing recorded after 2.5s of a 3s command"
        );
        s.p.exp_string(PROMPT).unwrap();
    });
}

/// Bug caught: our hooks replace the prompt tool's PS0 or PROMPT_COMMAND, or run before it
/// and eat the exit status it reads (starship), or hand a clobbered status to a hook that
/// runs after ours.
#[test]
fn existing_ps0_and_prompt_command_keep_working_with_the_right_status() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            before: "PS0='$(echo -n)'\nfoo_precmd() { local rc=$?; echo \"early rc=$rc\" >> \"$HOME/hooks.log\"; return $rc; }\nPROMPT_COMMAND=foo_precmd",
            after: "late_precmd() { echo \"late rc=$?\" >> \"$HOME/hooks.log\"; }\nPROMPT_COMMAND+=$'\\n'late_precmd",
            ..Opts::default()
        });
        s.run("false");
        s.run("echo ok");
        let ps0 = s.run("printf '[%s]\\n' \"$PS0\"");
        assert!(
            ps0.contains("__ktr_ps0") && ps0.contains("echo -n"),
            "fork={fork}: PS0 was {ps0}"
        );
        let log = std::fs::read_to_string(s.home.path().join("hooks.log")).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        // One pair per prompt: startup, false, echo ok, printf.
        let pair = |rc: u8| [format!("early rc={rc}"), format!("late rc={rc}")];
        let want: Vec<String> = [0, 1, 0, 0].into_iter().flat_map(pair).collect();
        assert_eq!(lines, want, "fork={fork}");
        assert_eq!(s.cmds(), ["false", "echo ok", "printf '[%s]\\n' \"$PS0\""]);
    });
}

/// Bug caught: the hook (a function run in the current shell by PS0 on bash 5.3) changes
/// $? or $_ for the command the user types next.
#[test]
fn hooks_do_not_change_status_or_last_argument() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            ..Opts::default()
        });
        s.run("false");
        assert!(s.run("echo rc=$?").contains("rc=1"), "fork={fork}");
        s.run("echo marker");
        assert!(s.run("echo u=$_").contains("u=marker"), "fork={fork}");
    });
}

/// Bug caught: with erasedups bash deletes the older twin, so the history does not grow
/// and the hook thinks bash dropped the line. Also: ignoredups must still drop a repeat.
#[test]
fn erasedups_rerun_is_recorded_and_ignoredups_repeat_is_not() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            hist_control: Some("ignorespace:erasedups"),
            ..Opts::default()
        });
        for line in ["echo a", "echo b", " echo hidden", "echo a"] {
            s.run(line);
        }
        assert_eq!(
            s.cmds(),
            ["echo a", "echo b", "echo a"],
            "erasedups, fork={fork}"
        );

        let mut s = Pty::start(&Opts {
            fork,
            hist_control: Some("ignoredups"),
            ..Opts::default()
        });
        for line in ["echo a", "echo a", "echo b"] {
            s.run(line);
        }
        assert_eq!(s.cmds(), ["echo a", "echo b"], "ignoredups, fork={fork}");
    });
}

/// Bug caught: you recall a command, edit it, move on, then submit a line bash drops
/// (space-prefixed). Readline keeps the edited entry in the history list, so a hook that
/// compares the last entry records text that never ran.
#[test]
fn an_edited_history_entry_that_never_ran_is_not_recorded() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            ..Opts::default()
        });
        s.run("echo a");
        s.keys("\x10"); // Ctrl+P: recall `echo a`
        s.keys("b"); // edit it to `echo ab`
        s.keys("\x0e"); // Ctrl+N: leave it, the edit stays in the history list
        s.run(" true"); // ignorespace: bash drops this line
        assert_eq!(s.cmds(), ["echo a"], "fork={fork}");
    });
}

/// Bug caught: a history file the shell cannot write breaks the prompt, or prints an error
/// after every command. Bash 5.3 remembers it warned. Older bash appends from a subshell,
/// so it cannot, and warns again each time.
#[test]
fn unwritable_history_warns_and_the_shell_keeps_working() {
    both(|fork| {
        let home = tempfile::tempdir().unwrap();
        let dir_as_file = home.path().join("a-directory");
        std::fs::create_dir(&dir_as_file).unwrap();
        let mut s = Pty::start(&Opts {
            fork,
            ..Opts::default()
        });
        s.run(&format!(
            "KOTOROLOR_FILE={dir_as_file:?}; __ktr_file=$KOTOROLOR_FILE"
        ));
        let first = s.run("echo alive");
        assert!(
            first.contains("alive") && first.contains("cannot write"),
            "fork={fork}: {first}"
        );
        let second = s.run("echo still-alive");
        assert!(second.contains("still-alive"), "fork={fork}: {second}");
        let warns_again = fork || !has_funsub();
        assert_eq!(
            second.contains("cannot write"),
            warns_again,
            "fork={fork}: {second}"
        );
    });
}

// ---------------------------------------------------------- old and odd shells

/// Bug caught: init breaks a shell too old for PS0 (macOS ships bash 3.2). It must load
/// silently and leave PS0 and PROMPT_COMMAND alone.
#[test]
fn init_is_harmless_in_a_bash_older_than_4_4() {
    let old = Path::new("/bin/bash");
    let version = Command::new(old)
        .args(["-c", "echo $((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1]))"])
        .output();
    let Some(version) = version
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|v| v.trim().parse::<u32>().ok())
    else {
        return;
    };
    if version >= 404 {
        eprintln!("skipped: /bin/bash is {version}, not older than 4.4");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("history");
    let rc = home.path().join("rc");
    std::fs::write(
        &rc,
        format!("PS1='{PROMPT}'\neval \"$(\"$KTR_BIN\" init bash)\"\n"),
    )
    .unwrap();
    let mut cmd = Command::new(old);
    cmd.args(["--noprofile", "--rcfile", rc.to_str().unwrap(), "-i"])
        .env("HOME", home.path())
        .env("TERM", "dumb")
        .env("KTR_BIN", BIN)
        .env("KOTOROLOR_FILE", &file)
        .env_remove("PROMPT_COMMAND");
    let mut p = spawn_command(cmd, Some(10_000)).unwrap();
    p.exp_string(PROMPT).unwrap();
    p.send_line("echo \"[$PS0][$PROMPT_COMMAND]\"").unwrap();
    let out = p.exp_string(PROMPT).unwrap();
    assert!(
        out.contains("[][]"),
        "hooks were installed in bash {version}: {out}"
    );
    assert!(!file.exists(), "nothing should record in bash {version}");
    quit(&mut p);
}

/// Bug caught: a path with a quote, space or $ in it breaks out of the quoting in the
/// generated script when the shell evals it.
#[test]
fn init_survives_awkward_paths() {
    let data = tempfile::tempdir().unwrap();
    let weird = data.path().join("it's a \"dir\" $HOME");
    let out = Command::new(BIN)
        .args(["init", "bash"])
        .env("XDG_DATA_HOME", &weird)
        .env_remove("KOTOROLOR_FILE")
        .output()
        .unwrap();
    assert!(out.status.success());
    let script = String::from_utf8(out.stdout).unwrap();
    let echoed = bash()
        .args([
            "-c",
            "eval \"$1\"; printf %s \"$__ktr_file\"",
            "bash",
            &script,
        ])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(echoed.stdout).unwrap(),
        format!("{}/kotorolor/history", weird.display())
    );
}
