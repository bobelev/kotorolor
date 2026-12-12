//! `kotorolor import`: copy a bash history file into ours, as a file of its own in the history
//! directory. Running it twice adds nothing.

use std::collections::HashMap;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use clap::Args;

use crate::record::{self, Record};

#[derive(Debug, Args)]
pub struct ImportArgs {
    /// Bash history file [default: ~/.bash_history]
    pub path: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Imported {
    pub added: usize,
    pub already_there: usize,
}

/// "#1700000000" lines are what bash writes before each command when HISTTIMEFORMAT is
/// set. A comment you typed yourself, like "#42", has too few digits to pass.
fn timestamp_line(line: &str) -> Option<i64> {
    let digits = line.strip_prefix('#')?;
    (digits.len() >= 9 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())?
}

/// (ts, command) pairs in file order. ts is 0 when the line has no timestamp.
///
/// shortcut: every line is its own command. A multi-line command saved with lithist comes
/// in as several. Join them only if real multi-line history shows up in an import.
pub fn parse_history(text: &str) -> Vec<(i64, &str)> {
    let mut found = Vec::new();
    let mut ts = None;
    for line in text.lines() {
        if let Some(t) = timestamp_line(line) {
            ts = Some(t);
        } else if !line.trim().is_empty() {
            found.push((ts.take().unwrap_or(0), line));
        }
    }
    found
}

/// Appends what the history does not hold yet (in any of its files). Counts duplicates, so ten `ls` lines
/// import as ten records once, and a rerun (or a rerun after a crash half way) adds the
/// difference only.
pub fn run(args: &ImportArgs, dir: &Path) -> io::Result<Imported> {
    let source = match &args.path {
        Some(path) => path.clone(),
        None => {
            let home = std::env::var_os("HOME")
                .ok_or_else(|| io::Error::other("HOME is not set, pass a path"))?;
            PathBuf::from(home).join(".bash_history")
        }
    };
    // shortcut: bytes that are not UTF-8 turn into U+FFFD instead of being kept.
    let text = String::from_utf8_lossy(&std::fs::read(&source)?).into_owned();

    let existing = record::read(dir)?;
    let mut unclaimed: HashMap<Record, usize> = HashMap::new();
    for r in record::parse(&existing) {
        *unclaimed.entry(r).or_default() += 1;
    }

    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut out = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join("import"))?;
    let mut result = Imported {
        added: 0,
        already_there: 0,
    };
    for (ts, cmd) in parse_history(&text) {
        let key = Record { ts, cwd: "", cmd };
        match unclaimed.get_mut(&key) {
            Some(n) if *n > 0 => {
                *n -= 1;
                result.already_there += 1;
            }
            _ => {
                // One write per record, so a kill mid-import leaves whole records and at most a cut tail.
                out.write_all(&record::encode(ts, "", cmd))?;
                result.added += 1;
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_apply_to_the_next_command_only() {
        let text = "plain one\n#1700000000\nstamped\nplain two\n\n#1700000500\n#1700000600\nlast\n";
        assert_eq!(
            parse_history(text),
            [
                (0, "plain one"),
                (1_700_000_000, "stamped"),
                (0, "plain two"),
                (1_700_000_600, "last")
            ]
        );
    }

    /// Bug caught: a comment the user typed is eaten as a timestamp and its command loses its time.
    #[test]
    fn typed_comments_are_commands() {
        assert_eq!(
            parse_history("#42\n#!/bin/sh\n# note\n"),
            [(0, "#42"), (0, "#!/bin/sh"), (0, "# note")]
        );
    }
}
