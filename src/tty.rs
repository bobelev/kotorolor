//! The terminal side of the picker: raw mode, an inline area under the cursor, and the way
//! back to a cooked terminal.
//!
//! bash captures our stdout with $(...), so the UI goes to /dev/tty. The area is reserved
//! with relative moves only: crossterm::cursor::position() writes its query to stdout, where
//! the capture would swallow it (ratatui's inline viewport calls it at start).

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crossterm::cursor::{Hide, MoveToColumn, MoveUp, Show};
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, disable_raw_mode,
    enable_raw_mode, size,
};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;

/// The terminal we draw to, from raw mode on until `restore` takes it. Some means the
/// terminal is ours and needs giving back. The lock keeps a frame whole: a restore never
/// lands inside one. Critical sections do I/O only.
static LIVE: Mutex<Option<File>> = Mutex::new(None);

fn live() -> MutexGuard<'static, Option<File>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_live(bytes: &[u8]) -> io::Result<()> {
    match live().as_mut() {
        Some(tty) => tty.write_all(bytes).and_then(|()| tty.flush()),
        None => Ok(()),
    }
}

/// Gives the terminal back: wipes the area and shows the cursor, then leaves raw mode.
/// Safe to call twice and from any thread, so the normal exit and the panic hook share it.
pub fn restore() {
    let Some(mut tty) = live().take() else {
        return;
    };
    // Drawing always ends on the area's top row, so clearing from here wipes the area.
    let _ = queue!(tty, MoveToColumn(0), Clear(ClearType::FromCursorDown), Show);
    let _ = tty.flush();
    let _ = disable_raw_mode();
}

/// Gives the terminal back when kill, a closing window or `kill -INT` ends us. (Ctrl+C at
/// the keyboard is a key in raw mode, not a signal.) A signal handler cannot do this: it
/// may only call async-signal-safe functions, and crossterm's raw mode lock and our frame
/// lock are not. So a thread waits for the signal, restores, then dies by the signal's
/// default action, which keeps the exit status honest (128 + n to the shell).
///
/// Armed before raw mode starts, so no signal can find the terminal raw and unguarded. The
/// signal waits in the thread's pipe until `restore` can take the lock.
fn restore_on_signals() -> io::Result<()> {
    let mut signals = Signals::new([SIGTERM, SIGHUP, SIGINT])?;
    std::thread::spawn(move || {
        if let Some(sig) = signals.forever().next() {
            restore();
            let _ = emulate_default_handler(sig);
            std::process::exit(128 + sig);
        }
    });
    Ok(())
}

/// fzf --height=45%: at least 5 rows (prompt, count, 3 results) unless the screen is smaller.
fn area_height(rows: u16) -> usize {
    (rows as usize * 45 / 100).max(5).min(rows as usize).max(2)
}

/// Owns the terminal. Dropping it restores the terminal.
pub struct Tty {
    height: usize,
}

impl Tty {
    /// Raw mode, then room for the area under the cursor.
    pub fn start() -> io::Result<Tty> {
        let tty = OpenOptions::new()
            .write(true)
            .open("/dev/tty")
            .map_err(|e| io::Error::new(e.kind(), format!("no terminal: {e}")))?;
        // The default hook prints on the cleared area, not over our frame.
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            default_hook(info);
        }));
        restore_on_signals()?;
        {
            // Under the lock, so a signal's restore waits until the terminal is ours.
            let mut terminal = live();
            enable_raw_mode()?;
            *terminal = Some(tty);
        }
        let mut tty = Tty { height: 0 };
        let (_, rows) = size()?;
        tty.height = area_height(rows);
        // Scroll the screen up if the area does not fit below the cursor, then come back.
        let mut reserve = vec![b'\n'; tty.height - 1];
        queue!(reserve, MoveUp(tty.height as u16 - 1), MoveToColumn(0))?;
        write_live(&reserve)?;
        Ok(tty)
    }

    /// (rows, columns) the next frame may use. The area never grows past what `start`
    /// reserved, and it shrinks with the window.
    pub fn frame_size(&self) -> io::Result<(usize, usize)> {
        let (cols, rows) = size()?;
        Ok((area_height(rows).min(self.height), cols as usize))
    }

    /// One frame, in a single write. `lines` end on the area's top row, with the cursor at
    /// `cursor_col`.
    pub fn draw(&self, lines: &[String], cursor_col: usize) -> io::Result<()> {
        let mut buf = Vec::with_capacity(8192);
        queue!(buf, BeginSynchronizedUpdate, Hide, MoveToColumn(0))?;
        for (i, line) in lines.iter().enumerate() {
            queue!(buf, Print(line), Clear(ClearType::UntilNewLine))?;
            if i + 1 < lines.len() {
                buf.extend_from_slice(b"\r\n"); // raw mode: no ONLCR
            }
        }
        let up = lines.len().saturating_sub(1) as u16;
        queue!(
            buf,
            MoveUp(up),
            MoveToColumn(cursor_col as u16),
            Show,
            EndSynchronizedUpdate
        )?;
        write_live(&buf)
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        restore();
    }
}
