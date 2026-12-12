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

Put this at the end of `~/.bash_profile`, after starship and fzf:

```sh
eval "$(kotorolor init bash)"
```

Needs bash 4.4 or newer, and fzf in PATH for Ctrl+R. Without fzf, Ctrl+R stays bash's own and
recording still works. Older bash loads it and does nothing.
Once, to bring in the old history (safe to rerun, it adds only lines it does not have):

```sh
kotorolor import            # reads ~/.bash_history
```

## Use

| Key | Action |
| --- | --- |
| Ctrl+R | Open the picker. Text already on the line becomes the query. |
| Ctrl+R in the picker | Cycle the mode: dir, global, here. The prompt shows which. |
| Enter | Put the command on the line (you still press Enter to run it). |
| Esc | Leave the line as it was. |

The query takes fzf syntax: `'exact` `^prefix` `suffix$` `!negate`.

Modes:

- **dir**: directory proximity boosts a command. Same directory or below counts most, then
  a parent or sibling, then cousins, and so on.
- **global**: no directory signal. Fuzzy match, recency and frequency only.
- **here**: only commands run in this directory or below.

Debug a ranking without the picker:

```sh
kotorolor search --cwd . --plain -- terraform
```

## Knobs

Every one is a flag and an env var. A flag beats its env var. The picker forwards them, so
`KOTOROLOR_W_DIR=0 kotorolor pick` and `kotorolor pick --w-dir 0` agree.

| Flag | Env var | Default | Meaning |
| --- | --- | --- | --- |
| `--mode` | `KOTOROLOR_MODE` | `dir` | `dir`, `global` or `here` |
| `--w-dir` | `KOTOROLOR_W_DIR` | `0.5` | Weight of directory proximity (dir mode only) |
| `--w-recency` | `KOTOROLOR_W_RECENCY` | `0.3` | Weight of recency |
| `--w-freq` | `KOTOROLOR_W_FREQ` | `0.1` | Weight of how often it ran |
| `--max-typos` | `KOTOROLOR_MAX_TYPOS` | `0` | Typos tolerated per query word (0 is like fzf) |
| `--limit` | `KOTOROLOR_LIMIT` | `1000` | Rows `search` prints |
| `--dir` | `KOTOROLOR_DIR` | `$XDG_DATA_HOME/kotorolor` | History directory (falls back to `~/.local/share`) |
| | `KOTOROLOR_NO_FUNSUB` | unset | Set to 1 to force the fork form of the hook, as bash older than 5.3 uses |

The picker is a child process, so it sees only exported variables. To A/B live, run
`export KOTOROLOR_W_DIR=0` and press Ctrl+R again. The next picker reads it. `KOTOROLOR_DIR`
is read when the integration loads, and recording and the picker then share that directory
for the life of the shell.

The look of the picker is `--layout=reverse --height=45% --no-multi-line`, placed before your
`FZF_DEFAULT_OPTS`, so yours win.

```text
score = fuzzy + w_dir * proximity + w_recency * recency + w_freq * frequency

fuzzy      0..1  query score divided by the score of the query matching itself (0 if no query)
proximity  0..1  1 / (1 + steps up from your directory to the command's directory)
recency    0..1  0.5 ^ (age / 7 days), 0 for imported lines without a time
frequency  0..1  ln(1 + runs) / ln(1 + 100), capped at 1
```

Fuzzy has no weight, so the other weights are relative to it. Repeats of one command fold
into one row. Matching is [neo_frizbee](https://github.com/saghen/frizbee), the matcher in
fff. The directory step count is a port of fff's `calculate_distance_penalty`.

## How it works

The history is a directory of append-only files, one per shell (named
`host.start-time.pid`, made when the shell starts), plus `import` for imported lines. A shell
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
keeps working. The files are mode 0600 in a 0700 directory. Search and import are Rust. A
reader reads every file, skips malformed records, and drops the unfinished tail of each
file (a shell may be mid-write).

## Numbers

Measured on this Mac (bash 5.3.9, release build), against a copy of a real 52,841 line
history (15,141 unique commands, 3.2 MB as records, in one file), 60 runs each after 5 warmups. The
`enriched` file is the same commands with random directories (240) and times, since a
bash_history copy has neither.

| `kotorolor search`, wall time per call | median | p95 |
| --- | --- | --- |
| `/usr/bin/true` (process floor, python spawn included) | 6.4 ms | 10.0 ms |
| imported, empty query | 11.9 ms | 15.3 ms |
| imported, 5 character query | 11.5 ms | 13.3 ms |
| enriched, empty query | 19.3 ms | 21.5 ms |
| enriched, 5 character query | 19.0 ms | 20.7 ms |

That is one call. In the picker, fzf also starts a `sh -c` for every reload, which these
figures leave out.

What limits it, from timing inside the process (median of 20 runs):

| phase | imported, empty | enriched, empty |
| --- | --- | --- |
| read file | 0.2 ms | 0.3 ms |
| parse records | 1.8 ms | 3.6 ms |
| fold to one row per command | 2.5 ms | 5.9 ms |
| fuzzy match | under 0.1 ms (0.7 ms with a query) | under 0.1 ms (0.5 ms) |
| score and sort | 0.7 ms | 0.6 ms |
| print | 0.4 ms | 0.7 ms |
| sum | 5.6 ms | 11.1 ms |

The sum plus the 6.4 ms process floor lands near the wall medians (12.0 against 11.9, 17.5
against 19.3). Parse and fold dominate and run again on every keystroke, because each
keystroke is a new process that re-reads the file. The matcher is not the limit. The cost
grows with the file. It is fine for years of history. A persistent process or an own TUI is
the next step if that stops being true.

Hook cost in bash 5.3 (2000 calls): the whole PS0 expansion 0.37 ms, the prompt hook 6 us
(190 us under `erasedups`). The fork form, which bash older than 5.3 uses, takes 1.3 ms and
6 us (540 us under `erasedups`). The record write alone takes about 26 us.

## Known limits

- **One file per shell start.** Nothing removes old files, and every search reads all of
  them. On this Mac (release build, warm cache), 2000 files holding 52,843 records read in
  30 ms, against 0.13 ms for the same records in one file. That is 15 us a file, mostly
  `open()` and `close()`. Every picker keystroke runs a search, so each one takes 47 ms
  against 19 ms. Compact old files into one if that grows slow.
- **erasedups.** An immediate repeat of the last command is not recorded. If you recall a
  history entry, edit it, move off it without running it, and then submit a line bash drops,
  the edited text gets recorded.
- **Import twins.** Import skips a line only if the history holds the same time, empty
  directory and text. A rerun after the shell recorded the same command live adds a
  directory-less twin of it.
- **Unwritable history.** Bash 5.3 warns once. Older bash warns after every command.
- **A tab in a directory name** splits the record into the wrong fields.
- **Input that is not UTF-8** is dropped on search and replaced on import.
- **Raw escape codes** in a command are stripped when picked, because fzf runs with `--ansi`.
- **Import** treats every line as one command, so a multi-line lithist command comes in as
  several.
- **Not verified:** the fork form on a real bash 4.4 to 5.2, Linux, vi mode bindings, and
  fzf at its default 45% height in a real terminal. This Mac has bash 3.2 and 5.3 only. The
  fork form runs in the tests through `KOTOROLOR_NO_FUNSUB`. The picker tests force fzf to
  full screen, because a partial-height fzf waits for a cursor position that a pty does not
  send. The 45% layout was run by hand against a fake terminal reply.

## Develop

```sh
cargo clippy --all-targets -- -D warnings
cargo test
```

The shell tests drive real bash in a pty. The picker tests also drive real fzf, and skip
when fzf is missing. They wait on fixed sleeps of 300 to 500 ms for fzf to reload.
