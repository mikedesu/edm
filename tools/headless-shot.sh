#!/usr/bin/env bash
# Run a terminal program where nobody is watching and take a picture of what it drew.
#
# The program runs in a pane of a private tmux server, so no real terminal or tmux session is
# touched. Its screen is captured and painted to a PNG by termshot.py, then it is sent a key to
# quit. Its stderr and exit status are printed at the end.
#
# usage: tools/headless-shot.sh [-s COLSxROWS] [-k KEYS] [-w SECONDS] [-o OUT.png] -- COMMAND [ARG...]
#
#   -s  terminal size [default: 190x50]
#   -k  keys that make the program quit, in `tmux send-keys` form [default: q]
#   -w  seconds to let the program draw before the capture [default: 0.5]
#   -o  picture to write [default: shot.png]
#
# Pass --volume 0 to anything that plays sound: a test should not come out of the speakers.
#
# Limits: this shows what the program emits and what tmux keeps of it, not how a real terminal
# draws it. tmux drops characters its libc does not know, such as octants on an older glibc.

set -euo pipefail

usage() {
    # The comment block at the top of this file, without the leading "# ".
    sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

size=190x50
keys=q
settle=0.5
out=shot.png
while getopts "s:k:w:o:" option; do
    case "$option" in
        s) size=$OPTARG ;;
        k) keys=$OPTARG ;;
        w) settle=$OPTARG ;;
        o) out=$OPTARG ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
[ $# -gt 0 ] || usage

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
# A private server on its own socket. It must not inherit the caller's tmux session, and with
# no config file it never loads the user's settings or plugins. An array rather than a shell
# function, so that `timeout` can run it too.
private_tmux=(env -u TMUX -u TMUX_PANE tmux -S "$work/tmux.sock")
cleanup() {
    "${private_tmux[@]}" kill-server 2>/dev/null || true
    rm -rf -- "${work:?}"
}
trap cleanup EXIT

# The pane runs a script of its own, so the user's login shell never has to parse the command.
# `trap : INT` keeps that script alive when the keys include C-c. notcurses needs COLORTERM to
# emit 24-bit colour inside tmux.
cat >"$work/run.sh" <<EOF
trap : INT
env TERM=tmux-256color COLORTERM=truecolor $(printf '%q ' "$@") 2>'$work/stderr'
echo \$? >'$work/status'
tmux -S '$work/tmux.sock' wait-for -S finished
exec tail -f /dev/null
EOF
"${private_tmux[@]}" -f /dev/null new-session -d -s shot -x "${size%x*}" -y "${size#*x}" "bash '$work/run.sh'"

# Wait for something to appear on screen, give the program time to draw more, then capture.
for _ in $(seq 1 500); do
    if [ -e "$work/status" ] || "${private_tmux[@]}" capture-pane -p -t shot | grep -q '[^[:space:]]'; then
        break
    fi
    sleep 0.02
done
sleep "$settle"
# -N keeps the blank cells at the end of each line. They can have a background colour, and
# without them a stretch of plain colour at the right edge would come out black.
"${private_tmux[@]}" capture-pane -p -e -N -t shot >"$work/capture"

if [ -e "$work/status" ]; then
    echo "the program exited before the capture" >&2
else
    python3 "$here/termshot.py" "$work/capture" "$out"
    # shellcheck disable=SC2086  # the keys are several arguments on purpose
    "${private_tmux[@]}" send-keys -t shot $keys
    timeout 30 "${private_tmux[@]}" wait-for finished || echo "the program did not quit on: $keys" >&2
fi

echo "--- stderr"
cat "$work/stderr" 2>/dev/null || true
echo "--- exit status: $(cat "$work/status" 2>/dev/null || echo "still running")"
