//! The picker's state: query, mode, ranked rows and the selected row. No terminal I/O in
//! here, so keys and rows test without a pty.
//!
//! The history is folded once per scope (all, here) and ranked again on every change of the
//! query or the mode, so a keystroke costs a fuzzy match and a sort, no exec and no file read.

use std::collections::HashMap;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

use crate::editor::{Edit, LineEditor};
use crate::item::{self, AGE_WIDTH};
use crate::rank::{Folded, Params, Ranked, Scope, fold, matched_bytes, rank_folded};
use crate::record::Record;

const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

pub enum Flow<'a> {
    Go,
    Accept(&'a str),
    Abort,
}

pub struct Picker<'a> {
    records: Vec<Record<'a>>,
    cwd: PathBuf,
    home: String,
    /// Fixed at open: ages and recency stay put while the picker is up.
    now: i64,
    params: Params,
    query: LineEditor,
    /// First column of the query that shows, when it is wider than the area.
    query_scroll: usize,
    folds: HashMap<Scope, Folded<'a>>,
    ranked: Vec<Ranked<'a>>,
    sel: usize,
    top: usize,
    /// Query or mode changed since `ranked` was computed.
    dirty: bool,
}

impl<'a> Picker<'a> {
    pub fn new(
        records: Vec<Record<'a>>,
        cwd: PathBuf,
        home: String,
        params: Params,
        query: String,
        now: i64,
    ) -> Self {
        let mut p = Picker {
            records,
            cwd,
            home,
            now,
            params,
            query: LineEditor::new(query),
            query_scroll: 0,
            folds: HashMap::new(),
            ranked: Vec::new(),
            sel: 0,
            top: 0,
            dirty: true,
        };
        p.sync();
        p
    }

    /// Re-rank if the query or mode changed. Callers sync before anything that reads
    /// `ranked`, so a burst like "git" + Down + Enter in one read acts on fresh results.
    fn sync(&mut self) {
        if !self.dirty {
            return;
        }
        let scope = self.params.mode.scope();
        let (records, cwd) = (&self.records, &self.cwd);
        let folded = self
            .folds
            .entry(scope)
            .or_insert_with(|| fold(records, cwd, scope));
        self.ranked = rank_folded(folded, self.query.as_str(), &self.params, self.now);
        self.sel = 0;
        self.top = 0;
        self.dirty = false;
    }

    pub fn key(&mut self, k: KeyEvent) -> Flow<'a> {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Esc => return Flow::Abort,
            KeyCode::Char('g') if ctrl => return Flow::Abort,
            // Like a shell prompt: the first Ctrl+C drops what you typed, the next one leaves.
            KeyCode::Char('c') if ctrl => {
                if self.query.is_empty() {
                    return Flow::Abort;
                }
                self.query.clear();
                self.dirty = true;
            }
            KeyCode::Enter => {
                self.sync();
                return self
                    .ranked
                    .get(self.sel)
                    .map_or(Flow::Abort, |r| Flow::Accept(r.cand.cmd));
            }
            KeyCode::Char('r') if ctrl => {
                self.params.mode = self.params.mode.next();
                self.dirty = true;
            }
            KeyCode::Up | KeyCode::BackTab => self.step(-1),
            KeyCode::Char('p') if ctrl => self.step(-1),
            KeyCode::Down | KeyCode::Tab => self.step(1),
            KeyCode::Char('n') if ctrl => self.step(1),
            code => {
                if let Some(edit) = edit_for(code, ctrl, alt) {
                    self.dirty |= self.query.apply(edit);
                } else if let KeyCode::Char(c) = code
                    && !ctrl
                    && !alt
                {
                    self.query.insert(c);
                    self.dirty = true;
                }
            }
        }
        Flow::Go
    }

    fn step(&mut self, by: isize) {
        self.sync();
        let last = self.ranked.len().saturating_sub(1);
        self.sel = self.sel.saturating_add_signed(by).min(last);
    }

    /// `h` rows of text for an area `cols` wide, and the column of the text cursor on the
    /// first row. Layout, like fzf --layout=reverse: prompt, count, then results.
    pub fn lines(&mut self, h: usize, cols: usize) -> (Vec<String>, usize) {
        self.sync();
        let usable = cols.saturating_sub(1).max(1);
        let rows = h.saturating_sub(2);
        if self.sel < self.top {
            self.top = self.sel;
        } else if rows > 0 && self.sel >= self.top + rows {
            self.top = self.sel + 1 - rows;
        }

        let prompt = format!("{}> ", self.params.mode.name());
        let avail = usable.saturating_sub(prompt.len());
        let (q, query_col) = query_view(&self.query, &mut self.query_scroll, avail);
        let mut out = vec![format!("\x1b[1;34m{prompt}{RESET}{q}")];
        out.push(format!("{DIM}  {}{RESET}", self.ranked.len()));
        for i in 0..rows {
            let idx = self.top + i;
            out.push(
                self.ranked
                    .get(idx)
                    .map_or_else(String::new, |r| self.row(r, idx == self.sel, usable)),
            );
        }
        out.truncate(h);
        (out, prompt.len() + query_col)
    }

    /// One result: marker, command (left), age and dir (right, dim). Exactly `usable`
    /// columns wide so the selected row's background reaches the edge.
    fn row(&self, r: &Ranked, selected: bool, usable: usize) -> String {
        let (cmd_w, dir_w) = columns(usable);
        // fzf's default dark theme again: hl 108, hl+ 151 on fg+ 254.
        let hits = matched_bytes(self.query.as_str(), &self.params, r.cand.cmd);
        let marks = if selected {
            Marks {
                at: &hits,
                on: "\x1b[38;5;151m",
                off: "\x1b[38;5;254m",
            }
        } else {
            Marks {
                at: &hits,
                on: "\x1b[38;5;108m",
                off: "\x1b[39m",
            }
        };
        let cmd = fit_marked(r.cand.cmd, cmd_w, &marks);
        let meta = match dir_w {
            Some(dir_w) => {
                let m = item::meta(r, self.now, &self.home, dir_w);
                format!(" {DIM}{}{RESET}", fit(&m, AGE_WIDTH + 1 + dir_w))
            }
            None => String::new(),
        };
        if selected {
            // Same colors as fzf's default dark theme: bg+ 236, fg+ 254, pointer 161.
            let bg = "\x1b[48;5;236m";
            format!("{bg}\x1b[38;5;161m> \x1b[38;5;254m{cmd}{meta}{RESET}")
        } else {
            format!("  {cmd}{meta}")
        }
    }
}

/// The edit a key makes to the query, readline style. None for keys that are not edits.
fn edit_for(code: KeyCode, ctrl: bool, alt: bool) -> Option<Edit> {
    use KeyCode::{Backspace, Char, Delete, End, Home, Left, Right};
    Some(match (code, ctrl, alt) {
        (Char('a'), true, false) | (Home, _, _) => Edit::Home,
        (Char('e'), true, false) | (End, _, _) => Edit::End,
        (Char('b'), true, false) | (Left, false, false) => Edit::Left,
        (Char('f'), true, false) | (Right, false, false) => Edit::Right,
        // Option+Left and Ctrl+Left, the word moves on macOS and in most terminals.
        (Char('b'), false, true) | (Left, true, _) | (Left, _, true) => Edit::WordLeft,
        (Char('f'), false, true) | (Right, true, _) | (Right, _, true) => Edit::WordRight,
        (Backspace, false, false) | (Char('h'), true, false) => Edit::Backspace,
        // Option+Backspace sends ESC DEL, which crossterm reads as Backspace with ALT.
        (Backspace, _, true) => Edit::KillWordBack,
        (Char('w'), true, false) => Edit::KillBlankWordBack,
        (Delete, false, false) | (Char('d'), true, false) => Edit::Delete,
        (Char('d'), false, true) => Edit::KillWordForward,
        (Char('k'), true, false) => Edit::KillToEnd,
        (Char('u'), true, false) => Edit::KillToStart,
        _ => return None,
    })
}

/// A control character or newline as it shows: ↵ for a newline, a space for the rest, so
/// text can never move the cursor or restyle the screen.
fn shown(c: char) -> char {
    match c {
        '\n' => '↵',
        c if c.is_control() => ' ',
        c => c,
    }
}

fn cell_width(c: char) -> usize {
    shown(c).width().unwrap_or(0)
}

/// One character of the query as it shows.
struct Cell {
    ch: char,
    start: usize,
    width: usize,
}

/// The query as cells, its total width in columns, and the column of the cursor.
fn query_cells(q: &LineEditor) -> (Vec<Cell>, usize, usize) {
    let mut cells = Vec::new();
    let mut col = 0;
    let mut cursor_col = 0;
    for (i, c) in q.as_str().char_indices() {
        if i == q.cursor() {
            cursor_col = col;
        }
        let width = cell_width(c);
        cells.push(Cell {
            ch: shown(c),
            start: col,
            width,
        });
        col += width;
    }
    if q.cursor() == q.as_str().len() {
        cursor_col = col;
    }
    (cells, col, cursor_col)
}

/// The first column to show: `scroll` itself while the cursor cell (`need` columns from
/// `cursor_col`) fits in `avail`, else just far enough to bring it in. The blank cell after
/// the text always counts, so leaving the end does not shift the text.
fn scroll_to_cursor(
    scroll: usize,
    cursor_col: usize,
    need: usize,
    total: usize,
    avail: usize,
) -> usize {
    let scroll = scroll.min((total + 1).max(cursor_col + need).saturating_sub(avail));
    if cursor_col < scroll {
        cursor_col
    } else if cursor_col + need > scroll + avail {
        cursor_col + need - avail
    } else {
        scroll
    }
}

/// What shows of the query in `avail` columns, and the column of the cursor inside them.
/// `scroll` is the first column shown. It moves only when the cursor would leave the view,
/// so the text holds still while you move inside it.
fn query_view(q: &LineEditor, scroll: &mut usize, avail: usize) -> (String, usize) {
    if avail == 0 {
        return (String::new(), 0);
    }
    let (cells, total, cursor_col) = query_cells(q);
    // The cursor sits on a cell, or on the blank after the text: at least one column.
    let need = cells
        .iter()
        .find(|c| c.start == cursor_col)
        .map_or(1, |c| c.width.max(1));
    *scroll = scroll_to_cursor(*scroll, cursor_col, need, total, avail);
    let (mut out, mut at) = (String::new(), *scroll);
    for cell in cells {
        if cell.start < *scroll {
            continue;
        }
        if cell.start + cell.width > *scroll + avail {
            break;
        }
        // A wide char cut by the left edge leaves its column blank.
        out.extend(std::iter::repeat_n(' ', cell.start - at));
        out.push(cell.ch);
        at = cell.start + cell.width;
    }
    (out, cursor_col - *scroll)
}

/// Widths of the command and, if there is room, the directory column in a row `usable` columns
/// wide. The row is the pointer (2), the command, a space, then the meta. The directory takes
/// a third of the row, but the command keeps at least 12 columns, or the meta goes.
fn columns(usable: usize) -> (usize, Option<usize>) {
    let dir_w = item::dir_width(usable);
    let meta_w = AGE_WIDTH + 1 + dir_w;
    match usable.checked_sub(2 + 1 + meta_w) {
        Some(cmd_w) if cmd_w >= 12 => (cmd_w, Some(dir_w)),
        _ => (usable.saturating_sub(2), None),
    }
}

/// Characters to color: their byte offsets in the text, the escape that starts the color and
/// the one that ends it.
struct Marks<'m> {
    at: &'m [u32],
    on: &'m str,
    off: &'m str,
}

const NO_MARKS: Marks<'static> = Marks {
    at: &[],
    on: "",
    off: "",
};

/// Text cut to `w` display columns, with newline shown as ↵ and other control characters
/// (ESC, tab, CR) as spaces so a command can never move the cursor or restyle the screen.
/// Returns the text and its width. A cut ends in …, never colored.
fn clip(s: &str, w: usize, marks: &Marks) -> (String, usize) {
    // shortcut: width is per char, so ZWJ emoji sequences and some combining marks are off
    // by a column or two. Worst case is a ragged right edge, not a wrapped row.
    let total: usize = s.chars().map(cell_width).sum();
    let (budget, cut) = if total <= w {
        (w, false)
    } else {
        (w.saturating_sub(1), true)
    };
    let (mut out, mut used, mut lit) = (String::new(), 0, false);
    for (i, c) in s.char_indices() {
        if used + cell_width(c) > budget {
            break;
        }
        let hit = marks.at.contains(&(i as u32));
        if hit != lit {
            out.push_str(if hit { marks.on } else { marks.off });
            lit = hit;
        }
        out.push(shown(c));
        used += cell_width(c);
    }
    if lit {
        out.push_str(marks.off);
    }
    if cut && w > 0 {
        out.push('…');
        used += 1;
    }
    (out, used)
}

/// `clip`, then spaces up to exactly `w` columns.
fn fit_marked(s: &str, w: usize, marks: &Marks) -> String {
    let (mut out, used) = clip(s, w, marks);
    out.extend(std::iter::repeat_n(' ', w.saturating_sub(used)));
    out
}

fn fit(s: &str, w: usize) -> String {
    fit_marked(s, w, &NO_MARKS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    const NOW: i64 = 1_800_000_000;

    fn picker<'a>(records: Vec<Record<'a>>, cwd: &str, query: &str) -> Picker<'a> {
        Picker::new(
            records,
            cwd.into(),
            "/h".into(),
            Params::default(),
            query.into(),
            NOW,
        )
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn press(p: &mut Picker, code: KeyCode) -> bool {
        matches!(p.key(KeyEvent::from(code)), Flow::Go)
    }

    fn top(p: &mut Picker) -> Option<String> {
        match p.key(KeyEvent::from(KeyCode::Enter)) {
            Flow::Accept(cmd) => Some(cmd.to_owned()),
            _ => None,
        }
    }

    /// Bug caught: a burst "git" + Enter read in one batch accepts the row of the
    /// previous query, because the re-rank waits for the end of the batch.
    #[test]
    fn enter_in_the_same_batch_as_typing_accepts_the_new_results() {
        let records = vec![
            Record {
                ts: NOW - 10,
                cwd: "/a",
                cmd: "zzz newest",
            },
            Record {
                ts: NOW - 900_000,
                cwd: "/a",
                cmd: "git status",
            },
        ];
        let mut p = picker(records, "/a", "");
        assert_eq!(p.ranked[0].cand.cmd, "zzz newest");
        for c in "git".chars() {
            p.key(key(c));
        }
        assert_eq!(top(&mut p).as_deref(), Some("git status"));
    }

    /// Bug caught: Ctrl+R skips a mode, goes the wrong way, or the cached fold of one mode
    /// answers for another (Here must drop the far command, Global must bring it back).
    #[test]
    fn ctrl_r_cycles_global_dir_here_and_back() {
        let records = vec![
            Record {
                ts: NOW - 500,
                cwd: "/w/b",
                cmd: "zebra near",
            },
            Record {
                ts: NOW - 10,
                cwd: "/w/a",
                cmd: "zebra far",
            },
        ];
        let mut p = picker(records, "/w/b", "zebra");
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push((
                p.params.mode.name(),
                p.ranked.iter().map(|r| r.cand.cmd).collect::<Vec<_>>(),
            ));
            p.key(ctrl('r'));
            p.sync();
        }
        assert_eq!(
            seen,
            [
                ("global".to_owned(), vec!["zebra far", "zebra near"]),
                ("dir".to_owned(), vec!["zebra near", "zebra far"]),
                ("here".to_owned(), vec!["zebra near"]),
                ("global".to_owned(), vec!["zebra far", "zebra near"]),
            ]
        );
    }

    /// Bug caught: Esc or Ctrl+G does not abort, or Enter on an empty list "accepts"
    /// something.
    #[test]
    fn esc_and_ctrl_g_abort_and_enter_on_no_match_aborts() {
        let records = vec![Record {
            ts: NOW,
            cwd: "/a",
            cmd: "ls",
        }];
        for k in [KeyEvent::from(KeyCode::Esc), ctrl('g')] {
            assert!(matches!(
                picker(records.clone(), "/a", "zz").key(k),
                Flow::Abort
            ));
        }
        let mut p = picker(records, "/a", "zzzz");
        assert_eq!(top(&mut p), None);
    }

    /// Bug caught: Ctrl+C leaves at once and throws away what you typed (or never leaves):
    /// the first press must clear a query, the next one aborts, and an empty query aborts
    /// at the first.
    #[test]
    fn ctrl_c_clears_a_query_first_and_aborts_on_an_empty_one() {
        let records = vec![Record {
            ts: NOW,
            cwd: "/a",
            cmd: "ls",
        }];
        let mut p = picker(records.clone(), "/a", "ls");
        assert!(matches!(p.key(ctrl('c')), Flow::Go));
        assert_eq!(p.query.as_str(), "");
        p.sync();
        assert_eq!(
            p.ranked.len(),
            1,
            "the cleared query lists everything again"
        );
        assert!(matches!(p.key(ctrl('c')), Flow::Abort));
        assert!(matches!(
            picker(records, "/a", "").key(ctrl('c')),
            Flow::Abort
        ));
    }

    /// Bug caught: a key edits at the end of the line instead of at the cursor, or one of
    /// the readline keys is not bound (or is bound to the wrong edit). Alt keys arrive from
    /// a terminal as ESC + key, which crossterm reports with the ALT modifier.
    #[test]
    fn keys_edit_the_query_at_the_cursor_like_readline() {
        let alt = |code| KeyEvent::new(code, KeyModifiers::ALT);
        let plain = |code| KeyEvent::from(code);
        let cases: Vec<(&str, Vec<KeyEvent>, &str)> = vec![
            (
                "Left inserts before the cursor",
                vec![plain(KeyCode::Left), key('X')],
                "abXc",
            ),
            (
                "Ctrl-B and Ctrl-F",
                vec![ctrl('b'), ctrl('b'), ctrl('f'), key('X')],
                "abXc",
            ),
            (
                "Ctrl-A and Home",
                vec![ctrl('a'), key('X'), plain(KeyCode::Home), key('Y')],
                "YXabc",
            ),
            (
                "Ctrl-E and End",
                vec![
                    ctrl('a'),
                    ctrl('e'),
                    key('X'),
                    plain(KeyCode::Home),
                    plain(KeyCode::End),
                    key('Y'),
                ],
                "abcXY",
            ),
            (
                "Delete and Ctrl-D delete under the cursor",
                vec![ctrl('a'), plain(KeyCode::Delete), ctrl('d')],
                "c",
            ),
            (
                "Backspace",
                vec![plain(KeyCode::Left), plain(KeyCode::Backspace)],
                "ac",
            ),
            ("Ctrl-H is Backspace", vec![ctrl('h')], "ab"),
            (
                "Ctrl-K kills to the end",
                vec![ctrl('a'), plain(KeyCode::Right), ctrl('k')],
                "a",
            ),
            (
                "Ctrl-U kills to the start",
                vec![plain(KeyCode::Left), ctrl('u')],
                "c",
            ),
            (
                "Alt-Backspace kills a word",
                vec![alt(KeyCode::Backspace)],
                "",
            ),
            (
                "Alt-B then Alt-F",
                vec![alt(KeyCode::Char('b')), alt(KeyCode::Char('f')), key('X')],
                "abcX",
            ),
            (
                "Alt-D kills forward",
                vec![ctrl('a'), alt(KeyCode::Char('d'))],
                "",
            ),
            (
                "Ctrl-Left and Alt-Left move by word",
                vec![
                    KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
                    key('X'),
                ],
                "Xabc",
            ),
            ("Ctrl-D at the end does nothing", vec![ctrl('d')], "abc"),
            ("Alt-x is not text", vec![alt(KeyCode::Char('x'))], "abc"),
        ];
        for (name, keys, want) in cases {
            let mut p = picker(vec![], "/a", "abc");
            for k in keys {
                assert!(matches!(p.key(k), Flow::Go), "{name}");
            }
            assert_eq!(p.query.as_str(), want, "{name}");
        }
        // Ctrl-D on an empty query is not "end of input": it must not abort.
        let mut empty = picker(vec![], "/a", "");
        assert!(matches!(empty.key(ctrl('d')), Flow::Go));
    }

    /// Bug caught: the terminal cursor is drawn at the char count, not the display column
    /// (wide characters), or it leaves the area when the query is wider than the area, or the
    /// text jumps around while the cursor moves inside it.
    #[test]
    fn the_cursor_is_drawn_at_its_display_column_and_stays_in_view() {
        let prompt = "global> ".len();
        let mut p = picker(vec![], "/a", "日本語");
        assert_eq!(p.lines(5, 40).1, prompt + 6);
        p.key(KeyEvent::from(KeyCode::Left));
        assert_eq!(p.lines(5, 40).1, prompt + 4, "before the last wide char");

        // 100 columns of query in a 23 column area (prompt 8, usable 22, 14 for the query).
        let mut p = picker(vec![], "/a", &"abcdefghij".repeat(10));
        let (lines, col) = p.lines(5, 23);
        assert_eq!(col, prompt + 13, "cursor on the last query column");
        assert!(lines[0].ends_with("ghij"), "the end shows: {:?}", lines[0]);
        for _ in 0..5 {
            p.key(KeyEvent::from(KeyCode::Left));
        }
        let (lines, col) = p.lines(5, 23);
        assert_eq!(
            col,
            prompt + 8,
            "the text holds still while the cursor moves inside it"
        );
        assert!(lines[0].ends_with("ghij"));
        p.key(ctrl('a'));
        let (lines, col) = p.lines(5, 23);
        assert_eq!(col, prompt, "Home scrolls back to the start");
        assert!(lines[0].contains("abcdefghijabc"), "{:?}", lines[0]);
    }

    /// Bug caught: the selection runs off either end of the list (underflow on Up at the
    /// top) or a new query keeps a stale selection index.
    #[test]
    fn selection_clamps_at_both_ends_and_resets_on_a_new_query() {
        let records = vec![
            Record {
                ts: NOW - 3,
                cwd: "/a",
                cmd: "a1",
            },
            Record {
                ts: NOW - 2,
                cwd: "/a",
                cmd: "a2",
            },
            Record {
                ts: NOW - 1,
                cwd: "/a",
                cmd: "b3",
            },
        ];
        let mut p = picker(records, "/a", "");
        press(&mut p, KeyCode::Up);
        assert_eq!(p.sel, 0);
        for _ in 0..9 {
            p.key(ctrl('n'));
        }
        assert_eq!(p.sel, 2);
        p.key(key('a'));
        p.sync();
        assert_eq!(p.sel, 0);
    }

    /// Bug caught: Ctrl-W eats the whole query, or stops inside the word.
    #[test]
    fn ctrl_w_deletes_the_last_word_only() {
        let mut p = picker(vec![], "/a", "git  status ");
        p.key(ctrl('w'));
        assert_eq!(p.query.as_str(), "git  ");
        p.key(ctrl('w'));
        assert_eq!(p.query.as_str(), "");
        p.key(ctrl('w'));
        press(&mut p, KeyCode::Backspace);
        assert_eq!(p.query.as_str(), "");
    }

    /// Bug caught: a row wider than the terminal wraps and tears the inline area, or a raw
    /// ESC / newline in a command reaches the tty.
    #[test]
    fn rows_fit_the_width_and_carry_no_control_bytes() {
        for w in [0, 1, 2, 5, 10] {
            let nasty = "a\x1b[31mred\nsecond\tline 日本語日本語 🦀🦀🦀";
            let f = fit(nasty, w);
            assert_eq!(UnicodeWidthStr::width(f.as_str()), w, "width {w}: {f:?}");
            assert!(!f.contains(|c: char| c.is_control()));
        }
        assert_eq!(clip("a\nb", 10, &NO_MARKS).0, "a↵b");
    }

    /// Bug caught: the directory column pushes a row past the terminal edge at some width, or
    /// squeezes the command below 12 columns instead of dropping the meta.
    #[test]
    fn the_columns_fill_the_row_and_the_command_keeps_priority() {
        for usable in 1..=300 {
            match columns(usable) {
                (cmd_w, Some(dir_w)) => {
                    assert!(cmd_w >= 12, "{usable}: command {cmd_w} columns");
                    assert_eq!(2 + cmd_w + 1 + AGE_WIDTH + 1 + dir_w, usable);
                }
                (cmd_w, None) => assert_eq!(cmd_w, usable.saturating_sub(2)),
            }
        }
    }

    /// Bug caught: a deep path, wide characters or an imported row (empty meta) make a row
    /// wider or narrower than the area at some terminal width.
    #[test]
    fn every_row_is_exactly_the_usable_width_at_every_terminal_width() {
        let deep = "/h/日本語/とても長いディレクトリ名/さらに長い/tmp.m5numpwuo0";
        let records = vec![
            Record {
                ts: NOW - 5,
                cwd: deep,
                cmd: "echo 日本語 🦀 \x1b[31m end",
            },
            Record {
                ts: 0,
                cwd: "",
                cmd: "imported line",
            },
        ];
        let strip = |l: &str| {
            let mut out = String::new();
            let mut chars = l.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    chars.by_ref().find(|c| c.is_ascii_alphabetic());
                } else {
                    out.push(c);
                }
            }
            out
        };
        for cols in 4..=220 {
            let mut p = picker(records.clone(), "/", "");
            let (lines, _) = p.lines(6, cols);
            for line in &lines[2..4] {
                let width = UnicodeWidthStr::width(strip(line).as_str());
                assert_eq!(width, cols - 1, "{cols} columns: {line:?}");
            }
        }
    }

    /// Bug caught: the highlight lands on the wrong cells after a wide character (char vs byte
    /// offsets), or its color runs on past the match into the rest of the row or past a cut.
    #[test]
    fn matched_characters_and_only_they_are_highlighted() {
        // The text between each color-on escape and the next escape of any kind.
        let lit = |line: &str, on: &str| -> Vec<String> {
            line.split(on)
                .skip(1)
                .map(|rest| rest.split('\x1b').next().unwrap_or("").to_owned())
                .collect()
        };
        let records = vec![
            Record {
                ts: NOW - 5,
                cwd: "/a",
                cmd: "日本 granted sso",
            },
            Record {
                ts: NOW - 9,
                cwd: "/a",
                cmd: "grab",
            },
        ];
        let mut p = picker(records.clone(), "/a", "gra");
        let (lines, _) = p.lines(4, 80);
        let (selected, other) = (&lines[2], &lines[3]);
        assert_eq!(p.ranked[0].cand.cmd, "grab", "start of line ranks first");
        assert_eq!(lit(selected, "\x1b[38;5;151m"), ["gra"]);
        assert_eq!(lit(other, "\x1b[38;5;108m"), ["gra"]);
        assert!(
            other.contains("gra\x1b[39mnted"),
            "the color ends right after the match: {other:?}"
        );

        // Cut inside the match: "日本 g…" at 7 columns. The color closes before the …
        let (cut, _) = clip(
            "日本 granted",
            7,
            &Marks {
                at: &[7, 8, 9],
                on: "<",
                off: ">",
            },
        );
        assert_eq!(cut, "日本 <g>…");
    }

    /// Bug caught: the selected row or the scroll window ends up off screen.
    #[test]
    fn selection_stays_inside_the_window_and_every_line_fits() {
        let names: Vec<String> = (0..50).map(|i| format!("c{i}")).collect();
        let records: Vec<_> = (0..50)
            .map(|i| Record {
                ts: i + 1,
                cwd: "/a",
                cmd: "cmd",
            })
            .chain(names.iter().enumerate().map(|(i, n)| Record {
                ts: 100 + i as i64,
                cwd: "/a",
                cmd: n,
            }))
            .collect();
        let mut p = picker(records, "/a", "");
        for _ in 0..30 {
            press(&mut p, KeyCode::Down);
        }
        let (lines, _) = p.lines(8, 60);
        assert_eq!(lines.len(), 8);
        let selected = |l: &String| l.contains("\x1b[48;5;236m");
        assert_eq!(lines.iter().filter(|l| selected(l)).count(), 1);
        for _ in 0..200 {
            press(&mut p, KeyCode::Up);
        }
        let (lines, _) = p.lines(8, 60);
        assert!(
            selected(&lines[2]),
            "back at the top: first result is selected"
        );
    }
}
