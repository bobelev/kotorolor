# kotorolor

Bash history that saves every command the moment you press Enter, and a Ctrl+R search that
ranks by the directory you are in.

Run `terraform plan` in `~/D/x/terraform-modules/mod-a`, and Ctrl+R there offers it above
commands from `~/D/x/terraform-modules/` and its siblings, which rank above the rest.
Any other terminal sees the command as soon as it starts, even if it is still running.

## Install

```sh
cargo install --path .
```

Put this at the end of `~/.bash_profile`, after starship and fzf (fzf's own bash setup would
take Ctrl+R back if it loaded later):

```sh
eval "$(kotorolor init bash)"
```

Needs bash 4.4 or newer. Older bash loads it and does nothing.
Once, to bring in the old history (safe to rerun, it adds only lines it does not have):

```sh
kotorolor import            # reads ~/.bash_history
```

## Use

| Key | Action |
| --- | --- |
| Ctrl+R | Open the picker. Text already on the line becomes the query. |
| Ctrl+R in the picker | Cycle the mode: global, dir, here. The prompt shows which. |
| Up, Down, Ctrl+P, Ctrl+N, Shift+Tab, Tab | Move the selection. |
| Left, Right, Ctrl+B, Ctrl+F, Home, End, Ctrl+A, Ctrl+E | Move the cursor in the query. |
| Alt+B, Alt+F, Ctrl+Left, Ctrl+Right | Move by word (letters and digits). |
| Backspace, Ctrl+H, Delete, Ctrl+D | Delete the character before or under the cursor. Ctrl+D on an empty query does nothing. |
| Alt+Backspace, Alt+D | Delete the word before or after the cursor (letters and digits). |
| Ctrl+W | Delete back to the last blank, as bash does. |
| Ctrl+K, Ctrl+U | Delete to the end or to the start of the query. |
| Ctrl+C | Clear the query. On an empty query, leave. |
| Enter | Put the command on the line (you still press Enter to run it). |
| Esc, Ctrl+G | Leave the line as it was. |

The Alt keys need your terminal to send Option or Alt as Escape (Terminal.app: "Use Option as
Meta key", iTerm2: "Esc+").

Each row shows the command, then the age and directory of its latest run, dim. The directory
column is a third of the row (16 to 60 columns). A longer path shrinks its leading
directories to one letter, outermost first and only as many as needed, and the last two stay
whole. A command with no known time or directory (imported) shows nothing there. On a narrow
terminal the command keeps at least 12 columns and the age and directory go.

The query takes fzf syntax: `'exact` `^prefix` `suffix$` `!negate`.

Modes:

- **global**: no directory signal. Fuzzy match, recency and frequency only.
- **dir**: directory proximity boosts a command. Same directory or below counts most, then
  a parent or sibling, then cousins, and so on.
- **here**: only commands run in this directory or below.

Debug a ranking without the picker:

```sh
kotorolor search --cwd . -- terraform
```

## Knobs

Every one is a flag and an env var. A flag beats its env var. `search` and `pick` read the
same ones, so `KOTOROLOR_W_DIR=0 kotorolor pick` and `kotorolor pick --w-dir 0` agree.

| Flag | Env var | Default | Meaning |
| --- | --- | --- | --- |
| `--mode` | `KOTOROLOR_MODE` | `global` | `global`, `dir` or `here` |
| `--w-dir` | `KOTOROLOR_W_DIR` | `0.5` | Weight of directory proximity (dir mode only) |
| `--w-recency` | `KOTOROLOR_W_RECENCY` | `0.3` | Weight of recency |
| `--w-freq` | `KOTOROLOR_W_FREQ` | `0.1` | Weight of how often it ran |
| `--w-import-recency` | `KOTOROLOR_W_IMPORT_RECENCY` | `0.1` | Weight of recency for imported lines with no time (by their place in the import) |
| `--w-boundary` | `KOTOROLOR_W_BOUNDARY` | `0.15` | Weight of a query word that starts a word of the command |
| `--w-start` | `KOTOROLOR_W_START` | `0.5` | Weight of the first query word beginning the command |
| `--max-typos` | `KOTOROLOR_MAX_TYPOS` | `0` | Typos tolerated per query word (0 is like fzf) |
| `--limit` | `KOTOROLOR_LIMIT` | `1000` | Rows `search` prints |
| `--dir` | `KOTOROLOR_DIR` | `$XDG_DATA_HOME/kotorolor` | History directory (falls back to `~/.local/share`) |
| | `KOTOROLOR_NO_FUNSUB` | unset | Set to 1 to force the fork form of the hook, as bash older than 5.3 uses |

The picker is a child process, so it sees only exported variables. To A/B live, run
`export KOTOROLOR_W_DIR=0` and press Ctrl+R again. The next picker reads it. `KOTOROLOR_DIR`
is read when the integration loads, and recording and the picker then share that directory
for the life of the shell.

The picker is a list under the cursor, 45% of the screen high (at least 5 rows), with the
prompt on top. It has no look knobs.

```text
score = fuzzy + max(w_recency * recency, w_import_recency * import_pos)
      + w_dir * proximity + w_freq * frequency + w_boundary * boundary + w_start * start

fuzzy      0..1  query score divided by the score of the query matching itself (0 if no query)
proximity  0..1  1 / (1 + steps up from your directory to the command's directory)
recency    0..1  0.5 ^ (age / 7 days), 0 for imported lines without a time
import_pos 0..1  imported lines without a time: place of the newest one among all imported
                 lines (the last line is 1), 0 for a command never imported that way
frequency  0..1  ln(1 + runs) / ln(1 + 100), capped at 1
boundary   0..1  share of the query's words that start a word of the command
start      0, 1  1 when the first query word begins the command
```

Fuzzy has no weight, so the other weights are relative to it. Repeats of one command fold
into one row, and edge whitespace does not make a new one ("vim x" and "vim x " are one).

Bash appends history in the order it ran, so an imported line without a time still says
which commands are newer: its place in the import stands in for time. `--w-import-recency`
is worth less than `--w-recency` (0.1 against 0.3), so the newest imported line counts as much
as a live run 11 days old, and a run from this week (0.15 or more) beats every import. A
command with live and imported runs takes the larger of the two terms, not the sum.

The boundary term exists because the matcher scores `-m` the same in `git commit -m` and in
`globex-main` (36 of 56 for both), so the run count alone decided. A query word counts when
the command has a word (after whitespace) that begins with it, matched as typed, with smart
case. A word that matches only with gaps never counts. At 0.15 it outweighs the whole
frequency range (`--w-freq` 0.1), so a word start beats a mid-word hit however often the
other one ran.

The start term exists because you type a command from its start: `gra` means `granted ...`,
not `docker run ... hash generate`. At 0.5 it beats the dir mode boost of a command run in
a sibling directory plus a few days of recency together. It counts the first query word
only, matched as the boundary term matches.

Matches show in the picker in fzf's highlight colors. Matching is [neo_frizbee](https://github.com/saghen/frizbee), the matcher in
fff. The directory step count is a port of fff's `calculate_distance_penalty`.

## How it works

The history is a directory of append-only files, one per shell (named
`host.start-time.pid`, made by the shell's first command, so an idle shell leaves none), plus `import` for imported lines. A shell
appends only to its own file, so appends never interleave. Each record is

```text
<unix_ts> TAB <cwd> TAB <command> NUL
```

Bash writes it with one `printf` builtin, and the hook runs no external command. PS0 runs
after you press Enter and before the command starts, so the record exists while the command
runs. A `PROMPT_COMMAND` entry (the last one, and it hands `$?` on untouched) notes bash's
history count at each prompt. At Enter, a record goes out only if bash kept the line. That
honors `HISTCONTROL=ignorespace`, `ignoredups` and `HISTIGNORE`. Under `erasedups` bash
deletes the old twin and the count does not grow, so there the hook also remembers the last
history entry at each prompt and records when it changed. That costs a history capture per
prompt, so it only runs when `erasedups` is in `HISTCONTROL`.

Our PS0 piece goes first and our prompt hook goes last, so a prompt tool that owns either
keeps working. The files are mode 0600 in a 0700 directory. Search, the picker and
import are Rust. A reader reads every file, skips malformed records, and drops the unfinished tail of each
file (a shell may be mid-write).

## Numbers

Measured on this Mac (bash 5.3.9, release build) with a copy of a real 52,843 line history
(14,550 distinct commands once edge whitespace is ignored, 3.2 MB as records), given random
directories (60) and times, since a bash_history copy has neither. Python drives the binary in
a 40x120 pty and replays the bytes it gets through a screen model, so a time ends when the
new top row is on the screen.

| Picker | median | p90 |
| --- | --- | --- |
| Ctrl+R to the first frame on screen (process spawn included) | 19.6 ms | 20.2 ms |
| one key to the new top row, one key at a time (60 keys) | 2.8 ms | 5.2 ms |
| the same, 8 keys in one write | 1.5 ms | 1.9 ms |

The key figure came out 2.7, 2.9 and 3.8 ms in three runs (the 3.8 from a longer run of the
harness that spawned many processes first). The first frame took 17.2 ms by a bare timer, and
37 ms in that same longer run, so that run's python was slow to fork, not the picker.

The fzf picker this replaced took 94.5 ms for a key in the same long run, and the same with
`reload-sync`, so the wait was fzf's and not the search.

What the picker spends (in process, median of 40 runs):

| phase | time |
| --- | --- |
| read the files | 0.2 ms |
| parse the records | 2.9 ms |
| fold to one row per command (once, at open) | 4.4 ms |
| rank one keystroke (match, score, sort), 1 character, 9,149 matches | 0.8 ms |
| rank one keystroke, 5 characters, 3,764 matches | 0.8 ms |
| the same with `--w-boundary 0` | 0.4 to 0.5 ms |

Before the fold was split from the rank, every keystroke paid it: 4.8 ms a rank on the same
records. A throwaway timer in the picker split the 2.4 ms it spends after a key arrives: 2.2
ms in `lines()` (the rank and the formatting of 18 rows), 0.1 ms asking the terminal its
size, 0.07 ms writing the frame. The pty and the harness add about 0.4 ms. The rank in the
table above is 0.4 to 0.8 ms in a tight loop, so in the picker it runs about three times
slower. A guess: the process sleeps between keys, so its caches are cold. The first key is
the slowest (6.9 ms, 9,149 matches) and later keys fall with the match count. The cost grows
with the file, and it is fine for years of history.

`kotorolor search` reads, parses, folds and ranks once per call: 15.5 ms with no query, 16.1
with 1 character and 15.9 with 5, against 4.8 ms for `/usr/bin/true` and 6.4 ms for
`kotorolor --version` (python's spawn is in every line).

Hook cost in bash 5.3 (2000 calls): the whole PS0 expansion 0.37 ms, the prompt hook 6 us
(190 us under `erasedups`). The fork form, which bash older than 5.3 uses, takes 1.3 ms and
6 us (540 us under `erasedups`). The record write alone takes about 26 us.

## Known limits

- **One file per shell that ran a command.** Nothing removes old files, and every search reads all of
  them. On this Mac (release build, warm cache), 2000 files holding 52,843 records read in
  30 ms, against 0.13 ms for the same records in one file. That is 15 us a file, mostly
  `open()` and `close()`. Each `search` and each Ctrl+R reads them all once, so a search
  takes 47 ms against 19 ms. Compact old files into one if that grows slow.
- **erasedups.** An immediate repeat of the last command is not recorded. If you recall a
  history entry, edit it, move off it without running it, and then submit a line bash drops,
  the edited text gets recorded.
- **Import twins.** Import skips a line only if the history holds the same time, empty
  directory and text. A rerun after the shell recorded the same command live adds a
  directory-less twin of it.
- **Unwritable history.** Bash 5.3 warns once. Older bash warns after every command.
- **A tab in a directory name** splits the record into the wrong fields.
- **Input that is not UTF-8** is dropped on search and replaced on import.
- **Import** treats every line as one command, so a multi-line lithist command comes in as
  several.
- **A command that ends in an escaped space** (`echo a\ `) loses it in the picker, because
  rows fold on the trimmed text.
- **The picker needs the terminal on stdin**, which bash's `$(...)` gives it. With stdin from
  a file or a pipe it fails on macOS ("Failed to initialize input reader").
- **Pasting text with a newline** into the picker presses Enter, because bracketed paste is
  off.
- **Not verified:** the fork form on a real bash 4.4 to 5.2, Linux, vi mode bindings, a
  terminal that is not xterm compatible, and resizing the window while the picker is open
  (it redraws at the new width, and the area keeps its height). This Mac has bash 3.2 and
  5.3 only. The fork form runs in the tests through `KOTOROLOR_NO_FUNSUB`.

## Develop

```sh
just lint    # cargo fmt --check and clippy --all-targets -D warnings
just test    # every test
just cccc    # functions over the complexity limits in cccc.toml (needs cccc 1.10.0)
just         # the other recipes
```

The shell and widget tests drive real bash in a pty. The picker tests run the real binary in
a pty the way bash's `$(...)` runs it (stdout is a pipe), and read the screen back through a
terminal emulator (vt100). They wait for the picker's own redraw, not for fixed sleeps.

### Release

From the laptop, no CI:

```sh
just bump 0.3.0   # sets the version in Cargo.toml and Cargo.lock, commits it
git push
just release      # builds dist/ and runs gh release create v<version> on HEAD
```

`just dist` alone builds the archives (binary, README and LICENSE): `kotorolor-v<version>-<target>.tar.gz` and a `.sha256`
each, for `aarch64` and `x86_64`, `apple-darwin` and `unknown-linux-musl`. The Linux
binaries are static and link with the `rust-lld` that ships with Rust (`.cargo/config.toml`),
so no C cross toolchain is needed while no dependency compiles C.
