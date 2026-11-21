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
#   click:COLxLINE         click the left button of a mouse there. Columns and lines are
#                          counted from 1, as the lines of `show` are counted
#   rclick:COLxLINE        click the right button
#   wheel:up@COLxLINE      turn the wheel one step with the mouse there: up or down
#   drag:COLxLINE:COLxLINE press the left button at the first place, move to the second
#                          cell by cell, and let go
#   down:COLxLINE          press the left button and hold it
#   move:COLxLINE          move there with the button held, in one go
#   up:COLxLINE            let the button go there. With waits between these three, a
#                          program can be seen to do something while the button is held
#   modes         print what the program has asked of the terminal, as tmux has it: the
#                 other screen, the mouse, a cursor that shows. After the program has
#                 ended, this tells whether it gave everything back
#   cpu           print the processor time the program has used, and its threads
#   status        print what the program wrote to stderr, and its exit status if it has ended
#
# The program is not ended for you: make its quit key one of the steps, and `status` the
# last. Whatever is still running when the steps are done is killed with the server.
#
# The program gets the environment this script was started in, so anything it should not
# touch has to be pointed elsewhere on its command line. For edm, that keeps a test off
# the speakers and out of the real home folder:
#
#   tools/headless-drive.sh wait:1 show key:q wait:0.3 status -- \
#       env HOME=/tmp/t/home XDG_DATA_HOME=/tmp/t/data XDG_STATE_HOME=/tmp/t/state \
#       target/release/edm --no-audio ~/Music/an-album
#
# The mouse is typed in: what a terminal would report of it goes to the program as if it
# had come from one. That works for a program that reads the mouse the way xterm reports it
# when asked with 1006, the "SGR" way, as notcurses does. It is typed whether or not the
# program has asked for the mouse: `modes` tells whether it has.
#
# Limits: as with headless-shot.sh, this shows what the program emits and what tmux keeps of
# it, not how a real terminal draws it. The screen printed as text has no colours: where the
# cursor is, or which line is marked, shows only in a picture. A cell is 6x12 pixels in a
# picture, and TERMSHOT_SCALE=2 in the environment makes it 12x24.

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

# Type a report of the mouse: the number of what it did, the column and the line, and `M`
# for a button that went down or `m` for one that came up.
mouse() {
    "${private_tmux[@]}" send-keys -t drive -l "$(printf '\033[<%d;%d;%d%s' "$1" "$2" "$3" "$4")"
}

# The column and the line of a place written COLxLINE.
place() {
    case "$1" in
        *[!0-9x]* | x* | *x | *x*x*) echo "not a place, COLxLINE: $1" >&2 && exit 2 ;;
        *x*) echo "${1%x*} ${1#*x}" ;;
        *) echo "not a place, COLxLINE: $1" >&2 && exit 2 ;;
    esac
}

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
        click:* | rclick:*)
            button=0
            [ "${step%%:*}" = rclick ] && button=2
            read -r col line <<<"$(place "${step#*:}")"
            mouse "$button" "$col" "$line" M
            mouse "$button" "$col" "$line" m
            ;;
        wheel:up@* | wheel:down@*)
            button=64
            [ "${step%%@*}" = wheel:down ] && button=65
            read -r col line <<<"$(place "${step#*@}")"
            mouse "$button" "$col" "$line" M
            ;;
        down:* | move:* | up:*)
            read -r col line <<<"$(place "${step#*:}")"
            case "${step%%:*}" in
                down) mouse 0 "$col" "$line" M ;;
                move) mouse 32 "$col" "$line" M ;;
                up) mouse 0 "$col" "$line" m ;;
            esac
            ;;
        drag:*:*)
            ends=${step#drag:}
            read -r col line <<<"$(place "${ends%%:*}")"
            read -r to_col to_line <<<"$(place "${ends#*:}")"
            mouse 0 "$col" "$line" M
            # A terminal reports the mouse for every cell it comes over on the way. 32 on
            # top of the button says that it moved.
            across=$((to_col - col))
            down=$((to_line - line))
            cells=$((${across#-} > ${down#-} ? ${across#-} : ${down#-}))
            for ((cell = 1; cell <= cells; cell++)); do
                mouse 32 $((col + across * cell / cells)) $((line + down * cell / cells)) M
            done
            mouse 0 "$to_col" "$to_line" m
            ;;
        modes)
            "${private_tmux[@]}" display-message -p -t drive \
                'other screen: #{alternate_on}, mouse: #{mouse_any_flag}, cursor shows: #{cursor_flag}'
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
