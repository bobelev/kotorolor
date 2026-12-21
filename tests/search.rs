//! The real binary, a real history directory. Every knob is checked by its observable effect.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use kotorolor::record::encode;
use tempfile::TempDir;

const CWD: &str = "/work/proj/mod-a";
const KNOBS: [&str; 10] = [
    "KOTOROLOR_MODE",
    "KOTOROLOR_W_DIR",
    "KOTOROLOR_W_RECENCY",
    "KOTOROLOR_W_FREQ",
    "KOTOROLOR_W_BOUNDARY",
    "KOTOROLOR_W_START",
    "KOTOROLOR_W_IMPORT_RECENCY",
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

fn cmds(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Vec<String> {
    let dir = dir.to_str().unwrap();
    let mut all = vec!["search", "--cwd", CWD, "--dir", dir];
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
    // Every case starts from dir mode by env, so a flag (or a later env var) changes it.
    let first = |args: &[&str], env: &[(&str, &str)]| {
        let mut all = vec![("KOTOROLOR_MODE", "dir")];
        all.extend_from_slice(env);
        cmds(&dir, args, &all).into_iter().next()
    };
    assert_eq!(
        first(&[], &[]).as_deref(),
        Some("near-old"),
        "baseline: dir mode, directory wins"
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
    assert_eq!(cmds(&dir, &["--mode", "here"], &[]), ["near-old"]);
    assert_eq!(cmds(&dir, &[], &[("KOTOROLOR_MODE", "here")]), ["near-old"]);
}

/// Bug caught: the boundary weight is not wired to its flag or env var. "-m" ties between
/// the two commands for the matcher, and the frequent one wins unless the bonus is on.
#[test]
fn w_boundary_by_flag_and_env() {
    let t = now();
    let mut records = vec![(t - 10, "/elsewhere", "git commit -m 'x'")];
    records.extend((0..30).map(|i| (t - 100 + i, "/elsewhere", "login --profile globex-main")));
    let (_tmp, dir) = history(&records);
    let first = |args: &[&str], env: &[(&str, &str)]| {
        let mut all = vec!["--mode", "global"];
        all.extend_from_slice(args);
        all.extend(["--", "-m"]);
        cmds(&dir, &all, env).into_iter().next()
    };
    let (commit, login) = ("git commit -m 'x'", "login --profile globex-main");
    assert_eq!(first(&[], &[]).as_deref(), Some(commit), "default");
    assert_eq!(
        first(&["--w-boundary", "0"], &[]).as_deref(),
        Some(login),
        "flag"
    );
    assert_eq!(
        first(&[], &[("KOTOROLOR_W_BOUNDARY", "0")]).as_deref(),
        Some(login),
        "env"
    );
}

/// Bug caught: the start weight is not wired to its flag or env var. Both contain "gra";
/// the integration run is newer and more frequent, so only the start bonus lifts granted.
/// Boundary is off: it also favors granted and would hide the start term.
#[test]
fn w_start_by_flag_and_env() {
    let t = now();
    let mut records = vec![(t - 60 * 86_400, "/elsewhere", "granted -x")];
    records.extend((0..30).map(|i| (t - 100 + i, "/elsewhere", "just test-integration")));
    let (_tmp, dir) = history(&records);
    let first = |args: &[&str], env: &[(&str, &str)]| {
        let mut all = vec!["--w-boundary", "0"];
        all.extend_from_slice(args);
        all.extend(["--", "gra"]);
        cmds(&dir, &all, env).into_iter().next()
    };
    let (granted, just) = ("granted -x", "just test-integration");
    assert_eq!(first(&[], &[]).as_deref(), Some(granted), "default");
    assert_eq!(
        first(&["--w-start", "0"], &[]).as_deref(),
        Some(just),
        "flag"
    );
    assert_eq!(
        first(&[], &[("KOTOROLOR_W_START", "0")]).as_deref(),
        Some(just),
        "env"
    );
}

/// Bug caught: the import recency weight is not wired to its flag or env var. The newest
/// imported line is worth 0.1 by default, which beats a run from 20 days ago (about 0.04).
#[test]
fn w_import_recency_by_flag_and_env() {
    let (_tmp, dir) = history(&[
        (0, "", "old import"),
        (0, "", "new import"),
        (now() - 20 * 86_400, "/elsewhere", "run 20 days ago"),
    ]);
    let first = |args: &[&str], env: &[(&str, &str)]| {
        let mut all = vec!["--mode", "global"];
        all.extend_from_slice(args);
        cmds(&dir, &all, env).into_iter().next()
    };
    assert_eq!(first(&[], &[]).as_deref(), Some("new import"), "default");
    let live = Some("run 20 days ago");
    assert_eq!(
        first(&["--w-import-recency", "0"], &[]).as_deref(),
        live,
        "flag"
    );
    assert_eq!(
        first(&[], &[("KOTOROLOR_W_IMPORT_RECENCY", "0")]).as_deref(),
        live,
        "env"
    );
}

/// Bug caught: an env var silently beats an explicit flag.
#[test]
fn flag_beats_env() {
    let (_tmp, dir) = three_way();
    let got = cmds(&dir, &["--mode", "global"], &[("KOTOROLOR_MODE", "here")]);
    assert_eq!(got.first().map(String::as_str), Some("far-fresh"));
}

#[test]
fn max_typos_by_flag_and_env() {
    let (_tmp, dir) = three_way();
    assert!(cmds(&dir, &["--", "nera-old"], &[]).is_empty());
    assert_eq!(
        cmds(&dir, &["--max-typos", "2", "--", "nera-old"], &[]),
        ["near-old"]
    );
    assert_eq!(
        cmds(&dir, &["--", "nera-old"], &[("KOTOROLOR_MAX_TYPOS", "2")]),
        ["near-old"]
    );
}

/// Bug caught: KOTOROLOR_DIR ignored, so searches read the default path.
#[test]
fn dir_by_env_and_limit_by_env() {
    let (_tmp, dir) = three_way();
    let out = kotorolor(
        &["search", "--cwd", CWD],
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
    let mut got = cmds(&dir, &[], &[]);
    got.sort();
    assert_eq!(got, ["from-shell-a", "from-shell-b"]);
}

/// Bug caught: a search before the first command was ever recorded errors out, and the
/// picker would show a stack of noise instead of an empty list.
#[test]
fn missing_history_is_an_empty_result() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none/kotorolor");
    assert!(cmds(&missing, &[], &[]).is_empty());
}
