//! Real bash, real binary. Interactive cases run in a pty, because PS0 and PROMPT_COMMAND
//! only fire at a prompt.
//!
//! Each pty case runs twice: once with the bash 5.3 no-fork capture and once with the
//! fork form that bash older than 5.3 uses (KOTOROLOR_NO_FUNSUB). Remote hosts run the
//! second one.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rexpect::session::spawn_command;

mod common;
use common::{BIN, Opts, PROMPT, Pty, bash, both, has_funsub, quit, stored};

// ---------------------------------------------------------------- concurrency

/// Bug caught: shells appending at once tear or splice records. Bash's printf writes once
/// per newline and once per stdio buffer, so a multi-line or long record is not one write.
#[test]
fn eight_shells_appending_at_once_keep_every_record_whole() {
    const SHELLS: usize = 8;
    const RUNS: usize = 300;
    // (width, lines): a short line, a record past any stdio buffer, and a multi-line one
    // (219 bytes, 10 newlines) that tore 80% of the time on macOS.
    let mut torn = Vec::new();
    for (width, lines) in [(100usize, 1usize), (5000, 1), (19, 11)] {
        let dir = tempfile::tempdir().unwrap();
        let history = dir.path().join("history");
        std::fs::create_dir(&history).unwrap();
        let script = r#"eval "$("$KTR_BIN" init bash)"
            line=$(printf '%*s' "$WIDTH" '' | tr ' ' "$ID")
            payload=$line
            for ((l = 1; l < NLINES; l++)); do payload+=$'\n'$line; done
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
                    .env("KOTOROLOR_DIR", &history)
                    .env("WIDTH", width.to_string())
                    .env("NLINES", lines.to_string())
                    .env("ID", char::from(b'a' + n as u8).to_string())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }

        let records = stored(&history);
        let whole = |cwd: &str, cmd: &str| {
            let id = cmd.chars().next().unwrap();
            let line = id.to_string().repeat(width);
            cwd.ends_with(&format!("/w{}", id as u8 - b'a'))
                && cmd.split('\n').count() == lines
                && cmd.split('\n').all(|l| l == line)
        };
        let intact = records
            .iter()
            .filter(|(_, cwd, cmd)| whole(cwd, cmd))
            .count();
        if (records.len(), intact) != (SHELLS * RUNS, SHELLS * RUNS) {
            torn.push(format!(
                "{lines} lines of {width}: {} records parsed, {intact} intact, {} written",
                records.len(),
                SHELLS * RUNS
            ));
        }
    }
    assert!(torn.is_empty(), "torn records:\n{}", torn.join("\n"));
}

// ----------------------------------------------------------------------- pty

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
        let rows = stored(&s.dir);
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
        s.run(&format!("__ktr_file={dir_as_file:?}"));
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

/// Bugs caught: the history (every command and path you typed) is readable by other users,
/// because the directory or the shell's file came up with a loose mode under the usual umask
/// 022, or in a directory that already existed with 0755. And: every shell start leaves an
/// empty file behind, even a shell that never ran a command, so the files pile up and every
/// Ctrl+R pays to open them.
#[test]
fn a_shell_file_appears_with_its_first_command_and_stays_private() {
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let files = |d: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect()
    };
    both(|fork| {
        let fresh = tempfile::tempdir().unwrap();
        let new_dir = fresh.path().join("a/b/kotorolor");
        let open_dir = fresh.path().join("open");
        std::fs::create_dir(&open_dir).unwrap();
        std::fs::set_permissions(&open_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        for (dir, dir_mode) in [(&new_dir, 0o700), (&open_dir, 0o755)] {
            let mut s = Pty::start(&Opts {
                fork,
                before: "umask 022",
                env: &[("KOTOROLOR_DIR", dir.to_str().unwrap())],
                ..Opts::default()
            });
            assert_eq!(mode(dir), dir_mode, "fork={fork}");
            assert_eq!(
                files(dir),
                Vec::<PathBuf>::new(),
                "no command yet, no file: fork={fork}"
            );
            s.run("echo first");
            let made = files(dir);
            assert_eq!(made.len(), 1, "one file per shell: {made:?} fork={fork}");
            assert_eq!(mode(&made[0]), 0o600, "fork={fork}");
            assert_eq!(
                s.run("umask").trim(),
                "0022",
                "our umask must not leak: fork={fork}"
            );
        }
    });
}

// ---------------------------------------------------------- old and odd shells

/// Bug caught: the hot path runs an external command (slow, and it breaks on a PATH
/// without coreutils), or the Ctrl+R widget needs one to bind.
#[test]
fn recording_and_the_ctrl_r_widget_need_no_external_command() {
    both(|fork| {
        let mut s = Pty::start(&Opts {
            fork,
            before: "PATH=$HOME/empty-bin",
            ..Opts::default()
        });
        s.run("echo no-path");
        assert_eq!(s.cmds(), ["echo no-path"], "fork={fork}");
        let bound = s.run("bind -X");
        assert!(
            bound.contains("__ktr_widget"),
            "fork={fork}: Ctrl+R is not bound to the picker: {bound}"
        );
    });
}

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
    let dir = home.path().join("history");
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
        .env("KOTOROLOR_DIR", &dir)
        .env_remove("PROMPT_COMMAND");
    let mut p = spawn_command(cmd, Some(10_000)).unwrap();
    p.exp_string(PROMPT).unwrap();
    p.send_line("echo \"[$PS0][$PROMPT_COMMAND]\"").unwrap();
    let out = p.exp_string(PROMPT).unwrap();
    assert!(
        out.contains("[][]"),
        "hooks were installed in bash {version}: {out}"
    );
    assert!(!dir.exists(), "nothing should record in bash {version}");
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
        .env_remove("KOTOROLOR_DIR")
        .output()
        .unwrap();
    assert!(out.status.success());
    let script = String::from_utf8(out.stdout).unwrap();
    let echoed = bash()
        .args([
            "-c",
            "eval \"$1\"; printf %s \"$__ktr_dir\"",
            "bash",
            &script,
        ])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(echoed.stdout).unwrap(),
        format!("{}/kotorolor", weird.display())
    );
}
