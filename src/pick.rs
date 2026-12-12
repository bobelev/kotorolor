//! `kotorolor pick`: choose a command with fzf. fzf only draws. It runs `kotorolor search`
//! again on every keystroke, so the ranking stays ours.
//!
//! The mode lives in fzf's prompt ("dir> ", "global> ", "here> "). fzf exports the prompt
//! to the commands it runs, so every reload and the Ctrl+R mode switch read it from there.
//!
//! shortcut: fzf runs with --ansi to dim the meta column, and --ansi strips escape
//! sequences from the selection, so a command that holds a raw ESC comes back without it.
//! Fix with an own TUI (also the cure if a process spawn per keystroke ever feels slow).

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::Args;

use crate::init::sh_quote;
use crate::rank::{Mode, Params};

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

const MODES: [Mode; 3] = [Mode::Dir, Mode::Global, Mode::Here];

fn prompt(mode: Mode) -> String {
    format!("{}> ", mode.name())
}

/// What fzf runs to fill the list. It substitutes the query for {q}, already quoted.
pub fn search_command(exe: &Path, file: &Path, cwd: &Path, params: &Params, mode: Mode) -> String {
    let fixed = [
        exe.to_string_lossy(),
        "search".into(),
        "--file".into(),
        file.to_string_lossy(),
        "--cwd".into(),
        cwd.to_string_lossy(),
    ];
    let flags = Params { mode, ..*params }.to_args();
    let quoted = fixed
        .iter()
        .map(|w| sh_quote(w))
        .chain(flags.iter().map(|f| sh_quote(f)));
    quoted
        .chain(["--".to_owned(), "{q}".to_owned()])
        .collect::<Vec<_>>()
        .join(" ")
}

/// A shell `case`  that picks the arm for the mode named in fzf's current prompt.
fn by_prompt(arm: impl Fn(Mode) -> String) -> String {
    let arms: Vec<String> = MODES
        .iter()
        .map(|&m| format!("{}) {};;", sh_quote(&prompt(m)), arm(m)))
        .collect();
    format!("case \"$FZF_PROMPT\" in {} esac", arms.join(" "))
}

fn fzf_args(args: &PickArgs, file: &Path, cwd: &Path, exe: &Path) -> Vec<String> {
    let search = |mode| search_command(exe, file, cwd, &args.params, mode);
    let reload = by_prompt(|m| format!("exec {}", search(m)));
    // The switch prints the actions fzf runs next. Their {q} must reach fzf unexpanded, so
    // it is escaped here: fzf expands placeholders in this command line first.
    let cycle = by_prompt(|m| {
        let next = m.next();
        let actions = format!("change-prompt({})+reload:{}", prompt(next), search(next));
        format!("echo {}", sh_quote(&actions))
    })
    .replace("{q}", "\\{q}");
    [
        "--read0".to_owned(),
        "--print0".into(),
        "--ansi".into(),
        "--disabled".into(),
        format!("--prompt={}", prompt(args.params.mode)),
        format!("--query={}", args.query),
        format!("--bind=start:reload:{reload}"),
        format!("--bind=change:reload:{reload}"),
        format!("--bind=ctrl-r:transform:{cycle}"),
    ]
    .into()
}

/// The chosen command, or None when the user aborted or nothing matched.
pub fn run(args: &PickArgs, file: &Path, exe: &Path) -> io::Result<Option<String>> {
    let cwd = match &args.cwd {
        Some(dir) => dir.clone(),
        None => std::env::current_dir()?,
    };
    // Look and feel first, so the user's own FZF_DEFAULT_OPTS can override it.
    let look = "--layout=reverse --height=45% --no-multi-line";
    let opts = match std::env::var("FZF_DEFAULT_OPTS") {
        Ok(theirs) if !theirs.is_empty() => format!("{look} {theirs}"),
        _ => look.to_owned(),
    };
    let out = Command::new("fzf")
        .args(fzf_args(args, file, &cwd, exe))
        .env("FZF_DEFAULT_OPTS", opts)
        // POSIX sh runs fzf's reload and transform commands, whatever the login shell is.
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => io::Error::new(e.kind(), "fzf is not in PATH"),
            _ => e,
        })?;
    match out.status.code() {
        // 1: no match, 130: Esc or Ctrl+C
        Some(1 | 130) => Ok(None),
        Some(0) => Ok(selection(&out.stdout)),
        _ => Err(io::Error::other(format!("fzf failed: {}", out.status))),
    }
}

/// "meta TAB command NUL" in, command out.
fn selection(stdout: &[u8]) -> Option<String> {
    let item = stdout.split(|&b| b == 0).next()?;
    let item = String::from_utf8_lossy(item);
    item.split_once('\t').map(|(_, cmd)| cmd.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_drops_the_meta_column_and_keeps_newlines() {
        assert_eq!(
            selection(b"3h   ~/x\tcat <<EOF\nhi\nEOF\0").as_deref(),
            Some("cat <<EOF\nhi\nEOF")
        );
        assert_eq!(
            selection(b"3h\ta\tb\0").as_deref(),
            Some("a\tb"),
            "only the first tab splits"
        );
        assert_eq!(selection(b""), None);
    }
}
