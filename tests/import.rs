//! Import through the real binary, read back with the real parser.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use kotorolor::record::{self, Record, encode};

fn import(source: &Path, file: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kotorolor"))
        .args([
            "import",
            source.to_str().unwrap(),
            "--file",
            file.to_str().unwrap(),
        ])
        .env_remove("KOTOROLOR_FILE")
        .output()
        .unwrap()
}

fn stored(file: &Path) -> Vec<(i64, String, String)> {
    let bytes = std::fs::read(file).unwrap();
    record::parse(&bytes)
        .iter()
        .map(|r| (r.ts, r.cwd.to_owned(), r.cmd.to_owned()))
        .collect()
}

fn setup(history: &[u8]) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("bash_history");
    std::fs::write(&source, history).unwrap();
    let file = dir.path().join("data/kotorolor/history");
    (dir, source, file)
}

fn row(ts: i64, cmd: &str) -> (i64, String, String) {
    (ts, String::new(), cmd.to_owned())
}

#[test]
fn plain_lines_import_with_ts_zero_and_no_dir() {
    let (_d, source, file) = setup(b"ls\ncd /tmp\n\nls\n");
    assert!(import(&source, &file).status.success());
    assert_eq!(
        stored(&file),
        [row(0, "ls"), row(0, "cd /tmp"), row(0, "ls")]
    );
}

#[test]
fn histtimeformat_lines_give_the_timestamps() {
    let (_d, source, file) = setup(b"#1700000000\necho a\n#1700000100\necho b\nplain\n");
    assert!(import(&source, &file).status.success());
    assert_eq!(
        stored(&file),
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
    let (_d, source, file) = setup(b"ls\nls\nls\n#1700000000\nmake\n");
    import(&source, &file);
    let first = std::fs::read(&file).unwrap();
    let out = import(&source, &file);
    assert!(out.status.success());
    assert_eq!(std::fs::read(&file).unwrap(), first);
    assert_eq!(stored(&file).iter().filter(|r| r.2 == "ls").count(), 3);
    assert!(String::from_utf8_lossy(&out.stdout).contains("imported 0"));
}

/// Bug caught: a rerun after the user typed more commands re-adds the old ones, or skips the new.
#[test]
fn rerun_adds_only_the_new_lines() {
    let (_d, source, file) = setup(b"one\ntwo\n");
    import(&source, &file);
    std::fs::write(&source, b"one\ntwo\nthree\n").unwrap();
    import(&source, &file);
    assert_eq!(
        stored(&file),
        [row(0, "one"), row(0, "two"), row(0, "three")]
    );
}

/// Bug caught: import clobbers (rewrites) the live history instead of appending.
#[test]
fn live_records_stay_and_imports_go_after_them() {
    let (_d, source, file) = setup(b"imported\n");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, encode(1_700_000_000, "/work", "live")).unwrap();
    import(&source, &file);
    let bytes = std::fs::read(&file).unwrap();
    let recs = record::parse(&bytes);
    assert_eq!(
        recs[0],
        Record {
            ts: 1_700_000_000,
            cwd: "/work",
            cmd: "live"
        }
    );
    assert_eq!(
        recs[1],
        Record {
            ts: 0,
            cwd: "",
            cmd: "imported"
        }
    );
}

/// Bug caught: the history (every command and path you typed) is readable by other users.
#[test]
fn new_history_is_private() {
    let (_d, source, file) = setup(b"secret --token x\n");
    import(&source, &file);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
}

#[test]
fn bad_utf8_and_a_missing_source_do_not_crash() {
    let (_d, source, file) = setup(b"echo \xff\xfe ok\nplain\n");
    assert!(import(&source, &file).status.success());
    assert_eq!(stored(&file).len(), 2);
    let out = import(&source.with_file_name("nope"), &file);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("kotorolor:"));
}
