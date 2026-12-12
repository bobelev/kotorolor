//! The real binary, a real history directory. Every knob is checked by its observable effect.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use kotorolor::record::encode;
use tempfile::TempDir;

const CWD: &str = "/work/proj/mod-a";
const KNOBS: [&str; 7] = [
    "KOTOROLOR_MODE",
    "KOTOROLOR_W_DIR",
    "KOTOROLOR_W_RECENCY",
    "KOTOROLOR_W_FREQ",
    "KOTOROLOR_MAX_TYPOS",
    "KOTOROLOR_DIR",
    "KOTOROLOR_LIMIT",
];

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A history directory holding one file of these records.
fn history(records: &[(i64, &str, &str)]) -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("history");
    std::fs::create_dir(&dir).unwrap();
    let bytes: Vec<u8> = records
        .iter()
        .flat_map(|(ts, cwd, cmd)| encode(*ts, cwd, cmd))
        .collect();
    std::fs::write(dir.join("shell"), bytes).unwrap();
    (tmp, dir)
}

fn kotorolor(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kotorolor"));
    cmd.args(args).env("HOME", "/home/test");
    for knob in KNOBS {
        cmd.env_remove(knob);
    }
    cmd.envs(env.iter().copied()).output().unwrap()
}

fn plain(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Vec<String> {
    let dir = dir.to_str().unwrap();
    let mut all = vec!["search", "--plain", "--cwd", CWD, "--dir", dir];
    all.extend_from_slice(args);
    let out = kotorolor(&all, env);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// near-old wins on directory, far-fresh on recency, far-frequent on frequency.
fn three_way() -> (TempDir, PathBuf) {
    let t = now();
    let mut records = vec![
        (t - 200 * 86_400, CWD, "near-old"),
        (t - 10, "/elsewhere", "far-fresh"),
    ];
    records.extend((0..60).map(|i| (t - 100 * 86_400 + i, "/elsewhere", "far-frequent")));
    history(&records)
}

/// Bug caught: a knob whose flag or env var is misnamed or never reaches the ranking.
/// Each case must change the first result, through the flag and through the env var.
#[test]
fn every_knob_changes_the_ranking_by_flag_and_by_env() {
    let (_tmp, dir) = three_way();
    let first = |args: &[&str], env: &[(&str, &str)]| plain(&dir, args, env).into_iter().next();
    assert_eq!(
        first(&[], &[]).as_deref(),
        Some("near-old"),
        "baseline: Dir mode, directory wins"
    );

    let cases: [(&[&str], (&str, &str), &str); 5] = [
        (
            &["--mode", "global"],
            ("KOTOROLOR_MODE", "global"),
            "far-fresh",
        ),
        (&["--w-dir", "0"], ("KOTOROLOR_W_DIR", "0"), "far-fresh"),
        (
            &["--w-recency", "5"],
            ("KOTOROLOR_W_RECENCY", "5"),
            "far-fresh",
        ),
        (
            &["--w-freq", "5"],
            ("KOTOROLOR_W_FREQ", "5"),
            "far-frequent",
        ),
        (&["--w-dir", "-3"], ("KOTOROLOR_W_DIR", "-3"), "far-fresh"),
    ];
    for (flag, env, want) in cases {
        assert_eq!(first(flag, &[]).as_deref(), Some(want), "flag {flag:?}");
        assert_eq!(first(&[], &[env]).as_deref(), Some(want), "env {env:?}");
    }
}

#[test]
fn here_mode_by_flag_and_env_lists_only_the_cwd() {
    let (_tmp, dir) = three_way();
    assert_eq!(plain(&dir, &["--mode", "here"], &[]), ["near-old"]);
    assert_eq!(
        plain(&dir, &[], &[("KOTOROLOR_MODE", "here")]),
        ["near-old"]
    );
}

/// Bug caught: an env var silently beats an explicit flag.
#[test]
fn flag_beats_env() {
    let (_tmp, dir) = three_way();
    let got = plain(&dir, &["--mode", "global"], &[("KOTOROLOR_MODE", "here")]);
    assert_eq!(got.first().map(String::as_str), Some("far-fresh"));
}

#[test]
fn max_typos_by_flag_and_env() {
    let (_tmp, dir) = three_way();
    assert!(plain(&dir, &["--", "nera-old"], &[]).is_empty());
    assert_eq!(
        plain(&dir, &["--max-typos", "2", "--", "nera-old"], &[]),
        ["near-old"]
    );
    assert_eq!(
        plain(&dir, &["--", "nera-old"], &[("KOTOROLOR_MAX_TYPOS", "2")]),
        ["near-old"]
    );
}

/// Bug caught: KOTOROLOR_DIR ignored, so searches read the default path.
#[test]
fn dir_by_env_and_limit_by_env() {
    let (_tmp, dir) = three_way();
    let out = kotorolor(
        &["search", "--plain", "--cwd", CWD],
        &[
            ("KOTOROLOR_DIR", dir.to_str().unwrap()),
            ("KOTOROLOR_LIMIT", "2"),
        ],
    );
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 2);
}

/// Bug caught: search reads one file of the directory and misses the other shells.
#[test]
fn search_reads_every_file_in_the_directory() {
    let (_tmp, dir) = history(&[(now(), CWD, "from-shell-a")]);
    std::fs::write(dir.join("other"), encode(now(), CWD, "from-shell-b")).unwrap();
    let mut got = plain(&dir, &[], &[]);
    got.sort();
    assert_eq!(got, ["from-shell-a", "from-shell-b"]);
}

/// Bug caught: a search before the first command was ever recorded errors out, and the
/// picker would show a stack of noise instead of an empty list.
#[test]
fn missing_history_is_an_empty_result() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none/kotorolor");
    assert!(plain(&missing, &[], &[]).is_empty());
}

/// Bug caught: the picker output is split on newlines, cutting multi-line commands, or the
/// meta column is glued to the command so selection cannot strip it.
#[test]
fn items_are_nul_terminated_meta_tab_command_and_keep_newlines() {
    let t = now();
    let (_tmp, dir) = history(&[
        (t - 3 * 3600, "/home/test/proj", "cat <<EOF\nhello\nEOF"),
        (0, "", "imported"),
    ]);
    let out = kotorolor(
        &["search", "--cwd", CWD, "--dir", dir.to_str().unwrap()],
        &[],
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let items: Vec<&str> = text.split_terminator('\0').collect();
    assert_eq!(items.len(), 2);
    let (meta, cmd) = items[0].split_once('\t').unwrap();
    assert_eq!(cmd, "cat <<EOF\nhello\nEOF");
    assert!(
        meta.contains("3h") && meta.contains("~/proj"),
        "meta was {meta:?}"
    );
    assert!(
        items[1].split_once('\t').unwrap().0.contains('?'),
        "imported has no age"
    );
}
