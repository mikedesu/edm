#!/usr/bin/env bash
# Drive a terminal program where nobody is watching: press its keys, and print its screen as
# text or paint it to a picture, one step after another.
#
# The program runs in a pane of a private tmux server, as with headless-shot.sh, so no real
# terminal or tmux session is touched. That tool takes pictures of something that moves by
# itself. This one is for a program that waits for keys: each step does something to it, or
# shows what came of it.
#
# usage: tools/headless-drive.sh [-s COLSxROWS] STEP... -- COMMAND [ARG...]
#
#   -s  terminal size [default: 100x30]
#
# Steps, done in the order given:
#   key:KEYS      press keys, named the way `tmux send-keys` names them: key:"j j Enter"
#   text:TEXT     type text as it is, spaces and all
#   wait:SECONDS  let the program get on with it
#   show          print the screen
#   head:N        print the first N lines of the screen
#   tail:N        print the last N lines of the screen
#   shot:OUT.png  paint the screen to a picture, colours and all, with termshot.py
#   resize:COLSxROWS
#   cpu           print the processor time the program has used, and its threads
#   status        print what the program wrote to stderr, and its exit status if it has ended
#
# The program is not ended for you: make its quit key one of the steps, and `status` the
# last. Whatever is still running when the steps are done is killed with the server.
#
# The program gets the environment this script was started in, so anything it should not
# touch has to be pointed elsewhere on its command line. For demors, that keeps a test off
# the speakers and out of the real home folder:
#
#   tools/headless-drive.sh wait:1 show key:q wait:0.3 status -- \
#       env HOME=/tmp/t/home XDG_DATA_HOME=/tmp/t/data XDG_STATE_HOME=/tmp/t/state \
#       target/release/demors --no-audio ~/Music/an-album
#
# Limits: as with headless-shot.sh, this shows what the program emits and what tmux keeps of
# it, not how a real terminal draws it. The screen printed as text has no colours: where the
# cursor is, or which line is marked, shows only in a picture.

set -euo pipefail

usage() {
    # The comment block at the top of this file, without the leading "# ".
    sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

size=100x30
while getopts "s:" option; do
    case "$option" in
        s) size=$OPTARG ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
steps=()
while [ $# -gt 0 ] && [ "$1" != -- ]; do
    steps+=("$1")
    shift
done
# What is left is "--" and the command after it.
[ $# -gt 1 ] || usage
shift

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
# A private server on its own socket. It must not inherit the caller's tmux session, and with
# no config file it never loads the user's settings or plugins.
private_tmux=(env -u TMUX -u TMUX_PANE tmux -S "$work/tmux.sock")
cleanup() {
    "${private_tmux[@]}" kill-server 2>/dev/null || true
    rm -rf -- "${work:?}"
}
trap cleanup EXIT

# The pane runs a script of its own, so the user's login shell never has to parse the command.
# notcurses needs COLORTERM to emit 24-bit colour inside tmux.
{
    printf 'trap : INT\n'
    printf 'env TERM=tmux-256color COLORTERM=truecolor '
    printf '%q ' "$@"
    printf "2>'%s/stderr'\n" "$work"
    printf "echo \$? >'%s/status'\n" "$work"
    printf 'exec tail -f /dev/null\n'
} >"$work/run.sh"
"${private_tmux[@]}" -f /dev/null new-session -d -s drive -x "${size%x*}" -y "${size#*x}" "bash '$work/run.sh'"

screen() { "${private_tmux[@]}" capture-pane -p -t drive; }

for step in ${steps[@]+"${steps[@]}"}; do
    case "$step" in
        key:*)
            # shellcheck disable=SC2086  # several keys are several arguments
            "${private_tmux[@]}" send-keys -t drive ${step#key:}
            ;;
        text:*) "${private_tmux[@]}" send-keys -t drive -l "${step#text:}" ;;
        wait:*) sleep "${step#wait:}" ;;
        show) screen ;;
        head:*) screen | head -n "${step#head:}" ;;
        tail:*) screen | tail -n "${step#tail:}" ;;
        shot:*)
            # -N keeps the blank cells at the end of each line, which can have a colour.
            "${private_tmux[@]}" capture-pane -p -e -N -t drive >"$work/capture"
            python3 "$here/termshot.py" "$work/capture" "${step#shot:}"
            ;;
        resize:*)
            to=${step#resize:}
            "${private_tmux[@]}" resize-window -t drive -x "${to%x*}" -y "${to#*x}"
            ;;
        cpu)
            # The program is the child of the script in the pane, under whatever name.
            pane=$("${private_tmux[@]}" list-panes -t drive -F '#{pane_pid}')
            child=$(pgrep -P "$pane" | head -n 1 || true)
            if [ -n "$child" ]; then
                ps -o %cpu=,cputime=,etime=,nlwp= -p "$child" |
                    sed 's/^/cpu%, cpu time, running for, threads: /'
            else
                echo "the program is not running"
            fi
            ;;
        status)
            echo "--- stderr"
            cat "$work/stderr" 2>/dev/null || true
            echo "--- exit status: $(cat "$work/status" 2>/dev/null || echo "still running")"
            ;;
        *)
            echo "unknown step: $step" >&2
            exit 2
            ;;
    esac
done
