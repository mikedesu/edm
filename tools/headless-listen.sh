#!/usr/bin/env bash
# Record what a program plays where nobody is listening: with no sound card, with nothing
# coming out of the speakers, and without touching the sound server of whoever is logged in.
#
# A second PulseAudio server is started for the length of the run. It has a socket, a home
# folder and a runtime folder of its own, and nothing loaded but a null sink: what is played
# into that goes nowhere. COMMAND is run with PULSE_SERVER set to the socket. A program that
# plays through PulseAudio then plays into the null sink, and so does one that plays through
# ALSA where the default device of ALSA goes to PulseAudio. What the sink was given is
# written to OUT.raw as 48 kHz stereo samples, 32-bit floats, little-endian. heard.py looks
# at such a file.
#
# usage: tools/headless-listen.sh [-o OUT.raw] -- COMMAND [ARG...]
#
#   -o  recording to write [default: heard.raw]
#
# COMMAND gets the environment this script was started in, with PULSE_SERVER added. It can
# be headless-drive.sh, which presses the keys of a program while it plays:
#
#   tools/headless-listen.sh -o heard.raw -- \
#       tools/headless-drive.sh wait:10 key:q wait:0.5 status -- \
#       env HOME=/tmp/t/home XDG_DATA_HOME=/tmp/t/data XDG_STATE_HOME=/tmp/t/state \
#       target/release/edm --volume 5 a.flac b.flac
#   tools/heard.py tone heard.raw
#
# At the end this says how many streams the private server had from COMMAND. None means the
# sound went somewhere else, perhaps to the real server and the speakers. So play at a low
# volume all the same: the samples are floats and lose nothing by it, and `edm --volume 5`
# is 78 dB down. Not at volume 0, which plays zeros.
#
# Limits: this records what PulseAudio was handed. What a sound card and a pair of speakers
# make of it, nobody has checked. The recorder takes a second or two to get going, so this
# waits before it starts COMMAND, and the recording begins with silence.

set -euo pipefail

usage() {
    # The comment block at the top of this file, without the leading "# ".
    sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

out=heard.raw
while getopts "o:" option; do
    case "$option" in
        o) out=$OPTARG ;;
        *) usage ;;
    esac
done
shift $((OPTIND - 1))
[ $# -gt 0 ] || usage

work=$(mktemp -d)
mkdir -p "$work/home" "$work/run"
chmod 700 "$work/run"
socket="$work/native"
server=
keeper=
recorder=
watcher=
cleanup() {
    for process in "$watcher" "$recorder" "$keeper" "$server"; do
        [ -n "$process" ] && kill "$process" 2>/dev/null || true
    done
    wait 2>/dev/null || true
    rm -rf -- "${work:?}"
}
trap cleanup EXIT

# -n leaves out the default script, and with it the sound cards, D-Bus and X11. The server
# gets an environment of its own, so it reads and writes nothing in the real home folder,
# and it keeps no file with its process number, so it cannot be taken for the real one.
env -i PATH="$PATH" HOME="$work/home" XDG_RUNTIME_DIR="$work/run" \
    pulseaudio -n --daemonize=no --exit-idle-time=-1 --use-pid-file=no \
    --log-target="file:$work/server.log" \
    --load="module-native-protocol-unix socket=$socket auth-anonymous=1" \
    --load="module-null-sink sink_name=nowhere rate=48000 channels=2 format=float32le" \
    </dev/null &
server=$!
for _ in $(seq 50); do
    [ -S "$socket" ] && break
    sleep 0.1
done
if ! [ -S "$socket" ]; then
    echo "the private sound server did not start:" >&2
    cat "$work/server.log" >&2 || true
    exit 1
fi
export PULSE_SERVER="unix:$socket"

# A sink that nothing plays into goes to sleep, and its monitor with it. The first of what is
# played then is lost to the recording. A stream of silence keeps both awake.
pacat --playback --device=nowhere --format=s16le --rate=48000 --channels=2 /dev/zero &
keeper=$!
sleep 0.3
parec --device=nowhere.monitor --format=float32le --rate=48000 --channels=2 "$out" \
    </dev/null &
recorder=$!
sleep 2.5

# The most streams the sink has at any one time while COMMAND runs. One is the silence.
(
    most=0
    while sleep 0.5; do
        now=$(pactl list short sink-inputs 2>/dev/null | wc -l)
        [ "$now" -gt "$most" ] && most=$now && echo "$most" >"$work/most"
    done
) &
watcher=$!

status=0
"$@" || status=$?

sleep 0.5
kill -INT "$recorder" 2>/dev/null || true
wait "$recorder" 2>/dev/null || true
recorder=
most=$(cat "$work/most" 2>/dev/null || echo 1)
echo "--- the private sound server had $((most - 1)) stream(s) from the command" >&2
exit "$status"
