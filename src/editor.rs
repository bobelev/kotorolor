//! The query line: text and a cursor, edited with readline's Emacs keys. No terminal here,
//! so every edit tests as a pure function.
//!
//! Words follow readline: Alt-B, Alt-F, Alt-D and Alt-Backspace see letters and digits as a
//! word, anything else as a gap. Ctrl-W is bash's unix-word-rubout, which sees everything
//! between blanks as a word, so "alpha-beta" is one word to it and three to Alt-Backspace.
//!
//! shortcut: the cursor steps by `char`, not by grapheme, so a combining mark or a ZWJ emoji
//! takes more than one Left or Backspace. A query rarely holds one. Use unicode-segmentation
//! (already in the tree through crossterm) if that changes.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    /// Delete the char before the cursor.
    Backspace,
    /// Delete the char under the cursor.
    Delete,
    /// Delete back to the start of the word (letters and digits).
    KillWordBack,
    /// Delete back to the start of the blank separated word.
    KillBlankWordBack,
    /// Delete forward to the end of the word.
    KillWordForward,
    KillToEnd,
    KillToStart,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LineEditor {
    text: String,
    /// Byte offset of the cursor, always on a char boundary.
    cursor: usize,
}

impl LineEditor {
    /// The cursor starts at the end.
    pub fn new(text: String) -> Self {
        LineEditor {
            cursor: text.len(),
            text,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Byte offset of the cursor.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn clear(&mut self) {
        *self = LineEditor::default();
    }

    pub fn insert(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Applies one edit. True when the text changed (a move changes only the cursor).
    pub fn apply(&mut self, edit: Edit) -> bool {
        let at = self.cursor;
        let alnum = char::is_alphanumeric;
        let not_blank = |c: char| !c.is_whitespace();
        match edit {
            Edit::Left => self.cursor = self.step_left(at),
            Edit::Right => self.cursor = self.step_right(at),
            Edit::WordLeft => self.cursor = self.word_left(at, alnum),
            Edit::WordRight => self.cursor = self.word_right(at, alnum),
            Edit::Home => self.cursor = 0,
            Edit::End => self.cursor = self.text.len(),
            Edit::Backspace => return self.cut(self.step_left(at), at),
            Edit::Delete => return self.cut(at, self.step_right(at)),
            Edit::KillWordBack => return self.cut(self.word_left(at, alnum), at),
            Edit::KillBlankWordBack => return self.cut(self.word_left(at, not_blank), at),
            Edit::KillWordForward => return self.cut(at, self.word_right(at, alnum)),
            Edit::KillToEnd => return self.cut(at, self.text.len()),
            Edit::KillToStart => return self.cut(0, at),
        }
        false
    }

    /// Removes `from..to` and leaves the cursor at `from` if it was inside.
    fn cut(&mut self, from: usize, to: usize) -> bool {
        if from == to {
            return false;
        }
        self.text.drain(from..to);
        self.cursor = from;
        true
    }

    fn step_left(&self, at: usize) -> usize {
        at - self.text[..at]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8)
    }

    fn step_right(&self, at: usize) -> usize {
        at + self.text[at..].chars().next().map_or(0, char::len_utf8)
    }

    /// Start of the word before `at`: skip gap chars going left, then word chars.
    fn word_left(&self, at: usize, is_word: impl Fn(char) -> bool) -> usize {
        let head = &self.text[..at];
        let gap = head.trim_end_matches(|c| !is_word(c));
        gap.trim_end_matches(&is_word).len()
    }

    /// End of the word after `at`: skip gap chars going right, then word chars.
    fn word_right(&self, at: usize, is_word: impl Fn(char) -> bool) -> usize {
        let tail = &self.text[at..];
        let word = tail.trim_start_matches(|c| !is_word(c));
        let rest = word.trim_start_matches(&is_word);
        self.text.len() - rest.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "ab|cd": the text with the cursor shown as a bar.
    fn at(shown: &str) -> LineEditor {
        let cursor = shown.find('|').expect("a | marks the cursor");
        LineEditor {
            text: shown.replacen('|', "", 1),
            cursor,
        }
    }

    fn shown(e: &LineEditor) -> String {
        let mut s = e.text.clone();
        s.insert(e.cursor, '|');
        s
    }

    fn run(start: &str, edit: Edit) -> (String, bool) {
        let mut e = at(start);
        let changed = e.apply(edit);
        (shown(&e), changed)
    }

    /// Bug caught: a move or a delete at either end of the line panics (underflow) or
    /// reports a change that did not happen, which would re-rank for nothing.
    #[test]
    fn edits_at_the_ends_do_nothing() {
        for (start, edit) in [
            ("|abc", Edit::Left),
            ("|abc", Edit::Backspace),
            ("|abc", Edit::WordLeft),
            ("|abc", Edit::KillWordBack),
            ("|abc", Edit::KillBlankWordBack),
            ("|abc", Edit::KillToStart),
            ("|abc", Edit::Home),
            ("abc|", Edit::Right),
            ("abc|", Edit::Delete),
            ("abc|", Edit::WordRight),
            ("abc|", Edit::KillWordForward),
            ("abc|", Edit::KillToEnd),
            ("abc|", Edit::End),
            ("|", Edit::Delete),
            ("|", Edit::Backspace),
        ] {
            assert_eq!(
                run(start, edit),
                (start.to_owned(), false),
                "{start} {edit:?}"
            );
        }
    }

    #[test]
    fn single_char_moves_and_deletes() {
        assert_eq!(run("ab|cd", Edit::Left), ("a|bcd".into(), false));
        assert_eq!(run("ab|cd", Edit::Right), ("abc|d".into(), false));
        assert_eq!(run("ab|cd", Edit::Home), ("|abcd".into(), false));
        assert_eq!(run("ab|cd", Edit::End), ("abcd|".into(), false));
        assert_eq!(run("ab|cd", Edit::Backspace), ("a|cd".into(), true));
        assert_eq!(run("ab|cd", Edit::Delete), ("ab|d".into(), true));
        assert_eq!(run("ab|cd", Edit::KillToEnd), ("ab|".into(), true));
        assert_eq!(run("ab|cd", Edit::KillToStart), ("|cd".into(), true));
    }

    /// Bug caught: forward word lands on the start of the next word (vim's w) instead of
    /// the end of this one (readline's M-f), or a word stops at a dot or dash wrongly.
    #[test]
    fn words_are_letters_and_digits_and_forward_goes_to_the_end() {
        assert_eq!(
            run("|foo.bar baz", Edit::WordRight),
            ("foo|.bar baz".into(), false)
        );
        assert_eq!(
            run("foo|.bar baz", Edit::WordRight),
            ("foo.bar| baz".into(), false)
        );
        assert_eq!(
            run("foo.bar| baz", Edit::WordRight),
            ("foo.bar baz|".into(), false)
        );
        assert_eq!(
            run("foo.bar baz|", Edit::WordLeft),
            ("foo.bar |baz".into(), false)
        );
        assert_eq!(
            run("foo.bar |baz", Edit::WordLeft),
            ("foo.|bar baz".into(), false)
        );
        assert_eq!(
            run("foo.bar b|az", Edit::WordLeft),
            ("foo.bar |baz".into(), false)
        );
        assert_eq!(
            run("a1_b2|", Edit::WordLeft),
            ("a1_|b2".into(), false),
            "underscore is a gap"
        );
    }

    /// Bug caught: Alt-D eats the blanks after the word (what a "to next word start"
    /// delete does) or Alt-Backspace takes the whole blank separated word.
    #[test]
    fn kill_word_forward_stops_at_the_word_end_and_back_stops_at_the_gap() {
        assert_eq!(
            run("|git  commit -m", Edit::KillWordForward),
            ("|  commit -m".into(), true)
        );
        assert_eq!(
            run("git |  commit -m", Edit::KillWordForward),
            ("git | -m".into(), true)
        );
        assert_eq!(
            run("git commit -m|", Edit::KillWordBack),
            ("git commit -|".into(), true)
        );
        assert_eq!(
            run("git commit --am|end", Edit::KillWordBack),
            ("git commit --|end".into(), true)
        );
        assert_eq!(
            run("git commit   |", Edit::KillWordBack),
            ("git |".into(), true)
        );
    }

    /// Bug caught: Ctrl-W stops at a dash like Alt-Backspace does, or leaves the blanks
    /// before the word behind. bash's unix-word-rubout takes everything up to the blank.
    #[test]
    fn ctrl_w_takes_the_blank_separated_word() {
        assert_eq!(
            run("git  status |", Edit::KillBlankWordBack),
            ("git  |".into(), true)
        );
        assert_eq!(
            run("git alpha-be|ta", Edit::KillBlankWordBack),
            ("git |ta".into(), true)
        );
        assert_eq!(run("git  |", Edit::KillBlankWordBack), ("|".into(), true));
    }

    /// Bug caught: a byte offset lands inside a multibyte char (panic in the next slice),
    /// or the cursor moves by bytes instead of chars.
    #[test]
    fn multibyte_text_is_edited_by_chars() {
        assert_eq!(run("日本|語", Edit::Left), ("日|本語".into(), false));
        assert_eq!(run("日本|語", Edit::Right), ("日本語|".into(), false));
        assert_eq!(run("日本|語", Edit::Backspace), ("日|語".into(), true));
        assert_eq!(run("日本|語", Edit::Delete), ("日本|".into(), true));
        assert_eq!(
            run("héllo wörld|", Edit::WordLeft),
            ("héllo |wörld".into(), false)
        );
        assert_eq!(
            run("héllo| wörld", Edit::WordRight),
            ("héllo wörld|".into(), false)
        );
        assert_eq!(
            run("héllo wör|ld", Edit::KillWordBack),
            ("héllo |ld".into(), true)
        );
    }

    #[test]
    fn insert_goes_at_the_cursor_and_moves_it() {
        let mut e = at("ab|cd");
        e.insert('日');
        e.insert('x');
        assert_eq!(shown(&e), "ab日x|cd");
        let mut e = LineEditor::new("seed".into());
        e.insert('!');
        assert_eq!(shown(&e), "seed!|");
    }
}
