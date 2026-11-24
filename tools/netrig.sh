#!/usr/bin/env bash
# Run a program against a YouTube that is not there: a web server on this machine that
# hands over files of test tones, and a stand-in for yt-dlp that answers about them as
# yt-dlp answers about videos. Nothing is asked of YouTube, so a test can be run as often
# as it takes, and faults can be had on demand: a video that is not there, an answer or a
# stream that is slow, a connection that drops, a stream that has run out.
#
# usage: tools/netrig.sh COMMAND [ARG...]
#
# COMMAND gets the environment this script was started in, with the stand-in for yt-dlp
# before everything else on PATH, and NETRIG set to the folder the rig keeps its things in.
# tools/netrig/yt-dlp says at its top which videos and playlists it knows, and
# tools/netrig/server.py which faults the server has. An address is one of YouTube as far
# as the player can tell:
#
#   tools/netrig.sh tools/headless-drive.sh wait:3 show key:q wait:0.5 status -- \
#       env HOME=/tmp/t/home XDG_DATA_HOME=/tmp/t/data XDG_STATE_HOME=/tmp/t/state \
#       target/release/edm --no-audio --no-cover \
#       'https://www.youtube.com/watch?v=tonepart001' \
#       'https://www.youtube.com/playlist?list=PLmixed'
#
# With headless-listen.sh around that, and the three parts of the tone as the tracks,
# heard.py tells whether one track goes into the next with nothing between:
#
#   tools/netrig.sh tools/headless-listen.sh -o heard.raw -- \
#       tools/headless-drive.sh wait:13 key:q wait:1 status -- \
#       env HOME=/tmp/t/home XDG_DATA_HOME=/tmp/t/data XDG_STATE_HOME=/tmp/t/state \
#       target/release/edm --volume 5 --no-cover 'https://www.youtube.com/playlist?list=PLtone'
#   tools/heard.py tone heard.raw
#
# When COMMAND has ended, this says how often the stand-in was asked and what the server
# was asked for: that is how to tell that a track was asked about once and no more.
#
# Limits: the player still looks once whether IPv6 gets through to YouTube itself, which is
# one connection made and dropped, and with a cover wanted it asks YouTube for the picture
# of each video, which is not there: hence --no-cover above. The stand-in knows what this
# program asks of yt-dlp and nothing else. It needs ffmpeg, to make the files, and Python 3.

set -euo pipefail

if [ $# -eq 0 ]; then
    # The comment block at the top of this file, without the leading "# ".
    sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
fi

here=$(cd "$(dirname "$0")" && pwd)
rig=$(mktemp -d)
server=
cleanup() {
    [ -z "$server" ] || kill "$server" 2>/dev/null || true
    rm -rf -- "${rig:?}"
}
trap cleanup EXIT

# The files: a tone of nine seconds cut in three in mid-swing, a longer tone, and eight
# seconds of that in three kinds of file.
mkdir "$rig/www"
python3 - "$rig/www" <<'PY'
import math, struct, subprocess, sys
www, rate = sys.argv[1], 48000

def wav(path, frames):
    data = b"".join(struct.pack("<hh", frame, frame) for frame in frames)
    head = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt "
    head += struct.pack("<IHHIIHH", 16, 1, 2, rate, rate * 4, 4, 16)
    with open(path, "wb") as out:
        out.write(head + b"data" + struct.pack("<I", len(data)) + data)

def made(*arguments):
    subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-y", *arguments], check=True)

tone = [int(math.sin(n * 440 * math.tau / rate) * 0.5 * 32767) for n in range(rate * 9)]
cuts = [0, 3 * rate + 1237, 6 * rate - 911, 9 * rate]
for part in range(3):
    wav(f"{www}/part.wav", tone[cuts[part]:cuts[part + 1]])
    made("-i", f"{www}/part.wav", f"{www}/p{part + 1}.flac")
wav(f"{www}/long.wav", [int(math.sin(n * 330 * math.tau / rate) * 0.4 * 32767) for n in range(rate * 30)])
made("-i", f"{www}/long.wav", f"{www}/long.flac")
made("-t", "8", "-i", f"{www}/long.wav", "-c:a", "libopus", f"{www}/a.opus")
made("-t", "8", "-i", f"{www}/long.wav", f"{www}/b.mp3")
made("-t", "8", "-i", f"{www}/long.wav", f"{www}/c.m4a")
PY
rm -f "$rig/www/part.wav" "$rig/www/long.wav"

python3 "$here/netrig/server.py" "$rig" &
server=$!
for _ in $(seq 100); do
    [ -f "$rig/port" ] && break
    sleep 0.05
done
[ -f "$rig/port" ] || { echo "the web server of the rig did not come up" >&2; exit 1; }

status=0
PATH="$here/netrig:$PATH" NETRIG="$rig" "$@" || status=$?

count() { if [ -f "$1" ]; then wc -l <"$1"; else echo 0; fi; }
{
    echo "--- the stand-in for yt-dlp was asked $(count "$rig/asked.log") time(s)"
    [ -f "$rig/asked.log" ] && cut -d' ' -f2- "$rig/asked.log" | sed 's/^/    /'
    echo "--- the web server was asked $(count "$rig/requests.log") time(s)"
    [ -f "$rig/requests.log" ] && cut -d' ' -f2- "$rig/requests.log" | sed 's/^/    /'
} >&2
exit "$status"
