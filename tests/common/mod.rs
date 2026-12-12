use std::path::Path;

use kotorolor::record;

/// (ts, cwd, command) of every record in the file, read with the real parser.
pub fn stored(file: &Path) -> Vec<(i64, String, String)> {
    let bytes = std::fs::read(file).unwrap();
    record::parse(&bytes)
        .iter()
        .map(|r| (r.ts, r.cwd.to_owned(), r.cmd.to_owned()))
        .collect()
}
