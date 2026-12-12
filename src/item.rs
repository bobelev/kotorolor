//! How one ranked candidate looks in the picker: a dim meta column, a tab, the command.

use crate::rank::Ranked;

const DIR_WIDTH: usize = 24;

/// "5s" "3m" "2h" "9d" "4mo" "2y". "?" when the time is unknown (imported).
pub fn age(ts: i64, now: i64) -> String {
    if ts <= 0 {
        return "?".into();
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

/// ~ for home, outer directories cut to one letter, the last two kept whole, then
/// squeezed to `width` characters from the left.
pub fn short_dir(dir: &str, home: &str, width: usize) -> String {
    let under_home = (!home.is_empty()).then(|| dir.strip_prefix(home)).flatten();
    let dir = match under_home {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => dir.to_owned(),
    };
    let parts: Vec<&str> = dir.split('/').collect();
    let keep_whole = parts.len().saturating_sub(2);
    let squeezed = parts
        .iter()
        .enumerate()
        .map(|(i, p)| match (i < keep_whole, p.strip_prefix('.')) {
            (true, Some(hidden)) => format!(
                ".{}",
                hidden.chars().next().map(String::from).unwrap_or_default()
            ),
            (true, None) => p.chars().take(1).collect(),
            (false, _) => (*p).to_owned(),
        })
        .collect::<Vec<_>>()
        .join("/");
    let squeezed: String = squeezed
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

/// `<dim age and dir>\t<command>`. Both columns have a fixed width, so the tab
/// lands on the same stop in every row.
pub fn render(r: &Ranked, now: i64, home: &str) -> String {
    let meta = format!(
        "{:<4} {:<DIR_WIDTH$}",
        age(r.cand.last_ts, now),
        short_dir(r.cand.last_cwd, home, DIR_WIDTH)
    );
    format!("\x1b[2m{meta}\x1b[0m\t{}", r.cand.cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(age(0, now), "?", "imported commands have no time");
        assert_eq!(age(now + 50, now), "0s", "clock skew must not go negative");
    }

    /// Bug caught: a home prefix match without a component boundary turns /home/ux into ~x.
    #[test]
    fn home_is_replaced_on_a_component_boundary_only() {
        assert_eq!(short_dir("/home/u", "/home/u", 24), "~");
        assert_eq!(short_dir("/home/u/src", "/home/u", 24), "~/src");
        assert_eq!(short_dir("/home/ux/src", "/home/u", 24), "/h/ux/src");
        assert_eq!(
            short_dir("/home/u/src", "", 24),
            "/h/u/src",
            "empty HOME must not match everything"
        );
    }

    #[test]
    fn outer_components_shrink_and_the_last_two_stay() {
        assert_eq!(
            short_dir("/home/u/Developer/x/terraform-modules/mod-a", "/home/u", 40),
            "~/D/x/terraform-modules/mod-a"
        );
        assert_eq!(
            short_dir("/home/u/.config/nvim/lua", "/home/u", 40),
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

    /// Bug caught: a tab or newline in a directory name breaks the meta/command split.
    #[test]
    fn control_characters_in_dirs_become_spaces() {
        assert!(!short_dir("/a\tb\n/c", "", 24).contains(['\t', '\n']));
    }
}
