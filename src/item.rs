//! How a ranked candidate's age and directory look in the picker.

use crate::rank::Ranked;

/// Columns of the age ("4mo"), left aligned.
pub const AGE_WIDTH: usize = 4;
const MIN_DIR_WIDTH: usize = 16;
const MAX_DIR_WIDTH: usize = 60;

/// "5s" "3m" "2h" "9d" "4mo" "2y". Empty when the time is unknown (imported).
pub fn age(ts: i64, now: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let secs = (now - ts).max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        86_400..2_592_000 => format!("{}d", secs / 86_400),
        2_592_000..31_536_000 => format!("{}mo", secs / 2_592_000),
        _ => format!("{}y", secs / 31_536_000),
    }
}

/// Columns the directory gets in a row `usable` columns wide: a third of it, within limits.
pub fn dir_width(usable: usize) -> usize {
    (usable / 3).clamp(MIN_DIR_WIDTH, MAX_DIR_WIDTH)
}

/// ~ for home. If the path is longer than `width`, leading components shrink to one letter,
/// outermost first and only as many as it takes, and the last two stay whole. Whatever still
/// does not fit is cut from the left.
pub fn short_dir(dir: &str, home: &str, width: usize) -> String {
    let under_home = (!home.is_empty()).then(|| dir.strip_prefix(home)).flatten();
    let dir = match under_home {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => dir.to_owned(),
    };
    let mut parts: Vec<String> = dir.split('/').map(str::to_owned).collect();
    let len =
        |parts: &[String]| parts.iter().map(|p| p.chars().count()).sum::<usize>() + parts.len() - 1;
    for i in 0..parts.len().saturating_sub(2) {
        if len(&parts) <= width {
            break;
        }
        parts[i] = match parts[i].strip_prefix('.') {
            Some(hidden) => format!(
                ".{}",
                hidden.chars().next().map(String::from).unwrap_or_default()
            ),
            None => parts[i].chars().take(1).collect(),
        };
    }
    let squeezed: String = parts
        .join("/")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let len = squeezed.chars().count();
    if len <= width {
        return squeezed;
    }
    let tail: String = squeezed.chars().skip(len - (width - 1)).collect();
    format!("…{tail}")
}

/// Age and directory of the latest run, "3h   ~/x/terraform-modules". Empty when neither is
/// known, which is how an imported line looks.
pub fn meta(r: &Ranked, now: i64, home: &str, dir_width: usize) -> String {
    let (age, dir) = (
        age(r.cand.last_ts, now),
        short_dir(r.cand.last_cwd, home, dir_width),
    );
    if age.is_empty() && dir.is_empty() {
        return String::new();
    }
    format!("{age:<AGE_WIDTH$} {dir}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rank::{Params, rank};
    use crate::record::Record;

    #[test]
    fn age_picks_the_largest_unit() {
        let now = 10_000_000_000;
        let ago = |secs: i64| age(now - secs, now);
        assert_eq!(ago(5), "5s");
        assert_eq!(ago(59 * 60), "59m");
        assert_eq!(ago(3 * 3600), "3h");
        assert_eq!(ago(9 * 86_400), "9d");
        assert_eq!(ago(95 * 86_400), "3mo");
        assert_eq!(ago(800 * 86_400), "2y");
        assert_eq!(age(now + 50, now), "0s", "clock skew must not go negative");
    }

    /// Bug caught: an imported line shows "?" in its age column, noise on most of a real
    /// history (every imported line).
    #[test]
    fn unknown_time_and_directory_show_nothing() {
        assert_eq!(age(0, 10_000_000_000), "");
        let now = 10_000_000_000;
        let one = |ts, cwd| {
            let records = [Record { ts, cwd, cmd: "ls" }];
            rank(&records, "/", "", &Params::default(), now).remove(0)
        };
        assert_eq!(meta(&one(0, ""), now, "/h", 24), "");
        assert_eq!(meta(&one(now - 7200, "/h/x"), now, "/h", 24), "2h   ~/x");
    }

    /// Bug caught: a home prefix match without a component boundary turns /home/ux into ~x.
    #[test]
    fn home_is_replaced_on_a_component_boundary_only() {
        assert_eq!(short_dir("/home/u", "/home/u", 24), "~");
        assert_eq!(short_dir("/home/u/src", "/home/u", 24), "~/src");
        assert_eq!(short_dir("/home/ux/src", "/home/u", 10), "/h/ux/src");
        assert_eq!(
            short_dir("/home/u/src", "", 10),
            "/h/u/src",
            "empty HOME must not match everything"
        );
    }

    /// Bug caught: every leading component shrinks to one letter even when the column has
    /// room ("~/D/g/bobelev/kotorolor"), so the path is unreadable, or the last two
    /// components shrink too.
    #[test]
    fn only_as_many_leading_components_shrink_as_the_width_needs() {
        let dir = "/home/u/Developer/github.com/bobelev/kotorolor";
        let short = |width| short_dir(dir, "/home/u", width);
        assert_eq!(short(40), "~/Developer/github.com/bobelev/kotorolor");
        assert_eq!(short(39), "~/D/github.com/bobelev/kotorolor");
        assert_eq!(short(31), "~/D/g/bobelev/kotorolor");
        assert_eq!(short(23), "~/D/g/bobelev/kotorolor");
        assert_eq!(
            short(22),
            "…D/g/bobelev/kotorolor",
            "all shrunk and still too long: cut from the left"
        );
    }

    #[test]
    fn hidden_directories_keep_their_dot_when_they_shrink() {
        assert_eq!(
            short_dir("/home/u/.config/nvim/lua", "/home/u", 20),
            "~/.config/nvim/lua"
        );
        assert_eq!(
            short_dir("/home/u/.config/nvim/lua", "/home/u", 15),
            "~/.c/nvim/lua"
        );
        assert_eq!(short_dir("", "/home/u", 24), "");
    }

    /// Bug caught: width counted in bytes cuts a multibyte character in half (panic).
    #[test]
    fn long_dirs_are_cut_from_the_left_by_characters() {
        let got = short_dir(
            "/srv/日本語/とても長いディレクトリ名/さらに長い名前のフォルダ",
            "",
            12,
        );
        assert_eq!(got.chars().count(), 12);
        assert!(got.starts_with('…'));
    }

    /// Bug caught: a tab or newline in a directory name breaks the row layout.
    #[test]
    fn control_characters_in_dirs_become_spaces() {
        assert!(!short_dir("/a\tb\n/c", "", 24).contains(['\t', '\n']));
    }
}
