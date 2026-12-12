use std::io::{self, BufWriter};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use kotorolor::import::{self, ImportArgs};
use kotorolor::init::{self, InitArgs};
use kotorolor::pick::{self, PickArgs};
use kotorolor::record;
use kotorolor::search::{self, SearchArgs};

/// Instant bash history, ranked by the directory you are in.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// History file [default: $XDG_DATA_HOME/kotorolor/history]
    #[arg(long, env = "KOTOROLOR_FILE", global = true)]
    file: Option<std::path::PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Rank the history for a directory and a query
    Search(SearchArgs),
    /// Print the shell integration. Put eval "$(kotorolor init bash)" at the end of ~/.bash_profile
    Init(InitArgs),
    /// Pick a command with fzf, ranked as in search. Prints it, exits 1 if aborted
    Pick(PickArgs),
    /// Copy a bash history file into the kotorolor history (safe to rerun)
    Import(ImportArgs),
}

fn run(cli: Cli) -> io::Result<ExitCode> {
    let file = match cli.file {
        Some(file) => file,
        None => record::default_path()?,
    };
    match cli.command {
        Command::Search(args) => {
            search::run(&args, &file, &mut BufWriter::new(io::stdout().lock()))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Init(args) => {
            print!(
                "{}",
                init::render(args.shell, &file, &std::env::current_exe()?)
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Pick(args) => match pick::run(&args, &file, &std::env::current_exe()?)? {
            Some(cmd) => {
                println!("{cmd}");
                Ok(ExitCode::SUCCESS)
            }
            None => Ok(ExitCode::FAILURE),
        },
        Command::Import(args) => {
            let done = import::run(&args, &file)?;
            println!(
                "imported {}, already there {}",
                done.added, done.already_there
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        // fzf closes the pipe when it kills a stale reload. That is not an error.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kotorolor: {e}");
            ExitCode::FAILURE
        }
    }
}
