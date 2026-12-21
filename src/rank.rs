//! Ranking: records + cwd + query + params in, ordered candidates out. No I/O, so the
//! caller owns the clock ("now") and the tests need no files.
//!
//! ```text
//! score = fuzzy + recency_term + w_dir * proximity + w_freq * frequency
//!               + w_boundary * boundary + w_start * start
//!
//! recency_term = max(w_recency * recency, w_import_recency * import_pos)
//!
//! fuzzy      0..1  query score / score of the query matching itself, 0 for an empty query
//! proximity  0..1  1 / (1 + steps_up), Dir mode only, 0 when the command's dir is unknown
//! recency    0..1  0.5 ^ (age / 7 days), 0 for imported commands without a timestamp
//! import_pos 0..1  for a command imported without a time: where its newest imported line
//!                  sits among all imported lines (the last one is 1). Bash appends history
//!                  in the order it ran, so position stands in for time. 0 if never imported
//! frequency  0..1  ln(1 + runs) / ln(1 + 100), capped at 1
//! boundary   0..1  share of the query's atoms that start a word of the command
//! start      0 or 1  1 when the first atom begins the command: you type commands from
//!                  their start, so "gra" means "granted ...", not "... generate"
//! ```
//!
//! Fuzzy has no weight: the other weights are relative to it.

use std::collections::HashMap;
use std::path::Path;

use clap::ValueEnum;
use neo_frizbee::{Config, Matcher, Pattern, SortStrategy};

use crate::record::Record;

const RECENCY_HALF_LIFE_SECS: f64 = 7.0 * 24.0 * 3600.0;
/// A command run this many times counts as fully frequent.
const FREQUENCY_SATURATION: f64 = 100.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
pub enum Mode {
    /// No directory signal: fuzzy match, recency and frequency only
    Global,
    /// Boost commands run in or near the current directory
    Dir,
    /// Only commands run in the current directory or below
    Here,
}

impl Mode {
    /// Global, Dir, Here, Global...: the order Ctrl+R cycles through in the picker.
    pub fn next(self) -> Mode {
        match self {
            Mode::Global => Mode::Dir,
            Mode::Dir => Mode::Here,
            Mode::Here => Mode::Global,
        }
    }

    pub fn scope(self) -> Scope {
        match self {
            Mode::Here => Scope::Here,
            Mode::Dir | Mode::Global => Scope::All,
        }
    }

    pub fn name(self) -> String {
        self.to_possible_value()
            .map_or_else(String::new, |v| v.get_name().to_owned())
    }
}

/// Which runs a fold counts. Dir and Global differ only in weights, so they share one fold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    All,
    /// Runs in the current directory or below.
    Here,
}

/// Every field is a flag and an env var, so the ranking can be tuned live.
#[derive(Debug, Clone, Copy, PartialEq, clap::Args)]
pub struct Params {
    #[arg(long, env = "KOTOROLOR_MODE", value_enum, default_value_t = Params::default().mode)]
    pub mode: Mode,
    /// Weight of directory proximity (Dir mode only)
    #[arg(
        long,
        env = "KOTOROLOR_W_DIR",
        default_value_t = Params::default().w_dir,
        allow_negative_numbers = true
    )]
    pub w_dir: f64,
    /// Weight of recency (half-life 7 days)
    #[arg(
        long,
        env = "KOTOROLOR_W_RECENCY",
        default_value_t = Params::default().w_recency,
        allow_negative_numbers = true
    )]
    pub w_recency: f64,
    /// Weight of how often the command ran
    #[arg(
        long,
        env = "KOTOROLOR_W_FREQ",
        default_value_t = Params::default().w_freq,
        allow_negative_numbers = true
    )]
    pub w_freq: f64,
    /// Weight of recency for imported lines that have no time: the newest imported line counts
    /// as much as this, the oldest as nothing. Below --w-recency, so a command run this week
    /// still beats any import
    #[arg(
        long,
        env = "KOTOROLOR_W_IMPORT_RECENCY",
        default_value_t = Params::default().w_import_recency,
        allow_negative_numbers = true
    )]
    pub w_import_recency: f64,
    /// Weight of a query atom that starts a word of the command ("-m" in "git commit -m", not
    /// in "globex-main")
    #[arg(
        long,
        env = "KOTOROLOR_W_BOUNDARY",
        default_value_t = Params::default().w_boundary,
        allow_negative_numbers = true
    )]
    pub w_boundary: f64,
    /// Weight of the first query word beginning the command ("gra" in "granted sso login",
    /// not in "hash generate")
    #[arg(
        long,
        env = "KOTOROLOR_W_START",
        default_value_t = Params::default().w_start,
        allow_negative_numbers = true
    )]
    pub w_start: f64,
    /// Typos the fuzzy match tolerates per query word
    #[arg(long, env = "KOTOROLOR_MAX_TYPOS", default_value_t = Params::default().max_typos)]
    pub max_typos: u16,
}

/// The values a flag takes when neither the flag nor its env var is set. Tests build from
/// these, so a user's exported KOTOROLOR_* variables cannot change them.
impl Default for Params {
    fn default() -> Params {
        Params {
            mode: Mode::Global,
            w_dir: 0.5,
            w_recency: 0.3,
            w_freq: 0.1,
            w_import_recency: 0.1,
            w_boundary: 0.15,
            // Beats directory proximity and recency together in all but the closest cases.
            w_start: 0.5,
            max_typos: 0,
        }
    }
}

/// All records of one command text (ignoring whitespace at its ends), folded into one row.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate<'a> {
    pub cmd: &'a str,
    /// Time and directory of the most recent run.
    pub last_ts: i64,
    pub last_cwd: &'a str,
    /// Position of the most recent run in the records. Breaks ties: later wins.
    last_idx: usize,
    pub count: u32,
    /// Where the newest imported line of this command sits among all imported lines, 0..1. 0
    /// when it was never imported without a time.
    pub imported: f64,
    /// Fewest steps up from the current directory to a directory this command ran in.
    /// None when it never ran with a known directory.
    pub up: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ranked<'a> {
    pub cand: Candidate<'a>,
    pub score: f64,
}

/// Steps up from `cwd` to the nearest ancestor it shares with `dir`.
/// A directory at or below `cwd` is 0, a parent or sibling is 1, a cousin is 2.
///
/// Port of fff's calculate_distance_penalty (MIT, dmtrKovalenko/fff,
/// crates/fff-core/src/path_utils.rs). fff takes a file and calls .parent() first. Both
/// arguments here are directories already.
pub fn steps_up(cwd: &Path, dir: &Path) -> u32 {
    let shared = cwd
        .components()
        .zip(dir.components())
        .take_while(|(a, b)| a == b)
        .count();
    (cwd.components().count() - shared) as u32
}

fn recency(ts: i64, now: i64) -> f64 {
    if ts <= 0 {
        return 0.0;
    }
    0.5_f64.powf((now - ts).max(0) as f64 / RECENCY_HALF_LIFE_SECS)
}

fn frequency(count: u32) -> f64 {
    ((count as f64).ln_1p() / FREQUENCY_SATURATION.ln_1p()).min(1.0)
}

fn proximity(mode: Mode, up: Option<u32>) -> f64 {
    match (mode, up) {
        (Mode::Dir, Some(up)) => 1.0 / (1.0 + up as f64),
        _ => 0.0,
    }
}

/// The per-open half of ranking: one row per distinct command, run counts and directory
/// distance folded in. It depends on the records, the directory and the scope, not on the
/// query or the weights, so a picker folds once and ranks on every keystroke.
#[derive(Debug)]
pub struct Folded<'a> {
    scope: Scope,
    cands: Vec<Candidate<'a>>,
}

/// Per record, where it sits among the imported ones (the last is 1), 0 for a record with a
/// time. Counted over every record, whatever the scope, so a position does not move with the
/// mode.
fn import_positions<'r>(records: &'r [Record<'_>]) -> impl Iterator<Item = f64> + 'r {
    let imports = records.iter().filter(|r| r.ts <= 0).count();
    records.iter().scan(0u32, move |seen, r| {
        Some(if r.ts <= 0 {
            *seen += 1;
            f64::from(*seen) / imports as f64
        } else {
            0.0
        })
    })
}

impl<'a> Candidate<'a> {
    fn first(cmd: &'a str, r: &Record<'a>, idx: usize) -> Self {
        Candidate {
            cmd,
            last_ts: r.ts,
            last_cwd: r.cwd,
            last_idx: idx,
            count: 0,
            imported: 0.0,
            up: None,
        }
    }

    /// Counts one more run of this command.
    fn absorb(&mut self, r: &Record<'a>, idx: usize, up: Option<u32>, imported: f64) {
        self.count += 1;
        self.imported = self.imported.max(imported);
        self.up = match (self.up, up) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // Imports have ts 0 and files are read in name order, so position is not time order.
        if (r.ts, idx) > (self.last_ts, self.last_idx) {
            (self.last_ts, self.last_cwd, self.last_idx) = (r.ts, r.cwd, idx);
        }
    }
}

/// One row per distinct command. In Here scope only runs in scope count.
pub fn fold<'a>(records: &[Record<'a>], cwd: &Path, scope: Scope) -> Folded<'a> {
    let mut by_cmd: HashMap<&str, Candidate> = HashMap::new();
    for ((idx, r), imported) in records.iter().enumerate().zip(import_positions(records)) {
        // Bash keeps trailing spaces as typed, so "vim x" and "vim x " are one command.
        // shortcut: a command that ends in an escaped space (`echo a\ `) loses it. Keep the
        // text as typed (and fold on the trim) if anyone runs one.
        let cmd = r.cmd.trim();
        if cmd.is_empty() {
            continue;
        }
        let up = (!r.cwd.is_empty()).then(|| steps_up(cwd, Path::new(r.cwd)));
        if scope == Scope::Here && up != Some(0) {
            continue;
        }
        by_cmd
            .entry(cmd)
            .or_insert_with(|| Candidate::first(cmd, r, idx))
            .absorb(r, idx, up, imported);
    }
    Folded {
        scope,
        cands: by_cmd.into_values().collect(),
    }
}

/// What a perfect hit scores: each positive atom matched against itself.
fn fuzzy_ceiling(patterns: &[Pattern], config: &Config) -> f64 {
    let ideal = |p: &Pattern| {
        let mut m = Matcher::from_patterns(std::slice::from_ref(p), config);
        m.match_one(&p.needle, 0).map_or(0, |hit| hit.score)
    };
    patterns
        .iter()
        .filter(|p| !p.negated)
        .map(ideal)
        .map(f64::from)
        .sum()
}

/// Share of the positive atoms that start a word of `cmd`, 0 with no atoms. A word starts at
/// the beginning of the text or after whitespace (a newline counts).
///
/// frizbee cannot tell these apart. Its delimiter bonus goes to the first letter after a
/// delimiter, so "-m" scores 36 of 56 in "git commit -m" and in "granted sso login
/// --profile globex-main" alike, and frequency alone decided between them. It also reports
/// where a gapped match starts only as an end column, so the check is ours: the atom's own
/// text begins a word. An atom that matches only with gaps never counts.
///
/// shortcut: letters outside ASCII match by exact case, and only ASCII whitespace ends a
/// word. Fold both properly if a non-English history needs it.
fn boundary(atoms: &[Atom], cmd: &str) -> f64 {
    if atoms.is_empty() {
        return 0.0;
    }
    let starts = atoms.iter().filter(|a| a.starts_a_word_of(cmd)).count();
    starts as f64 / atoms.len() as f64
}

/// 1 when the first positive atom begins `cmd` (the fold trimmed its leading blanks), else 0.
fn start(atoms: &[Atom], cmd: &str) -> f64 {
    let begins = atoms.first().is_some_and(|a| a.is_at(cmd.as_bytes(), 0));
    f64::from(u8::from(begins))
}

/// A positive query atom, for the boundary check.
struct Atom<'p> {
    text: &'p [u8],
    /// Smart case, as the matcher does: an uppercase letter in the atom makes it exact.
    exact_case: bool,
}

impl<'p> Atom<'p> {
    fn all(patterns: &'p [Pattern]) -> Vec<Atom<'p>> {
        patterns
            .iter()
            .filter(|p| !p.negated)
            .map(|p| Atom {
                text: p.needle.as_bytes(),
                exact_case: p.needle.chars().any(char::is_uppercase),
            })
            .collect()
    }

    /// The atom's text sits at byte `i` of `bytes`.
    fn is_at(&self, bytes: &[u8], i: usize) -> bool {
        bytes.get(i..i + self.text.len()).is_some_and(|head| {
            head == self.text || (!self.exact_case && head.eq_ignore_ascii_case(self.text))
        })
    }

    fn starts_a_word_of(&self, cmd: &str) -> bool {
        let bytes = cmd.as_bytes();
        (0..bytes.len())
            .any(|i| (i == 0 || bytes[i - 1].is_ascii_whitespace()) && self.is_at(bytes, i))
    }
}

fn config(params: &Params) -> Config {
    Config::default()
        .max_typos(Some(params.max_typos))
        .sort(SortStrategy::Unsorted)
}

/// Byte offsets in `cmd` of the characters the query matches, in no order, for the picker to
/// highlight. A multibyte character contributes every one of its bytes. Empty for no match.
pub fn matched_bytes(query: &str, params: &Params, cmd: &str) -> Vec<u32> {
    Matcher::from_patterns(&Pattern::parse_query(query), &config(params))
        .match_one_indices(cmd, 0)
        .map_or_else(Vec::new, |m| m.indices)
}

/// Fold, then rank once. A picker folds once and calls `rank_folded` per keystroke.
pub fn rank<'a>(
    records: &[Record<'a>],
    cwd: &str,
    query: &str,
    params: &Params,
    now: i64,
) -> Vec<Ranked<'a>> {
    let folded = fold(records, Path::new(cwd), params.mode.scope());
    rank_folded(&folded, query, params, now)
}

/// Candidates that match the query, best first. Query atoms are fzf-style
/// (`'exact` `^prefix` `suffix$` `!negate`). `folded` must come from `params.mode.scope()`.
pub fn rank_folded<'a>(
    folded: &Folded<'a>,
    query: &str,
    params: &Params,
    now: i64,
) -> Vec<Ranked<'a>> {
    debug_assert_eq!(folded.scope, params.mode.scope());
    let cands = &folded.cands;

    let patterns = Pattern::parse_query(query);
    let config = config(params);
    let ceiling = fuzzy_ceiling(&patterns, &config);
    let atoms = if params.w_boundary == 0.0 && params.w_start == 0.0 {
        Vec::new()
    } else {
        Atom::all(&patterns)
    };
    // With no atoms the matcher passes every candidate through with score 0.
    let haystacks: Vec<&str> = cands.iter().map(|c| c.cmd).collect();
    let hits = Matcher::from_patterns(&patterns, &config).match_list(&haystacks);

    let mut ranked: Vec<Ranked> = hits
        .iter()
        .map(|hit| {
            let cand = &cands[hit.index as usize];
            let fuzzy = if ceiling > 0.0 {
                (f64::from(hit.score) / ceiling).min(1.0)
            } else {
                0.0
            };
            let recent = (params.w_recency * recency(cand.last_ts, now))
                .max(params.w_import_recency * cand.imported);
            let score = fuzzy
                + recent
                + params.w_dir * proximity(params.mode, cand.up)
                + params.w_freq * frequency(cand.count)
                + params.w_boundary * boundary(&atoms, cand.cmd)
                + params.w_start * start(&atoms, cand.cmd);
            Ranked {
                cand: cand.clone(),
                score,
            }
        })
        .collect();
    ranked.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.cand.last_idx.cmp(&a.cand.last_idx))
    });
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const CWD: &str = "/home/u/D/x/terraform-modules/mod-a";

    fn rec<'a>(ts: i64, cwd: &'a str, cmd: &'a str) -> Record<'a> {
        Record { ts, cwd, cmd }
    }

    /// Isolates one signal: every other weight is zero.
    fn only(mode: Mode, w_dir: f64, w_recency: f64, w_freq: f64) -> Params {
        Params {
            mode,
            w_dir,
            w_recency,
            w_freq,
            w_boundary: 0.0,
            w_start: 0.0,
            w_import_recency: 0.0,
            max_typos: 0,
        }
    }

    fn order<'a>(ranked: &[Ranked<'a>]) -> Vec<&'a str> {
        ranked.iter().map(|r| r.cand.cmd).collect()
    }

    #[test]
    fn steps_up_counts_components_below_the_shared_ancestor() {
        let cwd = Path::new(CWD);
        let steps = |dir: &str| steps_up(cwd, Path::new(dir));
        assert_eq!(steps(CWD), 0);
        assert_eq!(
            steps("/home/u/D/x/terraform-modules/mod-a/sub/deeper"),
            0,
            "below cwd"
        );
        assert_eq!(steps("/home/u/D/x/terraform-modules"), 1, "parent");
        assert_eq!(steps("/home/u/D/x/terraform-modules/mod-b"), 1, "sibling");
        assert_eq!(steps("/home/u/D/x"), 2, "grandparent");
        assert_eq!(steps("/home/u/D/x/other/deep"), 2, "cousin");
        assert_eq!(steps("/var/log"), 6, "unrelated, only / shared");
        assert_eq!(
            steps("/home/u/D/x/terraform-modules/mod-a2"),
            1,
            "string prefix is not a path prefix"
        );
    }

    /// Bug caught: a trailing space, tab or newline splits one command into several rows
    /// (bash keeps trailing spaces as typed), and the picked text carries the stray space.
    #[test]
    fn edge_whitespace_does_not_split_a_command() {
        let records = [
            rec(1, CWD, "vim x.gotmpl"),
            rec(2, CWD, "vim x.gotmpl "),
            rec(3, CWD, "\t vim x.gotmpl\n"),
            rec(4, CWD, " \t\n"),
            rec(5, CWD, "cat <<EOF\n  indented\nEOF"),
        ];
        let ranked = rank(&records, CWD, "", &only(Mode::Global, 0.0, 0.0, 0.0), NOW);
        assert_eq!(
            order(&ranked),
            ["cat <<EOF\n  indented\nEOF", "vim x.gotmpl"]
        );
        let vim = &ranked[1].cand;
        assert_eq!((vim.count, vim.last_ts), (3, 3));
    }

    /// Bug caught: imported commands (unknown dir) get a bonus, or "near" is judged by
    /// string prefix so mod-a2 counts as inside mod-a.
    #[test]
    fn dir_mode_orders_same_then_near_then_far_then_unknown() {
        let t = NOW - 100;
        // Best first in the file, so the later-first tie-break cannot fake the order.
        let records = [
            rec(t, CWD, "same"),
            rec(t, "/home/u/D/x/terraform-modules/mod-a/sub", "below"),
            rec(t, "/home/u/D/x/terraform-modules", "parent"),
            rec(
                t,
                "/home/u/D/x/terraform-modules/mod-a2",
                "string-prefix sibling",
            ),
            rec(t, "/var/log", "far"),
            rec(0, "", "imported"),
        ];
        let ranked = rank(&records, CWD, "", &only(Mode::Dir, 1.0, 0.0, 0.0), NOW);
        // Ties (same/below, parent/sibling) break by file order, later first.
        assert_eq!(
            order(&ranked),
            [
                "below",
                "same",
                "string-prefix sibling",
                "parent",
                "far",
                "imported"
            ]
        );
    }

    /// Bug caught: Global mode leaks a directory signal (or ignores recency and frequency).
    #[test]
    fn global_mode_uses_only_recency_and_frequency() {
        let records = [
            rec(NOW - 90 * 86400, CWD, "near but old"),
            rec(NOW - 60, "/var/log", "far but fresh"),
        ];
        let heavy_dir = only(Mode::Global, 100.0, 1.0, 0.0);
        let ranked = rank(&records, CWD, "", &heavy_dir, NOW);
        assert_eq!(order(&ranked), ["far but fresh", "near but old"]);

        let freq = [
            rec(NOW - 10, "/a", "once"),
            rec(NOW - 20, "/b", "thrice"),
            rec(NOW - 30, "/b", "thrice"),
            rec(NOW - 40, "/b", "thrice"),
        ];
        let ranked = rank(&freq, CWD, "", &only(Mode::Global, 0.0, 0.0, 1.0), NOW);
        assert_eq!(order(&ranked), ["thrice", "once"]);
    }

    /// Bug caught: Here mode lets outside commands in, or counts outside runs of an
    /// in-scope command.
    #[test]
    fn here_mode_keeps_only_cwd_and_below_and_counts_only_those_runs() {
        let records = [
            rec(1, "/home/u/D/x/terraform-modules", "parent"),
            rec(2, "/home/u/D/x/terraform-modules/mod-b", "sibling"),
            rec(3, "", "imported"),
            rec(4, "/elsewhere", "plan"),
            rec(5, "/elsewhere", "plan"),
            rec(6, CWD, "plan"),
            rec(7, "/home/u/D/x/terraform-modules/mod-a/sub", "below"),
        ];
        let ranked = rank(&records, CWD, "", &only(Mode::Here, 0.0, 0.0, 0.0), NOW);
        assert_eq!(order(&ranked), ["below", "plan"]);
        let plan = ranked.iter().find(|r| r.cand.cmd == "plan").unwrap();
        assert_eq!(plan.cand.count, 1);
    }

    /// Bug caught: duplicates listed twice, or the "last run" taken from file order
    /// instead of time, or proximity taken from the wrong run.
    #[test]
    fn repeats_fold_into_one_row_with_latest_run_and_nearest_dir() {
        let records = [
            rec(500, "/far/away", "make"),
            rec(900, "/home/u/D/x/terraform-modules", "make"),
            rec(100, CWD, "make"),
        ];
        let ranked = rank(&records, CWD, "", &only(Mode::Dir, 1.0, 0.0, 0.0), NOW);
        assert_eq!(ranked.len(), 1);
        let c = &ranked[0].cand;
        assert_eq!(
            (c.count, c.last_ts, c.last_cwd, c.up),
            (3, 900, "/home/u/D/x/terraform-modules", Some(0))
        );
    }

    /// Bug caught: imports (appended last, ts 0) rank as the newest because file order is
    /// used as time.
    #[test]
    fn imported_commands_are_the_oldest_even_when_appended_last() {
        let records = [
            rec(NOW - 86400 * 30, "/a", "month old"),
            rec(0, "", "imported"),
        ];
        let ranked = rank(&records, CWD, "", &only(Mode::Global, 0.0, 1.0, 0.0), NOW);
        assert_eq!(order(&ranked), ["month old", "imported"]);
    }

    /// Bug caught: non-matching commands survive a query, or proximity cannot break a
    /// tie between equally good matches.
    #[test]
    fn query_filters_and_proximity_breaks_ties() {
        let records = [
            rec(10, CWD, "tf plan -a"),
            rec(20, "/var/log", "tf plan -b"),
            rec(30, CWD, "echo unrelated"),
        ];
        let ranked = rank(&records, CWD, "plan", &only(Mode::Dir, 1.0, 0.0, 0.0), NOW);
        assert_eq!(order(&ranked), ["tf plan -a", "tf plan -b"]);
        let flipped = rank(
            &records,
            CWD,
            "plan",
            &only(Mode::Global, 1.0, 0.0, 0.0),
            NOW,
        );
        assert_eq!(
            order(&flipped),
            ["tf plan -b", "tf plan -a"],
            "equal fuzzy: later file position wins"
        );
    }

    /// Bug caught: the query is matched as one literal string, so fzf atoms do nothing.
    #[test]
    fn fzf_atoms_work() {
        let records = [
            rec(1, "", "git status"),
            rec(2, "", "git push origin"),
            rec(3, "", "legit status"),
            rec(4, "", "echo git"),
        ];
        let p = only(Mode::Global, 0.0, 0.0, 0.0);
        let run = |q: &str| {
            let mut found = order(&rank(&records, CWD, q, &p, NOW));
            found.sort_unstable();
            found
        };
        assert_eq!(run("^git !push"), ["git status"]);
        assert_eq!(run("'status"), ["git status", "legit status"]);
        assert_eq!(run("git$"), ["echo git"]);
        assert_eq!(run("!git"), Vec::<&str>::new());
    }

    /// Bug caught: max_typos is not passed to the matcher.
    #[test]
    fn max_typos_lets_a_misspelled_query_match() {
        let records = [rec(1, "", "terraform plan")];
        let mut p = only(Mode::Global, 0.0, 0.0, 0.0);
        assert!(rank(&records, CWD, "terrafrom", &p, NOW).is_empty());
        p.max_typos = 2;
        assert_eq!(
            order(&rank(&records, CWD, "terrafrom", &p, NOW)),
            ["terraform plan"]
        );
    }

    /// Bug caught: a fold that keeps state from one query to the next, or that Dir and
    /// Global cannot share, so the picker's cache answers differently from a fresh rank.
    #[test]
    fn one_fold_answers_every_query_like_a_fresh_rank() {
        let records = [
            rec(NOW - 10, CWD, "tf plan"),
            rec(NOW - 20, "/var/log", "tf apply"),
            rec(NOW - 30, CWD, "echo plan"),
            rec(NOW - 40, "/elsewhere", "tf plan"),
            rec(0, "", "imported plan"),
        ];
        for mode in [Mode::Dir, Mode::Global, Mode::Here] {
            let params = only(mode, 0.5, 0.3, 0.1);
            let folded = fold(&records, Path::new(CWD), mode.scope());
            for query in ["", "plan", "tf", "!tf", "^echo", "plan"] {
                assert_eq!(
                    rank_folded(&folded, query, &params, NOW),
                    rank(&records, CWD, query, &params, NOW),
                    "{mode:?} {query:?}"
                );
            }
        }
        // Dir and Global share one fold: ranking Global from a Dir fold changes nothing.
        let dir_fold = fold(&records, Path::new(CWD), Mode::Dir.scope());
        let global = only(Mode::Global, 0.5, 0.3, 0.1);
        assert_eq!(
            rank_folded(&dir_fold, "plan", &global, NOW),
            rank(&records, CWD, "plan", &global, NOW)
        );
    }

    /// Bug caught, from a real history: "-m" scores the same in "git commit -m" and in
    /// "...globex-main" (frizbee's delimiter bonus ignores the space before the dash), so
    /// with every run imported and untimed, run counts alone put the commit sixth.
    #[test]
    fn a_query_at_a_word_start_beats_the_same_text_inside_a_word() {
        let decoys = [
            ("granted sso login --profile globex-main", 53),
            ("authelia-mcp serve --port 9000", 40),
            ("kubectl config use-context globex-main", 30),
            ("aws sso login --profile globex-main-prod", 20),
            ("ssh jump-main", 10),
        ];
        let mut records = Vec::new();
        for (cmd, runs) in decoys {
            records.extend((0..runs).map(|_| rec(0, "", cmd)));
        }
        records.extend((0..3).map(|_| rec(0, "", "git commit -m 'wip'")));
        let global = Params {
            mode: Mode::Global,
            ..Params::default()
        };
        let commit_at = |p: &Params| {
            let ranked = rank(&records, CWD, "-m", p, NOW);
            order(&ranked)
                .iter()
                .position(|c| c.starts_with("git commit"))
        };
        let off = Params {
            w_boundary: 0.0,
            w_start: 0.0,
            w_import_recency: 0.0,
            ..global
        };
        assert_eq!(commit_at(&off), Some(5), "frequency alone: last of six");
        assert_eq!(commit_at(&global), Some(0));
    }

    /// Bug caught: the check counts text inside a word, ignores smart case, counts a negated
    /// atom, treats only a space (not a tab or newline) as a word break, or reads past the
    /// end of a short command.
    #[test]
    fn boundary_is_the_share_of_atoms_that_start_a_word() {
        let share = |query: &str, cmd: &str| {
            let patterns = Pattern::parse_query(query);
            boundary(&Atom::all(&patterns), cmd)
        };
        for (query, cmd, want) in [
            ("-m", "git commit -m 'x'", 1.0),
            ("-m", "-m start", 1.0),
            ("-m", "globex-main", 0.0),
            ("-m", "cat <<EOF\n-m", 1.0),
            ("-m", "a\t-m", 1.0),
            ("git -m", "git commit -m", 1.0),
            ("git -m", "git commit-m", 0.5),
            ("git -m", "xgit commit-m", 0.0),
            ("-m !x", "a -m b", 1.0),
            ("!x", "a", 0.0),
            ("", "a", 0.0),
            ("foo", "Foo bar", 1.0),
            ("Foo", "foo bar", 0.0),
            ("long", "lo", 0.0),
            ("日本", "x 日", 0.0),
            ("é", "x éa", 1.0),
        ] {
            assert_eq!(share(query, cmd), want, "{query:?} in {cmd:?}");
        }
    }

    /// Bug caught, from a real history: "gra" put "docker run ... hash generate ..." above
    /// "granted sso login", because the docker run was newer and ran in this directory.
    /// What you type is the start of the command.
    #[test]
    fn a_query_that_begins_the_command_beats_one_inside_it() {
        let docker =
            "docker run --rm authelia/authelia:4.39.20 authelia crypto hash generate pbkdf2";
        let granted = "granted sso login --sso-start-url https://example.com/start";
        let records = [
            rec(NOW - 4 * 86_400, "/home/u/D/x/other", granted),
            rec(NOW - 86_400, CWD, docker),
        ];
        let dir = Params {
            mode: Mode::Dir,
            ..Params::default()
        };
        let off = Params {
            w_start: 0.0,
            ..dir
        };
        assert_eq!(order(&rank(&records, CWD, "gra", &off, NOW))[0], docker);
        assert_eq!(order(&rank(&records, CWD, "gra", &dir, NOW))[0], granted);
    }

    /// Bug caught: the start check takes a later atom or a negated one, ignores smart case,
    /// or counts the query anywhere but the first byte.
    #[test]
    fn start_is_the_first_positive_atom_at_the_first_byte() {
        let begins = |query: &str, cmd: &str| {
            let patterns = Pattern::parse_query(query);
            start(&Atom::all(&patterns), cmd)
        };
        for (query, cmd, want) in [
            ("gra", "granted -x", 1.0),
            ("gra", "x granted", 0.0),
            ("sso gra", "granted sso", 0.0),
            ("!x gra", "granted", 1.0),
            ("^gra", "granted", 1.0),
            ("GRA", "granted", 0.0),
            ("gra", "Granted", 1.0),
            ("granted-long", "gran", 0.0),
            ("", "a", 0.0),
        ] {
            assert_eq!(
                begins(query, cmd),
                want,
                "{query:?} at the start of {cmd:?}"
            );
        }
    }

    /// Bug caught: highlight offsets come back as char positions (wrong cell after a wide
    /// character), or a negated atom lights up text.
    #[test]
    fn matched_bytes_are_byte_offsets_of_the_hit() {
        let mut hits = matched_bytes("gra !zzz", &Params::default(), "日本 granted");
        hits.sort_unstable();
        assert_eq!(hits, [7, 8, 9]);
        assert!(matched_bytes("", &Params::default(), "granted").is_empty());
        assert!(matched_bytes("qqq", &Params::default(), "granted").is_empty());
    }

    /// Bug caught: imported lines all tie at recency 0 so the order they were typed in is
    /// lost, or the position counts live records too and shifts with them.
    #[test]
    fn imported_lines_rank_by_their_place_among_the_imports() {
        let records = [
            rec(0, "", "first"),
            rec(NOW - 10, "/a", "live"),
            rec(0, "", "middle"),
            rec(0, "", "last"),
        ];
        let params = Params {
            w_import_recency: 1.0,
            ..only(Mode::Global, 0.0, 0.0, 0.0)
        };
        let ranked = rank(&records, CWD, "", &params, NOW);
        assert_eq!(order(&ranked), ["last", "middle", "first", "live"]);
        let pos: Vec<f64> = ranked.iter().map(|r| r.cand.imported).collect();
        assert_eq!(pos, [1.0, 2.0 / 3.0, 1.0 / 3.0, 0.0]);
    }

    /// Bug caught: an import outranks a command run this week. With the defaults the newest
    /// imported line is worth 0.1 and a run exactly a week old 0.15.
    #[test]
    fn a_run_from_this_week_beats_every_import_by_default() {
        let records = [
            rec(NOW - 7 * 86_400, "/a", "week old"),
            rec(0, "", "old import"),
            rec(0, "", "new import"),
        ];
        let global = Params {
            mode: Mode::Global,
            ..Params::default()
        };
        let ranked = rank(&records, CWD, "", &global, NOW);
        assert_eq!(order(&ranked), ["week old", "new import", "old import"]);
    }

    /// Bug caught: a command run live and also imported counts both recencies instead of the
    /// better one.
    #[test]
    fn live_and_imported_recency_take_the_larger_not_the_sum() {
        let records = [rec(NOW - 7 * 86_400, "/a", "x"), rec(0, "", "x")];
        let params = Params {
            w_import_recency: 0.8,
            ..only(Mode::Global, 0.0, 1.0, 0.0)
        };
        let score = rank(&records, CWD, "", &params, NOW)[0].score;
        // The import (position 1.0 x 0.8) beats the live run (0.5 x 1.0).
        assert!((score - 0.8).abs() < 1e-9, "{score}");
    }

    /// Bug caught: a better fuzzy match must outrank a worse one when nothing else differs.
    #[test]
    fn tighter_match_scores_higher() {
        let records = [rec(1, "", "xx t x f x"), rec(2, "", "tf apply")];
        let ranked = rank(&records, CWD, "tf", &only(Mode::Global, 0.0, 0.0, 0.0), NOW);
        assert_eq!(order(&ranked), ["tf apply", "xx t x f x"]);
        assert!(ranked[0].score > ranked[1].score);
        assert!(ranked[0].score <= 1.0);
    }
}
