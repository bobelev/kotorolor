//! `kotorolor pick`: choose a command in an inline list under the cursor, ranked as in
//! `search`. Rank, draw and keys run in this process: no exec per keystroke.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;
use crossterm::event::{self, Event, KeyEventKind};

use crate::picker::{Flow, Picker};
use crate::rank::Params;
use crate::record;
use crate::search;
use crate::tty::Tty;

#[derive(Debug, Args)]
pub struct PickArgs {
    /// Directory to rank for [default: the current directory]
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    /// Start with this text in the query
    #[arg(long, default_value = "")]
    pub query: String,
    #[command(flatten)]
    pub params: Params,
}

/// Blocks for one event, then takes everything already queued: fast typing costs one rank.
fn next_flow<'a>(picker: &mut Picker<'a>) -> io::Result<Flow<'a>> {
    let mut flow = Flow::Go;
    let mut next = Some(event::read()?);
    while let Some(e) = next.take() {
        if let Event::Key(k) = e
            && k.kind != KeyEventKind::Release
        {
            flow = picker.key(k);
        }
        if matches!(flow, Flow::Go) && event::poll(Duration::ZERO)? {
            next = Some(event::read()?);
        }
    }
    Ok(flow)
}

/// The chosen command, or None when the user aborted or nothing matched.
pub fn run(args: &PickArgs, dir: &Path) -> io::Result<Option<String>> {
    let cwd = match &args.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    // Parsed once, before the terminal changes: a slow disk costs a delay, not a stuck
    // raw mode.
    let bytes = record::read(dir)?;
    let records = record::parse(&bytes);
    let home = std::env::var("HOME").unwrap_or_default();
    let mut picker = Picker::new(
        records,
        cwd,
        home,
        args.params,
        args.query.clone(),
        search::now(),
    );

    let tty = Tty::start()?;
    loop {
        let (rows, cols) = tty.frame_size()?;
        let (lines, cursor) = picker.lines(rows, cols);
        tty.draw(&lines, cursor)?;

        let flow = next_flow(&mut picker)?;
        match flow {
            Flow::Go => {}
            // `tty` drops here: the terminal is back before the caller prints the command.
            Flow::Accept(cmd) => return Ok(Some(cmd.to_owned())),
            Flow::Abort => return Ok(None),
        }
    }
}
