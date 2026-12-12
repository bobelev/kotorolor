//! `kotorolor init bash`: print the shell integration with this binary's paths filled in.

use std::path::Path;

use clap::{Args, ValueEnum};

const BASH: &str = include_str!("../shell/kotorolor.bash");

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Shell {
    Bash,
}

#[derive(Debug, Args)]
pub struct InitArgs {
    pub shell: Shell,
}

/// Safe inside eval, whatever the path holds (spaces, quotes, $).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub fn render(shell: Shell, history_file: &Path, bin: &Path) -> String {
    let quote = |p: &Path| sh_quote(&p.to_string_lossy());
    match shell {
        Shell::Bash => BASH
            .replace("@DEFAULT_FILE@", &quote(history_file))
            .replace("@BIN@", &quote(bin)),
    }
}
