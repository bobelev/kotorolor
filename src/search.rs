//! `kotorolor search`: rank the history and print it, best first. For scripts and for
//! debugging a ranking without the picker.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;

use crate::rank::{Params, rank};
use crate::record;

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Directory to rank for [default: the current directory]
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[command(flatten)]
    pub params: Params,
    /// Most results to print
    #[arg(long, env = "KOTOROLOR_LIMIT", default_value_t = 1000)]
    pub limit: usize,
    /// Query in fzf syntax, after "--". Several words are joined with spaces.
    #[arg(last = true)]
    pub query: Vec<String>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// One command per line. A multi-line command prints as several lines.
pub fn run(args: &SearchArgs, dir: &Path, out: &mut impl Write) -> io::Result<()> {
    let cwd = match &args.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    let bytes = record::read(dir)?;
    let records = record::parse(&bytes);
    let query = args.query.join(" ");
    let ranked = rank(
        &records,
        &cwd.to_string_lossy(),
        &query,
        &args.params,
        now(),
    );
    for r in ranked.iter().take(args.limit) {
        writeln!(out, "{}", r.cand.cmd)?;
    }
    out.flush()
}
