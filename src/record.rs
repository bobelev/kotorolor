//! A history file is an append-only stream of records:
//!
//! ```text
//! <unix_ts> TAB <cwd> TAB <command> NUL
//! ```
//!
//! The history is a directory. shell/kotorolor.bash appends records with one printf to a
//! file of its own (one per shell), and `import` writes its own file too, so no two
//! writers share a file. A shell may be mid-record while a reader reads, so each file can
//! end in a half written record.

use std::fs;
use std::path::{Path, PathBuf};
use std::{env, io};

/// One command, borrowed from the file bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Record<'a> {
    /// Unix seconds. 0 means imported without a timestamp (oldest).
    pub ts: i64,
    /// Directory the command ran in. Empty means unknown (imported).
    pub cwd: &'a str,
    pub cmd: &'a str,
}

/// Parses every complete record. Skips malformed ones and the unterminated tail.
pub fn parse(bytes: &[u8]) -> Vec<Record<'_>> {
    let mut segments = bytes.split(|&b| b == 0);
    // The last segment has no NUL after it: a writer is mid-record (or died). Not ours yet.
    segments.next_back();
    segments.filter_map(parse_one).collect()
}

fn parse_one(segment: &[u8]) -> Option<Record<'_>> {
    // shortcut: a cwd that contains a tab splits wrong, so its record lands in the wrong
    // fields. Tabs in directory names are rare enough, escape them if one shows up.
    let mut fields = segment.splitn(3, |&b| b == b'\t');
    let ts = std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
    let cwd = std::str::from_utf8(fields.next()?).ok()?;
    let cmd = std::str::from_utf8(fields.next()?).ok()?;
    // shortcut: a command that is not UTF-8 is dropped, not lossily decoded.
    (!cmd.is_empty()).then_some(Record { ts, cwd, cmd })
}

pub fn encode(ts: i64, cwd: &str, cmd: &str) -> Vec<u8> {
    format!("{ts}\t{cwd}\t{cmd}\0").into_bytes()
}

/// $XDG_DATA_HOME/kotorolor, else ~/.local/share/kotorolor.
pub fn default_path() -> io::Result<PathBuf> {
    let data_home = match env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = env::var_os("HOME").filter(|v| !v.is_empty());
            let home = home.ok_or_else(|| io::Error::other("HOME is not set, pass --dir"))?;
            PathBuf::from(home).join(".local/share")
        }
    };
    Ok(data_home.join("kotorolor"))
}

/// Every regular file in the history directory, name order, as one byte stream. A missing
/// directory is an empty history (nothing recorded yet), not an error.
///
/// Each file is cut after its last NUL: the rest is a record its shell is still writing,
/// and glued to the next file's first record it would make one bogus command.
///
/// shortcut: one file per shell start, none ever removed, and every search reads them all.
/// Measured on macOS (release build, warm cache): 2000 small files read in 30 ms, against
/// 0.13 ms for the same 2.9 MB in one file. That is 15 us a file, mostly open() and close().
/// Compact old files into one when search gets slow.
pub fn read(dir: &Path) -> io::Result<Vec<u8>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            files.push(entry.path());
        }
    }
    // read_dir order is arbitrary, and ties in rank() break by position.
    files.sort_unstable();
    let mut all = Vec::new();
    for path in files {
        let mut bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            // Removed between listing and reading, say by a future compaction.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        bytes.truncate(bytes.iter().rposition(|&b| b == 0).map_or(0, |i| i + 1));
        all.extend_from_slice(&bytes);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmds(bytes: &[u8]) -> Vec<&str> {
        parse(bytes).iter().map(|r| r.cmd).collect()
    }

    /// Bug caught: splitting on every tab or newline would cut multi-line, tabbed or
    /// non-ASCII commands short.
    #[test]
    fn commands_keep_tabs_newlines_and_unicode() {
        let cmd = "echo 'a\tb'\nprintf 'é 日本 🦀\\n'\n\tindented";
        let bytes = encode(1_700_000_000, "/tmp/d", cmd);
        assert_eq!(
            parse(&bytes),
            vec![Record {
                ts: 1_700_000_000,
                cwd: "/tmp/d",
                cmd
            }]
        );
    }

    /// Bug caught: reading a record while a shell is still writing it would surface a
    /// truncated command (or panic) and show it in search.
    #[test]
    fn unterminated_tail_is_ignored() {
        let mut bytes = encode(1, "/a", "whole");
        bytes.extend_from_slice(b"2\t/a\thalf writ");
        assert_eq!(cmds(&bytes), ["whole"]);
        assert!(parse(b"").is_empty());
        assert!(parse(b"no nul at all").is_empty());
    }

    /// Bug caught: one bad record (crash, bad UTF-8, hand edit) must not hide the rest.
    #[test]
    fn malformed_records_are_skipped_and_neighbours_survive() {
        let mut bytes = encode(1, "/a", "first");
        bytes.extend_from_slice(b"no tabs here\0");
        bytes.extend_from_slice(b"notanumber\t/a\tbad ts\0");
        bytes.extend_from_slice(b"3\t/a\tbad \xff\xfe utf8\0");
        bytes.extend_from_slice(b"4\t/a\t\0");
        bytes.extend_from_slice(b"5\t/only-two-fields\0");
        bytes.extend_from_slice(&encode(6, "/a", "last"));
        assert_eq!(cmds(&bytes), ["first", "last"]);
    }

    /// Bug caught: a shell is mid-record in its file while we read. Glued onto the next
    /// file's first record, that fragment would show up as one bogus command. A stray
    /// directory must not fail the whole read either.
    #[test]
    fn read_cuts_each_file_after_its_last_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = encode(1, "/a", "a-whole");
        a.extend_from_slice(b"2\t/a\ta-half wri");
        std::fs::write(dir.path().join("a"), a).unwrap();
        std::fs::write(dir.path().join("b"), encode(3, "/b", "b-whole")).unwrap();
        std::fs::write(dir.path().join("c"), b"4\t/c\tno nul at all").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        assert_eq!(cmds(&read(dir.path()).unwrap()), ["a-whole", "b-whole"]);
    }
}
