//! The history file is an append-only stream of records:
//!
//! ```text
//! <unix_ts> TAB <cwd> TAB <command> NUL
//! ```
//!
//! shell/kotorolor.bash appends them with one printf. Many shells write the
//! same file, so readers must survive a record that is half written or torn.

use std::path::PathBuf;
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

/// $XDG_DATA_HOME/kotorolor/history, else ~/.local/share/kotorolor/history.
pub fn default_path() -> io::Result<PathBuf> {
    let data_home = match env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = env::var_os("HOME").filter(|v| !v.is_empty());
            let home = home.ok_or_else(|| io::Error::other("HOME is not set, pass --file"))?;
            PathBuf::from(home).join(".local/share")
        }
    };
    Ok(data_home.join("kotorolor/history"))
}

/// A missing file is an empty history (nothing recorded yet), not an error.
pub fn read(path: &std::path::Path) -> io::Result<Vec<u8>> {
    match std::fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other,
    }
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

    /// Bug caught: two shells writing at once can tear a record (writer A's head, writer
    /// B's whole record, writer A's tail). The torn junk may show up, but every record
    /// after it must still parse.
    #[test]
    fn torn_write_does_not_poison_later_records() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"10\t/a\tA-head ");
        bytes.extend_from_slice(&encode(11, "/b", "B-whole"));
        bytes.extend_from_slice(b"A-tail\0");
        bytes.extend_from_slice(&encode(12, "/c", "after"));
        let found = cmds(&bytes);
        assert_eq!(found.last(), Some(&"after"));
        assert!(
            !found.contains(&"A-tail"),
            "a fragment without fields is not a record"
        );
    }
}
