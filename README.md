# edm

edm is the evildojo media player. It plays music from a playlist, with visuals that move
to the sound, and it plays video, all of it in a terminal. The music can be files on disk
or videos of YouTube. Pictures are drawn as truecolour Unicode block glyphs through
[notcurses](https://github.com/dankamongmen/notcurses). Sound is decoded by
[FFmpeg](https://ffmpeg.org) and played by the program itself.

![The visual bars3d, with the bar that says what is playing](docs/bars3d.png)

It is written in Rust and is at version 0.1.0. It has been used on one machine, and built
from nothing on seven systems: see [where it has been tried](#where-it-has-been-tried).

## What it does

- **A playlist** is what the player opens on. Files named on the command line go into it
  and start to play. A folder stands for the music in it and in the folders in it, and an
  `.m3u8` or `.m3u` file for the files it names. More music is added from a browser of
  folders. Files are moved, removed and filtered, and a playlist is saved and opened
  again. What was added, removed, moved or opened is [taken back](#taking-back) with a key,
  and made again. It plays in its own order or shuffled, and loops the whole of it or one
  file.
- **From YouTube**, by the address of a video or of a playlist, on the command line or
  typed into the player. The sound of the video is played like any file of the playlist,
  with its title, its length, a place in it to go to, and its picture behind the list.
- **The cover of the album** lies behind the playlist while a file of it plays: the
  picture inside the file, or one beside it. It is dimmed, and the list is read over it.
- **Fourteen visuals** fill the terminal, drawn from the sound as it plays: its waveform,
  96 bands of its spectrum, how intense and how hard it is, and its beats. They change at
  a key, or by themselves.
- **No gap between files.** One file runs into the next with no silence put between them
  by the player. For WAV and FLAC the join is exact to the sample.
- **The mouse** does what the keys do: a click plays a file, the wheel moves through a
  list or sets the volume, a click on the bar goes to that place in the file, and a file
  is dragged to another place in the playlist.
- **Video** plays with its sound, in step with it.
- **What is no sound or video is turned away**, and edm says why: text, a picture, a pipe,
  an address it does not play from.

![The playlist, with the cover of an album behind it](docs/playlist.png)

All fourteen visuals, each under the name it is asked for by:

![The fourteen visuals](docs/visuals.png)

A video:

![A video playing](docs/video.png)

These pictures show what the program sends to the terminal. They were made with the tools
in [`tools/`](#how-it-is-tested), which paint it with the text in the Terminus console
font. They are not photographs of a terminal, where the font is whatever yours is.

## From nothing

On Debian, Ubuntu, Fedora, Arch and the systems made from them:

```sh
git clone https://github.com/mikedesu/edm.git
cd edm
tools/install-deps.sh
[ -f ~/.cargo/env ] && . ~/.cargo/env
make install
edm ~/Music
```

The script installs what is missing, once it has said what and asked. The line after it
puts the Rust that rustup may just have installed on the PATH of this shell, as a new
terminal would. `make install` builds edm and puts it in `~/.cargo/bin`, and the last line
plays a folder of music. What the script installs, and what edm needs elsewhere, is under
[What it needs](#what-it-needs). More ways to start it are under [Using it](#using-it).

## What it needs

To run:

- Linux, with sound through ALSA.
- A terminal that shows 24-bit colour, in a font that has block glyphs. Half blocks and
  quadrants are in most fonts. Sextants, which give six dots to a cell, are in fewer. edm
  draws with the densest kind that notcurses finds the terminal to have.
- `ffmpeg` and `ffprobe` where the shell finds them.
- notcurses 3.0.11 or newer.
- [`yt-dlp`](https://github.com/yt-dlp/yt-dlp) where the shell finds it, to play from
  YouTube. Without it everything else works as it does. YouTube changes often and `yt-dlp`
  follows it, so a `yt-dlp` that is months old may no longer find anything.

To build, as well:

- Rust 1.88 or newer.
- The headers of notcurses, and `pkg-config` to find them.
- libclang, which the bindings to notcurses are made with as part of the build.
- The headers of ALSA.

`tools/install-deps.sh` installs what of that is missing, on Debian, Ubuntu, Fedora, Arch
and the distributions made from them. It says first what it will do, and asks:

```sh
tools/install-deps.sh
```

Run it as yourself and not under sudo: it asks sudo for the packages alone. With `-n` it
says what it would do and stops there, and with `-y` it does not ask.

The packages come from the distribution. Two things do not:

- notcurses. The release of notcurses 3.0.17 is fetched from GitHub, held against the
  checksum written in the script, given a fix of two lines for tmux, built without the
  parts that edm does not use, and installed into `deps/notcurses` in this folder as
  static libraries, and nowhere else. That takes a minute or two. `make` finds it there,
  and the edm it builds has notcurses inside it, so that it needs nothing of `deps/` to
  run. Without the fix, edm does not start inside a tmux of 3.4 or newer that was built
  with sixel, as those of Arch and Ubuntu 26.04 are: see
  [where it has been tried](#where-it-has-been-tried). No notcurses of a distribution has
  the fix, so none is used.
- Rust, where there is none, or it is older than 1.88. Then [rustup](https://rustup.rs)
  installs it for you alone, into `~/.cargo` and `~/.rustup`.

`yt-dlp` it leaves to you, for the reason above. On Fedora the ffmpeg it installs is
`ffmpeg-free`, where there is no ffmpeg yet. That decodes MP3, AAC, FLAC, Opus and Vorbis,
but has no decoder of HEVC video, and decodes H.264 only through Cisco's openh264. The
ffmpeg of RPM Fusion has all of them.

Elsewhere, the lists above are what to install, under the names the system gives them,
with notcurses built from its source as its
[INSTALL.md](https://github.com/dankamongmen/notcurses/blob/master/INSTALL.md) says, and
`tools/notcurses-tmux-da1.patch` put into it first. edm hands notcurses pixels it has made
itself, and uses none of what notcurses has for reading picture and video files, so a
build with `-DUSE_MULTIMEDIA=none` is enough: it is the one the script makes.

## Building

```sh
make
target/release/edm --version
```

`make` is `cargo build --release --locked`, and `make help` lists what else the `Makefile`
has. Where the script has built notcurses into `deps/notcurses`, `make` tells pkg-config
to look there, and tells a clang of 16 or newer to let pass what it would otherwise stop
at in the headers of notcurses when the bindings are made. Without `make`, cargo has to be
told the same:

```sh
PKG_CONFIG_PATH=$PWD/deps/notcurses/lib/pkgconfig \
BINDGEN_EXTRA_CLANG_ARGS=-Wno-error=implicit-function-declaration \
  cargo build --release
```

To install the program for yourself:

```sh
make install
```

That builds it and has cargo put `edm` where cargo keeps programs, which is `~/.cargo/bin`
unless cargo was told otherwise. To install it for everyone on the machine, build it as
yourself and copy it as root:

```sh
make
sudo make install PREFIX=/usr/local
```

With a `PREFIX`, `make install` copies the program that `make` built to `PREFIX/bin` and
builds nothing, so that nothing is built as root. `make uninstall`, with the same `PREFIX`
if one was given, takes the program away again.

## Using it

```sh
edm ~/Music/an-album        # a folder: all the music in it and in the folders in it
edm one.flac two.mp3        # some files
edm                         # an empty playlist: `a` adds music from the folders on disk
edm evening.m3u8            # a playlist, opened under its own name
edm 'https://www.youtube.com/watch?v=jNQXAC9IVRw'    # a video of YouTube: its sound
edm 'https://www.youtube.com/playlist?list=...'      # a playlist of YouTube
edm -e plasma an-album      # open on a visual in place of the playlist
edm --auto 30 an-album      # a visual, and another one every 30 seconds
edm --no-cover an-album     # the playlist with no cover behind it
edm --shuffle --loop all ~/Music    # shuffled, and round again at the end
edm film.mkv                # a video
```

`edm --help` lists every option, every key and everything the mouse does. In the player,
`?` lists the keys. The ones used most:

| Key | What it does |
| --- | --- |
| `space` | start and stop the sound |
| `n` `p` | next file, previous file |
| `s` | shuffle, and the playlist's own order again |
| `l` | loop the playlist, then the file playing, then neither |
| `←` `→` | back and forward five seconds |
| `-` `+` | volume down and up |
| `enter` | play the file under the cursor |
| `a` | add music from the folders on disk |
| `u` | add a video or a playlist of YouTube by its address |
| `d` | remove the file under the cursor |
| `J` `K` | move it down, up |
| `z` `Z` | take back the last change to the playlist, make it again |
| `/` | show only the files with what is typed in title or path |
| `w` `o` | save the playlist under a name, open a saved one |
| `tab` | show a visual, and the playlist again |
| `v` | the next visual |
| `q` | quit |

A playlist is not kept unless it is saved. Saved ones are `.m3u8` files in
`~/.local/share/edm/playlists`, or under `$XDG_DATA_HOME` where that is set.

While a video plays there are three keys: `q` quits, `space` stops and starts it, and `f`
shows the frame rate.

### Taking back

`z` takes back the last change to the playlist, and `Z` makes again what was taken back:
an undo and a redo. What was taken back can be made again until another change is made.
A thousand changes are kept, as many as vim keeps.

- A change is a file removed, a file moved, music added, or a saved playlist opened in
  place of this one. A file carried along with `J`, `K` or the mouse is one change,
  however far it went, and all that came in by one `a` or one `u` is one change.
- What plays plays on. Where what is taken back or made again takes out the file that
  plays, the next one plays in its place, as with `d`, and with none to come the sound
  stops.
- The playlist that was there before one was opened comes back as it was: the file that
  played in it plays on from the place it had got to, with the cursor where it was.
  Opened again with `Z`, the other comes back the same way.
- A playlist of YouTube that is still coming in when it is taken back stops coming in.
  Made again, it is read on from where it had got to.
- A file put back is in its old place, and in its old turn in the shuffle.
- A saved playlist that says `(changed)` beside its name says it no longer when what was
  done to it since it was saved is taken back.
- The filter, the shuffle, the loop and the volume are no changes to the playlist. Their
  own keys put them back.

### From YouTube

An address of YouTube names a video or a playlist. Quote it on the command line: it has a
`?` in it, which a shell takes for its own.

```sh
edm 'https://www.youtube.com/watch?v=jNQXAC9IVRw'
edm 'https://youtu.be/jNQXAC9IVRw' an-album          # among files, in the order named
edm 'https://www.youtube.com/playlist?list=PLOtNYlNIGer0jmWpFtTWqMkfP56iuZg1w'
```

In the player, `u` asks for an address, and the bottom line says what the address leads
to while it is typed, or why it will not do. A terminal puts in what was copied elsewhere
as if it were typed. Several addresses can go in at once, with spaces between them.

A video goes into the playlist as its address, and its sound is played. An address that
names a video and the playlist it was found in is the video. A playlist comes in at the
end of the list as YouTube lists it, a hundred or so videos at a time, each under the
title and the length the playlist gives. A saved playlist holds the addresses, each with
its title, as other players write that too.

What to expect:

- `yt-dlp` is asked where the sound of a video is, which takes four to nine seconds on
  the machine this was written on. Until the first of the sound is heard, the video is
  marked `…` where a file that plays is marked `▶`. The video that comes next is asked
  about ahead of time: it starts as a file does, and follows with no gap.
- Nothing is kept on disk. The sound is read from YouTube as it plays, ten seconds ahead.
- Going to another place in a video takes a second or two for a video that many are
  watching, and up to nine for one that few are: YouTube has to fetch that part itself.
  With the mouse, the sound goes to where the button is let go, and nowhere on the way.
- A video that is sent as it happens plays from where it is now. It takes ten seconds or
  more to begin, has no length and no other place in it to go to.
- A video that cannot be had says why on its line, in the words of `yt-dlp`, and the
  next one plays: it is private, it was taken down, YouTube wants to be signed in to.
  Enter on it tries it again. Three in a row stop the playing, where going on would ask
  YouTube about every video that is left. If the net was down, nothing is held against
  any video: each is tried again when its turn comes.
- `yt-dlp` reads its own settings, in `~/.config/yt-dlp/config`. That is the place for
  what it needs to be told about a machine: a proxy, or the browser to take cookies from
  for videos that want to be signed in to.

On a machine that has an address of IPv6 and no way out for it, `yt-dlp` tries that way
first for every connection, and a video takes fifteen seconds or more to begin. edm finds
out once whether IPv6 gets through to YouTube, and tells `yt-dlp` to keep to IPv4 where it
does not.

A name on the net is looked up afresh by every program that is started for a video, and a
lookup that gets lost on the way costs the five seconds the C library waits before it
asks again. edm has itself and the programs it starts wait one second and ask three times.
It does that through `RES_OPTIONS` in their environment, and leaves that alone where it
is set already.

### What is turned away

What is named on the command line is looked at before it is let in:

- What is not there, may not be read, or is empty.
- What is no file: a pipe, a socket, a device.
- A file with no sound or video in it. A picture, text and a list of other files are
  each said to be what they are. A file whose name says that it is music is let in as it
  is, and is found out when its tags are read: then it stays in the list, with the reason
  on its line, and is passed over.
- An address of anything that is not a video or a playlist of YouTube. An address of
  Spotify is known for what it is, and is not played yet.

```
$ edm notes.txt cover.png 'https://example.com/song.mp3'
edm: notes.txt: it is text
edm: cover.png: it is a picture
edm: https://example.com/song.mp3: edm plays from YouTube, and from nowhere else on the net
```

With nothing left to play, edm ends there with status 1. With something left, it plays
that, and says what was turned away on the bottom line and again when it ends.

A file is handed to `ffmpeg` by its whole path, from the root down, so that no name is
read as an option or as an address in a notation of `ffmpeg`'s own: `concat:a.mp3|b.mp3`
is a file of that name, which is not there.

### The cover

While a file plays, the cover of its album lies behind the playlist, in the corner at the
bottom right. It is the picture inside the file, if the file holds one. Else it is a
picture in the same folder: one that is named as the file is, or one named `cover`,
`folder`, `front`, `album` or `albumart`, whatever the capitals, as a JPEG, a PNG, a WebP,
a GIF or a BMP. A file with neither has no cover. For a video of YouTube it is the picture
that stands for the video there, and that is the one picture that is fetched from the net.

A cover is dimmed, a bright one further than a dark one, and comes up out of the dark at
its left edge, where the titles run into it. Behind a title it is half as bright again. A
cell of a terminal holds one glyph in two colours, so where a letter stands the picture
can give no more than the colour behind it. `--no-cover` leaves the cover out.

### The mouse

A click plays a file, opens a saved playlist, goes into a folder, or marks a file there.
The right button goes back. The wheel moves through a list, and over the bar and over a
visual it is the volume. A click on the upper line of the bar goes to that place in the
file, and one on the title stops and starts the sound. A click on a visual goes on to the
next one. A file of the playlist that is held and dragged is moved. A click on a key that
is named on the bottom line does what that key does.

While edm has the mouse, the terminal does not select text with it. In terminator, as in
most terminals, holding shift gives the mouse back to the terminal for as long as it is
held. `--no-mouse` leaves it there for good.

### Between one file and the next

One file runs into the next with no gap put between them by the player, and for WAV and
FLAC the join is exact to the sample. Beyond that:

- `n`, `p` and `enter` are not such a join. They cut the sound off where it stands and
  start the other file a moment later.
- The player joins what the decoder hands it, and for some kinds of file that is more
  than the sound. AAC in an `.m4a` comes out of FFmpeg filled up to whole frames of 1024
  samples, which leaves up to 21 ms of fading or silence at the end of each file. Ogg
  Vorbis made by FFmpeg starts 3 ms late. MP3 from LAME, and Opus, come out at the right
  length, a little rough in the few milliseconds either side of the join.
- A file shorter than a tenth of a second or so is still followed by a gap.

All of that was measured, by recording what the player sends to a sound server. None of
it is a judgement by ear.

## Where it has been tried

On one machine, and listened to there: Debian 12 on x86-64, in terminator, both inside
tmux 3.3a and outside it, with notcurses 3.0.17, FFmpeg 5.1.9, PulseAudio behind ALSA,
yt-dlp 2026.10.26 and Rust 1.99. With Rust 1.88 it was built and its tests were run, and
no more than that. No other machine and no other terminal has played it.

Built from nothing with `tools/install-deps.sh` on 2026-12-12, each in a system of its own
made from the distribution's official image, on x86-64: Debian 12 and 13, Ubuntu 22.04,
24.04 and 26.04, Fedora 45 and Arch. On each, the script installed what was missing, from
the packages to Rust 1.100.1 and notcurses 3.0.17, in one to two minutes there. `make
check` passed, `make install` installed edm, and the installed edm drew `firewheel`
inside that system's own tmux, of which a picture was taken. Those systems had no sound
card, and nobody listened.

Inside tmux:

- tmux passes 24-bit colour on only if it believes the terminal outside takes it.
  Otherwise it turns every colour into one of 256, and dark tones come out grey. edm
  sees that and, when it ends, prints the line to put into `~/.tmux.conf`. For a terminal
  that calls itself `xterm-256color` it is:

  ```
  set -as terminal-features ',xterm-256color:RGB'
  ```

- A terminal can tell a program when its window comes to the front, and edm asks it to,
  so that the click that brings it there does nothing more. tmux passes that on only
  with:

  ```
  set -g focus-events on
  ```

  Without that line, the click that brings the terminal to the front also plays whatever
  file is under it.
- tmux leaves out characters that the C library of the system does not know. On Debian 12
  those are the octants, so edm draws with sextants there.
- tmux 3.4 and newer, where built with sixel, answer the question of what the terminal is
  in a way that no notcurses up to 3.0.18 knows, and a program on notcurses then waits
  for good as it starts:
  [notcurses issue 2736](https://github.com/dankamongmen/notcurses/issues/2736). Of the
  systems above, the tmux of Debian 13, Ubuntu 24.04 and 26.04, Fedora 45 and Arch answer
  that way, and those of Debian 12 and Ubuntu 22.04 do not. The notcurses that
  `tools/install-deps.sh` builds has the fix from that issue put in, and edm built with
  it started in all of them. edm built on a notcurses without the fix, as every one of a
  distribution is, does not: on Arch and on Ubuntu 26.04 that was seen.

`--blitter` picks the glyphs to draw with: `half`, `quad`, `sex` or `oct`, for two, four,
six or eight dots to a cell.

## Still to come

What edm is to do, and does not do yet:

- Seeking in a video, and videos in a playlist. For now a video plays alone, and
  `--start` says where it begins.
- Settings that are kept. For now, what is to be other than usual is said on the command
  line each time.
- Playing from Spotify. Its addresses are read and told for what they are already, a
  track or a list.
- Playing from sites other than YouTube, and files and stations by their address on the
  web.
- Showing a video of YouTube. For now its sound is played, as music of the playlist.
- Going into a playlist of YouTube that a playlist file names. For now such a line is
  left out, and counted. A video in a playlist file is taken.

## How it is put together

A picture is a buffer of plain pixels until the last step, where `src/term.rs` turns it
into glyphs. That is the only file that knows about notcurses, and video, visuals and
covers all go through it. The sound is decoded by `ffmpeg`, as a child process that writes raw
samples to a pipe, and played through [cpal](https://github.com/RustAudio/cpal). The place
the sound device has got to is the clock that everything else is timed by. For a video of
YouTube, `yt-dlp` names a stream, and that same `ffmpeg` reads it from the net.

| File | What is in it |
| --- | --- |
| `src/main.rs` | the command line, and the video player |
| `src/music.rs` | the music player: playlist, sound, visuals, keys and mouse |
| `src/audio.rs` | sound decoded and played, and one file joined to the next |
| `src/clock.rs` | the media clock |
| `src/media.rs` | `ffprobe` and `ffmpeg` as child processes, and what counts as media |
| `src/net.rs` | music from the net: which addresses are known, and `yt-dlp` asked about them |
| `src/json.rs` | just enough of JSON to read what `yt-dlp` prints |
| `src/analysis.rs`, `src/fft.rs` | what the sound is doing: waveform, spectrum, levels, intensity, hardness, beats |
| `src/effects.rs`, `src/effects/` | the visuals, a file each |
| `src/canvas.rs` | the picture a visual draws on, and its colours |
| `src/layout.rs` | where a picture goes on the grid of cells |
| `src/term.rs` | the terminal: cells, glyphs, keys, mouse |
| `src/playlist.rs` | the files to play, their order and their shuffle, and what was done to them, to be taken back |
| `src/library.rs` | music as it lies on disk: folders, playlists, where things are kept, and what a thing named stands for |
| `src/browser.rs` | the way through the folders to pick music from |
| `src/tags.rs` | titles and lengths, read in the background |
| `src/cover.rs` | the cover of an album: where it is found, and how it lies behind the playlist |
| `src/views.rs` | what the player shows as text |

`cargo doc --no-deps --document-private-items` makes pages of what each of them says of
itself.

### Writing a visual

A visual implements `Effect` in `src/effects.rs`: a name, and `draw`, which is handed a
`Canvas` of pixels and a `Scene` that tells what the sound is doing and how much time has
passed. It knows nothing of terminals or sound devices. A new one is a file in
`src/effects/`, a line in `effects::all()`, and its name in the help in `src/main.rs`. A
test fails if the help does not name it.

`cargo test --release how_long -- --ignored --nocapture` prints how long each visual takes
to draw a picture.

## How it is tested

```sh
cargo test
```

runs some 530 tests in about ten seconds. They need `ffmpeg`. They open no sound device,
make no sound, and ask nothing of the net: where `yt-dlp` would be asked, a test answers
in its place. `make check` runs them after rustfmt and clippy, and is what a change has
to pass.

```sh
cargo test review_ -- --include-ignored
```

adds three that are too slow for every run, and takes half a minute: the sound engine
against a model of it under random steps, the engine with real decoders and threads, and
the player with keys pressed at random.

The scripts in `tools/` run the program where nobody watches or listens: in a tmux server
of their own, and with a sound server of their own. Each says at its top how it is used.

```sh
# A picture of what the program draws, five seconds in.
tools/headless-shot.sh -w 5 -o shot.png -- \
    target/release/edm --no-audio -e plasma song.flac

# Press keys, click, and read the screen.
tools/headless-drive.sh wait:2 key:j show click:10x4 wait:1 tail:3 key:q wait:1 status -- \
    target/release/edm --no-audio an-album

# Record what is played, and look in the recording for places where the sound stops.
tools/headless-listen.sh -o heard.raw -- \
    tools/headless-drive.sh wait:12 key:q wait:1 status -- \
    target/release/edm --volume 5 a.flac b.flac
tools/heard.py zeros heard.raw

# Play from a YouTube that is not there: a web server on this machine, and a stand-in for
# yt-dlp that answers about its files. Faults can be had on demand.
tools/netrig.sh tools/headless-drive.sh wait:3 show key:q wait:0.5 status -- \
    target/release/edm --no-audio --no-cover 'https://www.youtube.com/playlist?list=PLmixed'
```

They need tmux, `script` and Python 3. The one that listens needs PulseAudio. Text in a
picture is drawn in the Terminus console font, which Debian has in `console-setup-linux`,
and comes out as dashes where that is missing.

## Licence

edm is under the Apache License, Version 2.0. See [`LICENSE`](LICENSE).

## Thanks

To [notcurses](https://github.com/dankamongmen/notcurses), which is what makes a terminal
worth drawing on. To [FFmpeg](https://ffmpeg.org), which reads the files. To
[cpal](https://github.com/RustAudio/cpal), which plays the sound. To
[yt-dlp](https://github.com/yt-dlp/yt-dlp), which finds the sound of a video.
