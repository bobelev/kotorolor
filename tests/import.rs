//! Import through the real binary, read back with the real parser.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use kotorolor::record::{self, Record, encode};

mod common;
use common::stored;

fn import(source: &Path, dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kotorolor"))
        .args([
            "import",
            source.to_str().unwrap(),
            "--dir",
            dir.to_str().unwrap(),
        ])
        .env_remove("KOTOROLOR_DIR")
        .output()
        .unwrap()
}

fn setup(history: &[u8]) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("bash_history");
    std::fs::write(&source, history).unwrap();
    let history = dir.path().join("data/kotorolor");
    (dir, source, history)
}

fn row(ts: i64, cmd: &str) -> (i64, String, String) {
    (ts, String::new(), cmd.to_owned())
}

#[test]
fn plain_lines_import_with_ts_zero_and_no_dir() {
    let (_d, source, dir) = setup(b"ls\ncd /tmp\n\nls\n");
    assert!(import(&source, &dir).status.success());
    assert_eq!(
        stored(&dir),
        [row(0, "ls"), row(0, "cd /tmp"), row(0, "ls")]
    );
}

#[test]
fn histtimeformat_lines_give_the_timestamps() {
    let (_d, source, dir) = setup(b"#1700000000\necho a\n#1700000100\necho b\nplain\n");
    assert!(import(&source, &dir).status.success());
    assert_eq!(
        stored(&dir),
        [
            row(1_700_000_000, "echo a"),
            row(1_700_000_100, "echo b"),
            row(0, "plain")
        ]
    );
}

/// Bug caught: a rerun doubles the history, or collapses ten `ls` into one (frequency lost).
#[test]
fn rerun_adds_nothing_and_keeps_duplicates() {
    let (_d, source, dir) = setup(b"ls\nls\nls\n#1700000000\nmake\n");
    import(&source, &dir);
    let first = std::fs::read(dir.join("import")).unwrap();
    let out = import(&source, &dir);
    assert!(out.status.success());
    assert_eq!(std::fs::read(dir.join("import")).unwrap(), first);
    assert_eq!(stored(&dir).iter().filter(|r| r.2 == "ls").count(), 3);
    assert!(String::from_utf8_lossy(&out.stdout).contains("imported 0"));
}

/// Bug caught: a rerun after the user typed more commands re-adds the old ones, or skips the new.
#[test]
fn rerun_adds_only_the_new_lines() {
    let (_d, source, dir) = setup(b"one\ntwo\n");
    import(&source, &dir);
    std::fs::write(&source, b"one\ntwo\nthree\n").unwrap();
    import(&source, &dir);
    assert_eq!(
        stored(&dir),
        [row(0, "one"), row(0, "two"), row(0, "three")]
    );
}

/// Bug caught: import counts only its own file, so records another file holds (an older
/// import, a compacted history) come in a second time.
#[test]
fn import_counts_records_held_by_other_files() {
    let (_d, source, dir) = setup(b"one\ntwo\n");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("elsewhere"), encode(0, "", "one")).unwrap();
    import(&source, &dir);
    let mut got = stored(&dir);
    got.sort();
    assert_eq!(got, [row(0, "one"), row(0, "two")]);
}

/// Bug caught: import clobbers (rewrites) the live history instead of adding a file.
#[test]
fn live_records_stay_untouched() {
    let (_d, source, dir) = setup(b"imported\n");
    std::fs::create_dir_all(&dir).unwrap();
    let live = encode(1_700_000_000, "/work", "live");
    std::fs::write(dir.join("live"), &live).unwrap();
    import(&source, &dir);
    assert_eq!(std::fs::read(dir.join("live")).unwrap(), live);
    let bytes = record::read(&dir).unwrap();
    let recs = record::parse(&bytes);
    for want in [
        Record {
            ts: 1_700_000_000,
            cwd: "/work",
            cmd: "live",
        },
        Record {
            ts: 0,
            cwd: "",
            cmd: "imported",
        },
    ] {
        assert!(recs.contains(&want), "{want:?} missing from {recs:?}");
    }
}

/// Bug caught: the history (every command and path you typed) is readable by other users.
#[test]
fn new_history_is_private() {
    let (_d, source, dir) = setup(b"secret --token x\n");
    import(&source, &dir);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir.join("import")), 0o600);
    assert_eq!(mode(&dir), 0o700);
}

#[test]
fn bad_utf8_and_a_missing_source_do_not_crash() {
    let (_d, source, dir) = setup(b"echo \xff\xfe ok\nplain\n");
    assert!(import(&source, &dir).status.success());
    assert_eq!(stored(&dir).len(), 2);
    let out = import(&source.with_file_name("nope"), &dir);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("kotorolor:"));
}
