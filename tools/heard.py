#!/usr/bin/env python3
"""Look at a recording of what a program played for the places where the sound breaks off.

Reads what headless-listen.sh writes: 48 kHz stereo samples, 32-bit floats, little-endian.
This is a way to check, without ears, that a player puts nothing between two files.

usage: heard.py tone RECORDING.raw [FREQUENCY]
       heard.py zeros RECORDING.raw [LEAST_MS]

`tone` is for a recording of one steady tone of FREQUENCY Hz [440], such as a tone cut into
several files and played back as one. A steady sine obeys x[n+1] = 2 cos(w) x[n] - x[n-1].
What is left over of that sum is next to nothing wherever the tone runs on, and stands out
wherever a frame was lost, doubled or silent. Every place where it stands out is printed,
with how much silence there is around it. A single frame lost or doubled is found, unless
the tone happens to be at its crest there.

`zeros` is for a recording of music. A player that waits between two files hands the sound
device zeros meanwhile. Every run of frames that are exactly zero in both channels and at
least LEAST_MS long [5] is printed. Files often hold such silence at their own ends, so a
run tells of the player only when it is set against the same files played another way.

Both leave out the silence before the first sound and after the last.
"""

import math
import struct
import sys

RATE = 48000

# What is left over of the sum, as a share of the loudest sample, counts as a break above
# this. A frame lost in mid-swing of a 440 Hz tone leaves about 0.05.
BREAK = 0.002

# Breaks closer together than this many frames are one break.
APART = RATE // 20


def read(path):
    """The frames of the recording at `path`, as (left, right) pairs."""
    with open(path, "rb") as file:
        raw = file.read()
    return list(struct.iter_unpack("<ff", raw[: len(raw) // 8 * 8]))


def tone(path, frequency):
    left = [frame[0] for frame in read(path)]
    peak = max((abs(sample) for sample in left), default=0.0)
    print(f"{len(left)} frames, {len(left) / RATE:.3f} s, peak {peak:.6g}")
    if peak == 0.0:
        print("nothing but silence")
        return
    loud = [index for index, sample in enumerate(left) if abs(sample) > peak * 0.05]
    first, last = loud[0], loud[-1]
    print(f"sound from frame {first} to {last}: {(last - first + 1) / RATE:.4f} s")

    k = 2.0 * math.cos(2.0 * math.pi * frequency / RATE)
    breaks = []
    for n in range(first + 1, last):
        if abs(left[n + 1] - k * left[n] + left[n - 1]) > peak * BREAK:
            if breaks and n - breaks[-1][1] < APART:
                breaks[-1][1] = n
            else:
                breaks.append([n, n])
    if not breaks:
        print("the tone runs through from beginning to end")
    for start, end in breaks:
        around = left[max(first, start - 480) : min(last, end + 480)]
        silent = sum(1 for sample in around if abs(sample) < peak * 0.01)
        print(
            f"break at {(start - first) / RATE:.4f} s into the sound, "
            f"{end - start + 1} frames long ({(end - start + 1) * 1000 / RATE:.1f} ms), "
            f"{silent} silent frames near it ({silent * 1000 / RATE:.1f} ms)"
        )


def zeros(path, least_ms):
    quiet = [left == 0.0 and right == 0.0 for left, right in read(path)]
    sounding = [index for index, zero in enumerate(quiet) if not zero]
    if not sounding:
        print("nothing but silence")
        return
    first, last = sounding[0], sounding[-1]
    print(f"sound from frame {first} to {last}: {(last - first + 1) / RATE:.4f} s")
    found = False
    run_start = None
    for index in range(first, last + 1):
        if quiet[index]:
            if run_start is None:
                run_start = index
        elif run_start is not None:
            length = index - run_start
            if length * 1000 / RATE >= least_ms:
                found = True
                print(
                    f"zeros at {(run_start - first) / RATE:.4f} s into the sound for "
                    f"{length} frames ({length * 1000 / RATE:.1f} ms)"
                )
            run_start = None
    if not found:
        print(f"no run of zeros of {least_ms:g} ms or more")


def main(argv):
    if len(argv) < 3 or argv[1] not in ("tone", "zeros"):
        sys.exit(__doc__)
    if argv[1] == "tone":
        tone(argv[2], float(argv[3]) if len(argv) > 3 else 440.0)
    else:
        zeros(argv[2], float(argv[3]) if len(argv) > 3 else 5.0)


if __name__ == "__main__":
    main(sys.argv)
