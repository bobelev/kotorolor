//! `kotorolor search`: rank the history and print it.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;

use crate::item;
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
    /// Print bare commands, one per line, without the meta column
    #[arg(long)]
    pub plain: bool,
    /// Query in fzf syntax, after "--". Several words are joined with spaces.
    #[arg(last = true)]
    pub query: Vec<String>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Items are NUL-terminated, which is what fzf --read0 wants: commands may hold newlines.
pub fn run(args: &SearchArgs, file: &Path, out: &mut impl Write) -> io::Result<()> {
    let cwd = match &args.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    let bytes = record::read(file)?;
    let records = record::parse(&bytes);
    let query = args.query.join(" ");
    let now = now();
    let ranked = rank(&records, &cwd.to_string_lossy(), &query, &args.params, now);

    let home = std::env::var("HOME").unwrap_or_default();
    for r in ranked.iter().take(args.limit) {
        if args.plain {
            writeln!(out, "{}", r.cand.cmd)?;
        } else {
            write!(out, "{}\0", item::render(r, now, &home))?;
        }
    }
    out.flush()
}
