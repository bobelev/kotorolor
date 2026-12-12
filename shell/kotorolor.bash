# kotorolor bash integration. Load it from the end of ~/.bash_profile:
#
#     eval "$(kotorolor init bash)"
#
# Hot path rule: no exec between Enter and the command starting (an exec costs 4ms). Bash
# 5.3 needs no fork either: the whole PS0 expansion takes about 0.37ms, measured. Older bash
# forks twice: about 1.3ms.
#
#   prompt shows  -> __ktr_precmd  remember HISTCMD
#   you hit Enter
#   PS0 expands   -> __ktr_ps0     bash kept the line? then append one record
#   the command runs (an ssh session is already in the file)
#
# Dedupe is bash's own: ignorespace, ignoredups and HISTIGNORE make bash drop a line,
# so we drop it too. A line bash kept moves HISTCMD up by one.
#
# erasedups is the exception: bash deletes the older twin, so the count does not grow.
# With erasedups in HISTCONTROL the prompt hook also remembers the last history entry, and
# PS0 records when that entry changed. Only then, because it costs a history capture at
# every prompt (a fork on bash older than 5.3).
# shortcut: under erasedups an immediate repeat of the last command is not recorded (same
# count, same entry). Also, readline keeps an entry you recalled and edited without running,
# so if the next line is one bash drops, the edited text gets recorded. Both need a real
# preexec (a DEBUG trap) to fix, and the user who needs that is the one who set erasedups.

__ktr_dir=${KOTOROLOR_DIR:-@DEFAULT_DIR@}
__ktr_file=
__ktr_bin=@BIN@
__ktr_seen=0
__ktr_erase=
__ktr_last=
__ktr_cmd=
__ktr_warned=

# Record: <unix_ts> TAB <cwd> TAB <command> NUL, appended to this shell's own file. Bash's
# printf writes once per newline and once per stdio buffer, so two shells sharing a file
# would tear each other's multi-line or long records. Each shell owns its file, so appends
# never interleave and need no lock.
# Bash older than 5.3 runs this in a subshell, so it warns after every command, not once.
__ktr_append() {
  # The first record makes this shell's file, so a shell that never runs a command leaves
  # no empty file behind. umask 077 in a subshell keeps it private whatever the user's umask
  # (or an open KOTOROLOR_DIR), for one fork in the life of the shell.
  [[ -e $__ktr_file ]] || (umask 077 && : >> "$__ktr_file") 2>/dev/null
  printf '%(%s)T\t%s\t%s\0' -1 "$PWD" "$1" 2>/dev/null >> "$__ktr_file" && return 0
  [[ $__ktr_warned ]] && return 0
  __ktr_warned=1
  printf 'kotorolor: cannot write %s\n' "$__ktr_file" >&2
}

# The newest history entry, without the "  123* " prefix bash prints, into __ktr_cmd.
# Bash 5.3 can capture in this shell with ${ ...; }. Older bash forks. The 5.3 form is
# eval'd so older bash never parses it. KOTOROLOR_NO_FUNSUB=1 forces the fork form.
__ktr_hist1() {
  local h
  h=$(HISTTIMEFORMAT= builtin history 1)
  h=${h#"${h%%[0-9]*}"}
  h=${h#"${h%%[!0-9]*}"}
  __ktr_cmd=${h:2}
}
__ktr_ps0_expr='$(__ktr_ps0)'
if [[ -z $KOTOROLOR_NO_FUNSUB ]] && ((BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 3))); then
  eval '__ktr_hist1() {
    local h=${ HISTTIMEFORMAT= builtin history 1; }
    h=${h#"${h%%[0-9]*}"}
    h=${h#"${h%%[!0-9]*}"}
    __ktr_cmd=${h:2}
  }'
  __ktr_ps0_expr='${ __ktr_ps0; }'
fi

# Prints nothing: PS0 shows whatever it expands to.
__ktr_ps0() {
  # Bash dropped the line, and erasedups is off: nothing to record.
  ((HISTCMD != __ktr_seen)) || [[ $__ktr_erase ]] || return 0
  __ktr_hist1
  ((HISTCMD != __ktr_seen)) || [[ $__ktr_cmd != "$__ktr_last" ]] || return 0
  [[ $__ktr_cmd ]] && __ktr_append "$__ktr_cmd"
}

# Last in PROMPT_COMMAND. Others read $? first (starship does), so give it back untouched.
__ktr_precmd() {
  local rc=$?
  __ktr_seen=$HISTCMD
  __ktr_erase=
  if [[ :$HISTCONTROL: == *:erasedups:* ]]; then
    __ktr_erase=1
    __ktr_hist1
    __ktr_last=$__ktr_cmd
  fi
  return $rc
}

# Ctrl+R: pick a command, put it on the line. Same directory as recording, whatever the env says now.
__ktr_widget() {
  local out
  out=$("$__ktr_bin" pick --dir "$__ktr_dir" --cwd "$PWD" --query "$READLINE_LINE") || return 0
  READLINE_LINE=$out
  # Past the end: readline clamps it to the end, so there is no byte versus character count to get wrong.
  READLINE_POINT=0x7fffffff
}

__ktr_install() {
  # PS0 and ${var@a} need bash 4.4. Older shells get no recording and no errors.
  ((BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4))) || return 0
  # One name per shell, made once so the hot path runs no external command. The pid keeps
  # it unique; the shell's start time (-2) keeps a recycled pid from reusing an old file,
  # and keeps the name the same if the profile loads us twice. Not in bash 3.2, whose
  # printf has no %(...)T, hence after the version check.
  printf -v __ktr_file '%s/%s.%(%s)T.%s' "$__ktr_dir" "${HOSTNAME:-host}" -2 "$$"
  [[ $- == *i* ]] || return 0

  # The history holds every command and path you type, so the dir is private. The file
  # comes with the first command (__ktr_append).
  [[ -d $__ktr_dir ]] || (umask 077 && mkdir -p -- "$__ktr_dir")

  # Ours first in PS0: whoever else owns PS0 (starship) keeps working behind it.
  [[ $PS0 == *__ktr_ps0* ]] || PS0=$__ktr_ps0_expr$PS0
  if [[ ${PROMPT_COMMAND@a} == *a* ]]; then
    [[ " ${PROMPT_COMMAND[*]} " == *" __ktr_precmd "* ]] || PROMPT_COMMAND+=(__ktr_precmd)
  elif [[ $PROMPT_COMMAND != *__ktr_precmd* ]]; then
    PROMPT_COMMAND=${PROMPT_COMMAND:+$PROMPT_COMMAND$'\n'}__ktr_precmd
  fi

  local map
  for map in emacs-standard vi-command vi-insert; do
    bind -m "$map" -x '"\C-r": __ktr_widget'
  done
}
__ktr_install
