#![allow(dead_code)] // each test binary uses a different part

use std::path::{Path, PathBuf};
use std::process::Command;

use kotorolor::record;
use rexpect::session::{PtySession, spawn_command};
use tempfile::TempDir;

pub const BIN: &str = env!("CARGO_BIN_EXE_kotorolor");
pub const PROMPT: &str = "READY> ";

/// (ts, cwd, command) of every record in the history directory, read with the real reader
/// and parser.
pub fn stored(dir: &Path) -> Vec<(i64, String, String)> {
    let bytes = record::read(dir).unwrap();
    record::parse(&bytes)
        .iter()
        .map(|r| (r.ts, r.cwd.to_owned(), r.cmd.to_owned()))
        .collect()
}

/// The bash on PATH, with none of the user's kotorolor settings.
pub fn bash() -> Command {
    let mut cmd = Command::new("bash");
    cmd.env_remove("KOTOROLOR_NO_FUNSUB")
        .env_remove("KOTOROLOR_DIR");
    cmd
}

#[derive(Default)]
pub struct Opts<'a> {
    /// rc lines that run before the integration loads (a prompt tool, HISTCONTROL).
    pub before: &'a str,
    /// rc lines that run after it.
    pub after: &'a str,
    pub hist_control: Option<&'a str>,
    pub fork: bool,
    /// The picker needs a real terminal type. Plain readline output is simpler with "dumb".
    pub term: Option<&'a str>,
    /// Extra environment for the shell.
    pub env: &'a [(&'a str, &'a str)],
}

pub struct Pty {
    pub p: PtySession,
    pub home: TempDir,
    /// The history directory. The shell writes its own file in it.
    pub dir: PathBuf,
}

impl Pty {
    pub fn start(o: &Opts) -> Pty {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("history");
        // As after the first start: the empty-PATH test has no mkdir to make it.
        std::fs::create_dir(&dir).unwrap();
        let rc = home.path().join("rc");
        std::fs::write(
            &rc,
            format!(
                "PS1='{PROMPT}'\nstty rows 40 cols 120\nHISTFILE=\"$HOME/bash_history\"\nHISTCONTROL={}\n{}\neval \"$(\"$KTR_BIN\" init bash)\"\n{}\n",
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
            .env("TERM", o.term.unwrap_or("dumb"))
            .env("INPUTRC", "/dev/null")
            .env("KTR_BIN", BIN)
            .env("KOTOROLOR_DIR", &dir);
        cmd.envs(o.env.iter().copied());
        if o.fork {
            cmd.env("KOTOROLOR_NO_FUNSUB", "1");
        }
        let mut p = spawn_command(cmd, Some(10_000)).unwrap();
        p.exp_string(PROMPT).unwrap();
        Pty { p, home, dir }
    }

    /// Sends keys without a newline. rexpect buffers them until flushed.
    pub fn keys(&mut self, keys: &str) {
        self.p.send(keys).unwrap();
        self.p.flush().unwrap();
    }

    /// Types a line, waits for the next prompt, returns what the shell printed.
    pub fn run(&mut self, line: &str) -> String {
        self.p.send_line(line).unwrap();
        self.p.exp_string(PROMPT).unwrap()
    }

    /// Appends records the way another shell would, to a file of its own.
    pub fn seed(&self, records: &[(i64, &str, &str)]) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir.join("seed"))
            .unwrap();
        for (ts, cwd, cmd) in records {
            file.write_all(&record::encode(*ts, cwd, cmd)).unwrap();
        }
    }

    pub fn cmds(&self) -> Vec<String> {
        stored(&self.dir).into_iter().map(|r| r.2).collect()
    }

    pub fn cwd(&self) -> String {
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

pub fn quit(p: &mut PtySession) {
    let _ = p.send_line("exit");
    let _ = p.exp_eof();
}

pub fn both(test: impl Fn(bool)) {
    test(false);
    test(true);
}

/// True when this bash can capture without a fork (5.3 and newer).
pub fn has_funsub() -> bool {
    let out = bash()
        .args(["-c", "((BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 3))) && echo yes"])
        .output()
        .unwrap();
    out.stdout == b"yes\n"
}
