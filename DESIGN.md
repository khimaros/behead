# design

## roles

android auto has two ends. the car headunit is the usb host, the tls client,
and the display. the phone is the usb device, the tls server, and the source
of video. this project implements the phone end.

    application -> h.264 encoder -> behead (this project) -> transport -> car
    application <- input events  <- behead (this project) <- transport <- car

## crates

`crates/aap` is the protocol core. it is `no_std` and does no io: bytes from
the transport go into `Session::receive`, bytes for the transport come out of
`Session::take_output`. tls sits behind the `Tls` trait in memory-bio style.
this is what lets one core serve linux hosts and microcontrollers.

- `frame.rs`: wire framing and reassembly from arbitrary read boundaries
- `proto.rs`: message ids and protobuf messages, written by hand with prost
  derive so there is no build script and no protoc dependency
- `session.rs`: the phone side state machine
- `h264.rs`: annex-b access unit splitting
- `text.rs`: input events as the text lines the README documents
- `accessory.rs`: the android open accessory handshake: the ids, the
  interface's descriptors, and what to answer each control request

`crates/link` is one headunit connection for a host with threads: the
session on a byte stream, a thread writing what the session queues, and the
wait for room in the headunit's ack window. the host passes in the stream,
the tls endpoint and a handler for session events.

`crates/server` is the linux binary, `behead`. it owns the transport, the
rustls endpoint, the encoder child process, input delivery, the built-in web
interface (`web.rs`, `web.html`, `log.rs`), and a systemd-logind sleep block
inhibitor (`inhibit.rs`) held for the duration of each authenticated session
via `systemd-inhibit --what=sleep --mode=block cat` (releasing on stdin close
or process death, and failing softly where logind or `systemd-inhibit` is
absent).

`esp32` is the firmware for the esp32-p4, outside the workspace because it
has a target and a toolchain of its own. it is the same three layers on
other ground: `aap` and `crates/link` unchanged, tinyusb where linux has
functionfs, mbedtls where linux has rustls (ring has no 32 bit risc-v
support), and `crates/launcher`'s drawing fed to the chip's h.264 encoder
where linux pipes a command into x264. the launcher draws on a `Surface`, which is
rgb on linux and the encoder's packed yuv on the chip: making that yuv of
an rgb picture, on the cpu or in the chip's pixel accelerator, took longer
than drawing and encoding together. it uses esp-idf through `esp-idf-sys`, since the
encoder's driver and the high speed usb port exist only there. it runs on
a board over the chip's full speed port (see esp32/README.md).

the chip has two cores, and everything that starts a usb transfer is kept
on the one the usb interrupt is on: tinyusb's task by its setting, and the
threads that write to the headunit and switch the device's identity by
`usb::on_usb_core`. tinyusb's driver guards a transfer it is starting by
stopping interrupts on its own core, which keeps its interrupt handler out
only there. from the other core the two wrote one endpoint at once, and a
transfer was lost for good after minutes of streaming. drawing, encoding
and music are free to run on either core.

## session flow

1. headunit sends a version request, we answer with a version response
2. tls 1.2 handshake carried inside plain frames on channel 0. we request the
   headunit certificate and accept any. the phone certificate comes from an
   ordered list: a tls 1.2 ClientHello carries nothing that says which
   authority the headunit trusts, so a handshake that starts and never
   finishes moves the next connection on to the next certificate, wrapping
   around. an accepted certificate stays in use
3. headunit sends auth complete, we send a service discovery request. a
   negative status in it is the headunit refusing the phone certificate
   after a finished handshake, as the Kia EV6 and the DHU do: the session
   ends there and the next connection gets the next certificate, as in step
   2. a plaintext `0x00ff` (`UNEXPECTED_MESSAGE`) that a headunit marks
   encrypted (as the Kia EV6 does on error replies) bypasses TLS and logs as
   an unexpected message without ending a live session; any other frame
   marked encrypted that is no TLS record ends the session with its bytes
   logged before reaching rustls
4. from the service discovery response we open the video and input channels,
   and the media audio and microphone channels when there is a command for
   them. a video channel is one with that stream type, or with none and video
   configs, as Google's DHU sends it
5. video: setup request (h.264 baseline), wait for setup response and video
   focus, send start, then one access unit per media message
6. input: binding request for the advertised keycodes, then input events arrive
7. media audio: setup request (pcm), then wait until the audio source actually
   produces sound before asking for focus on the control channel. start once
   the headunit grants focus, stop and release focus after sustained silence so
   the car's radio can resume, or stop if the headunit takes focus back
   unprompted
8. microphone: as on a phone, opened for a voice session alone. the voice
   key (84) sends a microphone open request, and pressing it again, or the
   `--mic-cmd` command exiting, sends one to close it. no setup request:
   setup is for what the headunit plays, and Google's DHU answers one here
   with an unexpected message (0x00ff) and never opens; openauto takes
   either. while open the headunit sends timestamped PCM, each packet acked

an unexpected message (0x00ff, no body) on any channel is the headunit
saying it did not expect what the phone last sent there, and is logged as
that. an audio underflow (0x800b on the media channel) is the headunit
running out of media audio: it sends one for each packet it missed, so they
are logged at most once every 10 seconds, with a count

every outgoing protobuf scalar is written even when zero, because headunits
parse these messages as proto2 with required fields.

## video

the server runs a configurable shell command that writes annex-b h.264 to
stdout, with `{width}`, `{height}` and `{fps}` replaced by the mode the
headunit negotiated. this keeps capture and encoding outside the binary:
x264 on a laptop, the v4l2 hardware encoder on rpi4, a file in tests.

parameter sets (sps/pps) are sent once per stream as an untimestamped media
message, matching how a phone delivers codec config. pictures follow with a
microsecond timestamp.

flow control follows the headunit ack window: no more than `max_unacked`
pictures are in flight. when the window is full the encoder pipe backs up.
that trades latency for an unbroken stream; dropping frames instead needs a
way to ask the encoder for a keyframe, which the command interface lacks.

an access unit is released when the first nal of the next one arrives, or
when the encoder has been quiet for 10 ms. encoders write a picture in one
go, so a pause means it is complete, and without it the last picture before
a still screen would wait forever for the next. an encoder that stalls for
longer in the middle of a picture would have it sent in two parts.

the command (`video.rs`) outlives video focus and connections: the driver
switching to the car's own screen and back, or a reconnect, must not
restart what the phone shows. while no headunit is watching, its pictures
are read and dropped, so it never blocks. a headunit that missed part of
the stream picks it up at the next keyframe, which it can only decode from;
a keyframe is an idr picture, or a unit that carries parameter sets. x264
puts the parameter sets in front of every keyframe of a raw stream; a
hardware encoder may write them only once, at the start, so `video.rs`
keeps the last ones it saw and puts them in front of the keyframe a
headunit resumes at. a new mode, or
the command exiting, starts it afresh.

the command runs in a process group of its own, and stopping it sends the
whole group SIGTERM, then SIGKILL after two seconds. that reaches
everything a session starts, such as a compositor, not only the shell. the
shell also gets SIGTERM from the kernel if the server dies without stopping
it (PR_SET_PDEATHSIG).

### desktop sessions

the session scripts in `sessions/` are video commands that run a headless
wlroots compositor at the negotiated mode, rendering on the cpu (pixman),
captured by wf-recorder into x264. input comes from the `--uinput` devices
through the compositor's libinput backend. `lib.sh` holds what they share.

the cpu is the default because it works everywhere, the test vm included,
whose render node has no 3d behind it. BEHEAD_RENDERER names another
wlroots renderer; with `gles2` the compositor uses the gpu's render node,
and waydroid.sh leaves android on the gpu `waydroid init` found instead of
setting swiftshader. measured on the rpi4 at 800x480 (2026-10-03, cpu then
gpu): osmand~ cold start 7.2 to 8.8 s against 3.4 to 4.3 s, settings 2.0 to
2.4 s against 0.7 to 1.2 s, the launcher's median frame 31 ms against 12 ms,
its 95th percentile 117 ms against 36 ms, and surfaceflinger idle at 44% of
a core against 5%. what stays is the capture: wf-recorder with x264 takes
45% of a core whatever is on screen.

the sessions choose their encoder in `sessions/encoder.sh`: the hardware
one (`h264_v4l2m2m`, the pi 4's) for pictures of 500000 pixels and more
where a one frame trial encode with ffmpeg succeeds, x264 otherwise, and
x264 again if the hardware recorder ends while the compositor lives.
`BEHEAD_ENCODER=x264` or `v4l2m2m` names one outright. the size limit comes
from the pi (2026-10-04, wf-recorder's share of a core and touch to picture
through the kiosk, x264 then hardware): at 800x480, 48% against 37% and
103 ms against 170 ms; at 1280x720, 95% against 63%. the hardware saves
little on a small picture, since reading the screen back and converting it
stay in software, and it holds pictures back a frame or two. at 720p x264
is at the limit of its one thread, so there the hardware is worth its
delay. it is given yuv420p: with nv12, which it also accepts, the picture
comes out green from halfway down, from ffmpeg as from wf-recorder. it
takes a bit rate in place of a quality, 0.35 bits per pixel, has its
profile set to baseline, and reports level 4 whatever it is asked.

the pipe demo keeps x264 through ffmpeg: with the hardware encoder its
touch to picture time on the pi goes from 34 ms to 67 ms, past the 50 ms
it is held to.

- `kiosk.sh`: sway, with one application full screen.
- `phosh.sh`: phoc with the phosh shell, on a session bus of its own and
  without gnome-session. settings come from a keyfile in the session's
  runtime directory, so the screen neither locks nor blanks. phosh locks at
  startup unless GDMSESSION says a display manager already let the user in,
  so the script sets it. a pulseaudio of the session's own gives its
  applications sound (see audio). the overview opens by a swipe, which a
  car without a touchscreen cannot make, so the keyfile binds the car's
  home button (XF86HomePage) to phosh's toggle-overview, which has no key
  by default.
- `waydroid.sh`: android's full ui in the kiosk. it loads binder with the
  three legacy devices, since debian's kernel has no binderfs, starts the
  container, and stops the android session when the car session ends,
  because android outlives its window. each android app is a wayland
  window of its own. without a gpu android renders with swiftshader.
  apps reach android two ways. the session installs apks it finds, which
  needs android running and takes minutes on a small machine.
  `tools/preinstall-apks.py` instead writes them into the system image at
  build time, under `/system/app`, where android registers what it finds on
  every start. it edits the ext4 image with debugfs, so it needs neither
  root nor an android of the target's architecture, which an image build on
  another architecture could not run. android does not unpack the native
  libraries of apps in its image, so the tool stores them beside the apk. an
  app android already holds under `/data` from an earlier install stays in
  use there, as an update of the one in the image.

every session has a session bus of its own, in its runtime directory, which
BEHEAD_RUNTIME_DIR can name. phosh needs one, and so does waydroid, whose
`waydroid app` commands find the session through it: from outside the
session they report it stopped unless pointed at that bus. waydroid also
binds a pulseaudio socket from the runtime directory into android whether
one exists or not, and android does not start without it, so `lib.sh` puts
an empty stand-in there. android's sound goes nowhere until a session runs a
sound server.

notes:
- wf-recorder normally captures only when the screen changes. a still
  screen then sends nothing, and openauto shows a picture only once more
  follow it, so a still phosh overview stayed black. the scripts capture
  every frame at the negotiated rate instead; repeats of a still picture
  are tens of bytes each.
- wf-recorder gives x264 a microsecond timebase, which x264 reads as the
  frame rate, so the scripts set the h.264 level from the mode instead.
- the scripts follow their parent process and their compositor, and end
  when either goes: a server that dies without stopping them still takes
  the compositor with it, and a compositor that dies does not leave
  wf-recorder hanging. wf-recorder ignores SIGTERM once its compositor is
  gone, so it gets SIGKILL.
- like any video command, a session survives focus changes and reconnects,
  so the applications in it keep running.

## audio

`--audio-cmd` writes pcm at the format of the headunit's media channel, and
the server sends it in 40 ms packets, within the ack window like video.
packets are timestamped by the samples sent before them rather than by the
clock, so the timestamps stay exact whatever the pipe does. the command must
produce audio in real time; the server does not pace it. video and audio
share `Flow` in `session.rs`: setup, focus, ack window and start or stop.

the two streams carry clocks of their own, and a car plays each as it
arrives, so nothing lines them up. the picture arrives later: it is
captured, encoded, and decoded by the car, while sound is only recorded.
`--audio-delay` holds each audio packet that long after it was read
(`audio.rs`), in 40 ms steps. the right value depends on the host and the
car, so it is a setting, `AUDIO_DELAY` in a session's `.env`, and kodi's
150 ms is a guess by ear still to be measured.

media audio is opened only with `--audio-cmd`, and audio focus is claimed only
once the command produces non-silent pcm and released after two seconds of
silence (or quiet), so a silent session leaves the car's own radio playing.
the firmware does the same directly from the launcher's player state. guidance
(speech) and system audio channels are not opened yet.

`--mic-cmd` reads the headunit microphone, one run of it for each voice
session: it starts when the voice key opens the microphone and is stopped
when the key closes it. a command that has heard enough ends the session by
exiting, as an assistant does when the driver stops speaking. the
microphone used to stay open for the whole session, which the DHU took as
the microphone being in use, and a car may show as listening. writes to the
command never block the session: they go in pieces no larger
than PIPE_BUF, which the kernel writes whole or not at all, so audio the
command has no room for is dropped without splitting a sample.

behead does not talk to a sound server. for kodi an alsa loopback stands in
for one: kodi plays into one end and `sessions/audio.sh` records the other
with `arecord`. kodi does not follow alsa's default device: it picks a card
of its own at its first start and stores that, so pointing the default at
the loopback (an `.asoundrc`) was tried and did not work. `kodi.sh` instead
writes the device into the settings of a kodi that has none, after loading
the module, since kodi replaces a stored device it cannot find. the pi's
unit always passes `--audio-cmd ${AUDIO_CMD}`, which a session's `.env` file
sets, and the server takes an empty command for none.

applications that play through a sound server get one in the session:
`start_sound` in `lib.sh` runs a pulseaudio in the session's runtime
directory whose only sink is the loopback's playback end, so `audio.sh`
serves it unchanged. phosh.sh starts it; android's sound would go the same
way and is not wired yet. the sink is fixed at 48000 hz stereo, the format
of the car's media channel, because the loopback makes both ends use one
format and `arecord` asks for the car's. pipewire was tried first, as one
process with its pulseaudio module and a static alsa sink: a client connects
but nothing links its stream to the sink, which is a session manager's job
(wireplumber), and the loopback's sink took no port configuration by itself
either. one pulseaudio does both.

the sources disagree on three audio details (quirk candidates under R9):
audio type 4 (alarm vs telephony), audio focus type 3, and the field order of
the microphone response. none of them affects what behead sends or reads.

## input

touch and button events become text lines, printed to stdout and written to
the video command's stdin. so do the two kinds of event a car's other
controls send, fields 5 and 6 of the input event, which AACS leaves out and
aasdk has: relative, a rotary knob's turns in detents under key code 65536,
and absolute, a control's position. a knob's tilt and click are ordinary
dpad buttons. `--uinput` types a knob's turn as keys, described below, and
does not pass absolute events on, so only a video command reading the lines
sees those.

a headunit may offer more than one input service, a touchpad or a set of
buttons beside the touchscreen, each on a channel of its own. every one is
opened and sent a binding request for its keys, since a headunit sends
nothing from an input service it was not asked to bind. a touchpad's
touches are field 7 of the input event, the touchscreen's message in the
pad's coordinates, and come out as `touchpad` lines. the server logs what
each input service offers at service discovery.

what arrives unread is kept visible, because a car is the only source for
what its controls send: `proto::unknown_fields` walks the top level of an
input or sensor event for field numbers prost has no member for, and a
message with an id no channel handles is passed on whole. both become
`unknown` lines, on stdout and to the video command, so the demo shows
them on the car's own screen. the stdin pipe is non-blocking: a command that
does not read its input loses lines instead of stalling the session.

with `--uinput`, `uinput.rs` also creates two kernel input devices once
service discovery arrives, and removes them when the session ends. that way
any compositor reading input through libinput (sway, phoc, mutter) sees the
car as local hardware, without a per-compositor injection path.
- `behead touchscreen`: multitouch protocol b, one slot per android pointer
  id, plus single touch emulation, which libinput requires. its range is the
  touch area from discovery, not the video mode: libinput scales a
  touchscreen's range onto the output it is mapped to, so the compositor
  handles any difference between the two.
- `behead keys`: the advertised android key codes that have a linux
  equivalent (home to KEY_HOMEPAGE, back to KEY_BACK, dpad, media, volume).
  a car that lists the rotary knob also gets the keys its turn types, one
  press and release per detent. keys were chosen over a wheel axis because
  a wheel scrolls whatever lies under a pointer the car has no way to move,
  while keys go to whatever has focus. no pair of keys suits every
  application, so `--knob` picks: tab and shift+tab, which most toolkits
  read as next and previous, or down and up for kodi, where tab switches
  to the player. an application made for a desk wants all of them at
  different moments, so `--knob` takes a list, and the knob's click, held,
  steps through it (`Dial` in uinput.rs): the click then counts when it is
  let go, by how long it was down, where otherwise an application gets it
  as it is. writing is one of the uses, with no keyboard drawn for it: the
  text an application shows is where the letter being chosen is seen, each
  detent a backspace and the next letter. the server cannot draw, so it
  names the knob's use to the session on a line, and phosh.sh has the shell
  show it as a note. the wheel is there all the same, as `--knob scroll`, for
  the one thing nothing else does: comaps, a map made for a desk, zooms for
  a wheel and not for a key, a double tap or two fingers. the wheel is a
  device of its own, `behead knob`, with the button and the two axes a wheel
  needs beside it to be taken for a mouse. the axes are absolute, and every
  notch first puts the pointer in the middle of the screen, so that a map
  zooms about its middle and not about wherever a pointer was left. it
  gets there from a step beside it: the kernel drops a position that is
  the one before, and phoc 0.46 gives a wheel to nothing after a finger
  was on the screen, until the pointer moves again.

## sensors

the headunit's sensor channel carries what the car knows: location, night
mode, driving status, speed and more. a sensor sends nothing until asked, so
the session asks for every one the headunit advertises that `SensorEvent`
can carry, eleven of aasdk's types. asking changes nothing on the car,
unlike audio focus, so this needs no flag.

`sensors.rs` turns readings into text lines, delivered like input lines.
values with a known scale come out in plain units (degrees, metres); the
rest as sent, because nothing seen so far gives their units. openauto sends
location speed in knots where google's field name suggests metres per
second: a quirk candidate (R9).

a headunit reports a state such as night mode once, when asked, which is
before it shows the phone and so before the video command runs. the server
keeps the latest line of each kind and writes them to a video command when
it attaches.

the sessions act on what they can. `lib.sh`'s `on_line` calls a function
with each line from stdin. phosh.sh sets the dark style preference for
night when `BEHEAD_COLOR_SCHEME=car` asks it to, and is dark throughout
otherwise, the product owner's choice for a car; waydroid.sh sets android's
night mode.

location takes a way of its own, since a location service is system wide
and outlives sessions. `--nmea-socket` has the server listen on a unix
socket and write each fix there as a GGA and an RMC sentence (`nmea.rs`),
which is how geoclue shares a gps receiver (its `nmea-socket` option, shipped
as `sessions/geoclue.conf`). geoclue connects while an application wants a
location and retries every five seconds, so the server keeps the latest fix
for a reader that connects after it. choices in the sentences, from reading
geoclue's parser:

- the time of day is the server's clock at arrival. geoclue combines it
  with its own date and drops a fix older than the one before, so the car's
  clock, which may differ, stays out of it.
- accuracy becomes horizontal dilution at five metres per unit, which
  geoclue maps back to metres in coarse steps.
- speed is taken as metres per second and written in knots, so openauto's
  knots come out wrong by that factor (the quirk above).
- the checksum is correct, though geoclue does not check it.

geoclue hands a location to an application once the user's agent agrees.
phosh is one, with its location setting on, which phosh.sh sets.

android has no gps in waydroid, so waydroid.sh adds a test provider named
gps and feeds it each `location` line with `cmd location`. android's
location service drops commands from root without a word, which is what
`waydroid shell` runs as, so the session runs them as android's shell user
(`waydroid shell --uid 2000`), after allowing that user mock locations. the
command takes a position and an accuracy; speed, bearing and altitude would
need an app that holds the mock location permission and builds the fix
itself. every fix costs a `waydroid shell`, fine at a car's one per second.

## demo program

`crates/demo` builds `behead-demo`, a video source whose only dependency is
`libc`. by default it renders raw rgb frames at the negotiated mode and rate
and reacts to the input lines on stdin. each frame is due one period after the
last; when it falls behind (the encoder starting up blocks its first writes) it
skips ahead rather than sending the frames it missed in a burst. ffmpeg encodes
its output. it is the default video command on the rpi image and in `make demo-vm`,
and the end-to-end tests use it to check the whole loop: a touch from the
headunit has to come back as a marker at the same place in the video.

with `--wayland` it is a fullscreen wayland client instead (`wayland.rs`),
taking its size and touch and key input from the compositor. it speaks the
wire protocol directly, covering wl_shm, xdg-shell, wl_touch and wl_keyboard,
because the alternatives are a large client library or a dependency in a
crate meant to stay small. `libc` is needed only to pass the shared memory
file descriptor (sendmsg with SCM_RIGHTS), which stable rust does not expose.
the uinput tests run it in the kiosk session, so the same marker check covers
uinput, libinput, the compositor and screen capture.

## launcher

`crates/launcher` is an application made for the car's screen and for the
smallest host, the esp32-p4: a home screen of tiles, a music player, a map,
and the demo as an input test. it is a library, which the firmware links, and
`behead-launcher`, a video source like `behead-demo` for linux, which is
what the end-to-end tests run. four parts:

- the map (`map.rs`), drawn from a file of the launcher's own kind and not
  from a web map's tiles: pictures of a city are large and one size, and
  vector tiles want a renderer many times the launcher. `tools/fetch-map.py`
  asks openstreetmap's overpass service for an area's roads and water and
  writes them as lines, cut into squares at three levels of detail, which
  the file lists by where each starts. a picture reads the squares it
  shows, of the level whose squares are at least 256 pixels on it, and
  draws their lines itself, so the same file serves any screen and the
  chip reads a few kilobytes a picture. places are whole numbers, 2^32
  around the world, and a view is a power of two of them to a pixel: no
  fractions, which the chip is slow at. the car's place comes as the
  server's `location` line, which the firmware now passes on too
  (`aap::sensors`, which the server had to itself)

- the screens (`lib.rs`). `App` takes the server's input lines and draws on
  a `Surface`. a screen's buttons are one list of areas with what each
  does, which both the drawing and the touches read, so a button is where
  it is drawn. sizes are in units of a 160th of the screen's height, which
  gives the same layout at 480 and at 720 lines. every screen works by
  touch and by a knob with a back button: a turn moves along the tiles or
  the list, a click chooses, and the car's media keys work the player from
  any screen.
- the library (`library.rs`). the card is read once, into a sorted list of
  paths, and the folders shown are read back out of the paths. no tags are
  read: a track is called what its file is. tracks play on in that order,
  from one folder into the next.
- the player (`player.rs`, `decode.rs`). `Player` is the controls: what
  plays, paused or not. the screen and the keys change it under a lock held
  for an instant. `Source` is where sound is pulled from, a packet at a
  time, by one thread, which is the one that opens files and decodes: a
  slow card delays neither a picture nor a button. wav is read by the
  crate, mp3 by `nanomp3-core`, flac by `claxon` and opus by `opuscule`
  (`opus.rs`, with the ogg pages opus files come in read by the crate), all
  plain rust with no dependencies of their own, which build for the chip
  and for linux alike. a source's sound is made the headunit's rate by
  drawing a line between samples, cheap enough for the chip.
- `App::shows` gives a number that changes when the picture would. the
  firmware draws a picture only then, and otherwise hands the encoder the
  one it has. on the esp32-p4 that is what lets opus play: a picture drawn
  goes through the cache the decoder's code and memory are behind, and
  with one drawn 30 times a second opus decoded at 0.8 times the speed it
  is heard at. with pictures drawn as they change it is 1.6 times, and
  with nothing else running 5.7 (mp3: 18.6).

on linux the picture goes to stdout and the sound to a named pipe, which
the server's `--audio-cmd` reads with `cat`. opening the pipe waits for a
reader, so the launcher sends sound exactly while a car wants it.
`sessions/launcher.sh` is both commands, since the server may start either
first and whichever it is has to make the pipe: with three numbers it runs
the launcher into ffmpeg, choosing the encoder as the recording sessions
do, and with `--audio` it reads the pipe, or refuses a format the launcher
does not play. that script is the pi image's `SESSION=launcher`. in the
firmware the same `Source` feeds the session's media audio, and the card is
a fat filesystem on the chip's sd host (`esp32/src/card.rs`), which rust's
`std::fs` reads like any other.

## transports

output is written by a thread of its own, fed from a queue. a usb gadget
write blocks until the host collects the data, so writing from the read loop
deadlocks against a headunit that is waiting for us to read.

- tcp (`--listen`): used by the test suite, and by headunit emulators that
  connect over the network.
- usb gadget (`--usb`): the headunit is the usb host, so the machine running
  this needs a usb device controller. rpi4 has one on its usb-c port.

### usb gadget lifecycle

`gadget.rs` builds one configfs gadget with one functionfs function: a vendor
interface with a bulk in and a bulk out endpoint, 64 byte packets at full
speed and 512 at high speed, as the android kernel's accessory driver does.

1. the gadget enumerates under an ordinary phone identity
2. the headunit sends the android open accessory requests: 51 (we answer
   protocol version 2), 52 (identification strings), 53 (start)
3. on 53 only, the gadget detaches and re-enumerates as 18d1:2d00
4. once the headunit configures the accessory, a session runs on the bulk
   endpoints
5. when the headunit goes away the gadget returns to step 1. a disable ends
   the session at once, but only counts as going away if the host does not
   enable the device again within two seconds: hosts reset, reconfigure and
   reauthorize devices they keep using (usbguard does it to every new
   device), and treating that as an unplug made the first test on a real
   rpi fail intermittently

with `--functionfs` a daemon managing the port, such as usb-signaller on a
Linux phone, owns the gadget and shares the controller with its other
functions. the server opens the endpoints in its functionfs mount and writes
the descriptors, and the owner binds the controller after that. steps 1 to 3
would mean re-enumerating a gadget that is not ours, so the owner shows
18d1:2d00 from the start, the way a phone already in accessory mode does,
and headunits take such a device as it is. the server still waits for the
headunit to configure the function before each session, and leaves the
gadget alone when it ends.

a write that fills its last usb packet exactly is followed by a zero length
packet, sized for the speed the link negotiated (64 bytes full speed, 512
high speed). without it a host reading into a larger buffer, as headunits
do, waits for the next write: the first run on a real rpi showed this as
one frame in a few hundred arriving a frame late.

teardown has one code path: `behead teardown`. on SIGINT or SIGTERM the
server execs itself with that command. the kernel refuses to remove a gadget
while endpoint files are open, and exec closes all of them at once. a server
that was killed outright leaves the gadget behind; the next start, or a
manual `behead teardown`, removes it.

## test tiers

0. `make test-e2e`: real binary over tcp against `tests/e2e/fakehu.py`, a
   scripted headunit written independently in python. no root.
1. `make test-vm`: the same session tests over usb inside an incus vm
   (`incant.yaml`). the kernel `dummy_hcd` controller loops the gadget back
   to a host port in the same vm, and the test plays the headunit through
   pyusb, including the accessory switch, unplug, teardown and crash recovery,
   and `--functionfs` in a gadget the test sets up as a daemon owning it would.
2. `make test-device`: the laptop plays the headunit, through the same scripted
   headunit and pyusb, against a flashed rpi4 on a usb cable. checks that
   video decodes and arrives at a steady 30 frames per second, at 480p and
   720p, and that a bus reset is survived, and measures touch to picture:
   33 ms on the pi, one frame, as in the vm. passes on an rpi4.
   `tests/vm/test_service.py` runs the same device tests inside the vm
   against the systemd unit from `rpi/overlay`, including the hand-over of
   the usb controller with `g_ether`. `DEVICE=esp32` runs them against
   an esp32-p4 (`tests/device/test_firmware.py`), opening the launcher's input
   test for the latency, and plays the card's first track if there is one.
3. `tests/vm/test_openauto.py` (part of `make test-vm`): openauto, an
   independent headunit implementation, runs in a container inside the vm
   on a virtual display and drives the server over the usb gadget. checks
   that it negotiates video, that the picture it draws is the moving test
   pattern, and that clicks and drags on its screen arrive as touch events
   at the right coordinates.
   `tests/vm/test_uinput.py` and `tests/vm/test_kodi.py` (also part of
   `make test-vm`) run desktop sessions: the scripted headunit over tcp,
   `--uinput`, and `sessions/kiosk.sh`. the kodi tests read kodi's open
   window over json-rpc, to check that a tap on the settings gear opens
   settings and the car's back button closes it. kodi ignores input during
   window animations and taps with no time between down and up, so the
   tests wait for animations to finish and hold each touch and button.
   `tests/vm/test_latency.py` measures touch to picture: from the scripted
   headunit sending a touch to it receiving the first picture with the
   demo's marker under the finger. in the vm at 800x480@30: the pipe demo
   (x264 through ffmpeg) takes 33 ms, one frame, over tcp and over the usb
   gadget alike; the wayland kiosk 100 to 166 ms, three to five frames,
   spent in the client waiting for sway's next frame, sway compositing on
   the one after, and wf-recorder's frame rate filter holding a frame. a
   real car adds its own decoding and display. the scripted headunit sets
   TCP_NODELAY: without it, its own acks held each touch back a frame. the
   rpi device tests measure the same on hardware.
4. `tests/dhu/test_dhu.py` (`make test-dhu`): Google's desktop headunit
   (DHU) from the Android SDK, a second independent implementation and the
   only one from Google, run headless on the host over TCP. its console
   stands in for a driver: taps, keycodes, the rotary controller, night,
   driving restrictions, speed and fuel, the car's own screen and back, and
   screenshots of the video it decoded. it checks the phone certificate as
   a strict car does, so it needs a Google signed pair, and the tests skip
   without one: the self-signed certificate is refused after the handshake,
   with status -3 in auth complete, as the Kia EV6 refused it. media audio
   is left out: headless, the DHU plays it on the host's speakers, or into
   a null device as fast as it can write.
5. the sprinter headunit.

openauto found one bug no scripted test could: it presents an x.509 v1
certificate, which webpki refuses to parse. the scripted headunit now uses
a v1 certificate too, and the server no longer parses the headunit's
certificate at all.

## rpi4 image

`rpi/` is a raspi-provision project: it holds only what differs from that
framework's base image. `make image-rpi` cross-compiles a static aarch64
binary (musl, built with clang and rust-lld, so no arm gcc toolchain and no
dependence on the image's glibc), installs it into `rpi/overlay`, and runs
`raspi-provision image` with a path of the session's own,
`rpi/images/<hostname>-<session>.img.gz`, so each session's image stays
until that session is built again. `make flash-rpi SESSION=` hands the same
path to `raspi-provision flash`, which decompresses it onto the card.

- `overlay/etc/systemd/system/behead.service` runs the server on boot
- `overlay/etc/behead/behead.env` holds the default video command, the demo
- `depends/behead` lists packages, which raspi-provision installs into the
  image in a one-off qemu boot
- `OVERLAY=tmpfs`: the root is read-only with a ram upper layer

`make sessions-rpi`, part of `make image-rpi`, generates the rest from
`SESSION` and `SESSIONS`, and removes what an earlier build chose:

- every session script goes to `/usr/local/lib/behead/sessions`. every
  session is run the same way, `NAME.sh {width} {height} {fps}`, which is
  why kodi and the wayland demo have scripts of their own that only call
  `kiosk.sh`. `make demo-vm SESSION=` relies on the same form
- `sessions/depends/NAME` becomes `depends/session-NAME` for each session
  chosen, plus the kiosk's list when one of them runs in the kiosk. the
  scripts are small enough to always ship; the packages are not
- `SESSION` becomes `VIDEO_CMD` in `overlay/etc/behead/session.env`. the
  unit reads it after `behead.env`, so the tracked default stays as it is
  and a build without `SESSION` shows the demo. `sessions/depends/NAME.env`
  follows it there for the session shown. waydroid's, kodi's and phosh's
  set `BEHEAD_RENDERER=gles2`; waydroid has been measured on the pi's gpu
  and phosh seen running on it, and the wayland demo stays on the cpu. kodi's and phosh's also name
  the audio command and its delay
- `sessions/depends/NAME.preferences` is an apt pin, installed in
  `/etc/apt/preferences.d`, which raspi-provision's bake resolves against.
  phosh has one: raspberry pi os ships a wlroots built by raspberry pi, apt
  prefers it as the newer version, and debian's phoc dies on it at startup
  with "stack smashing detected", whatever the renderer. the pin takes
  wlroots, and sway with it, from debian
- `sessions/depends/NAME.sources` is an apt source the packages need, and
  `NAME.cmdline` kernel parameters the session needs, collected in
  `rpi/session.cmdline` and handed to raspi-provision as `CMDLINE_EXTRA`.
  waydroid has both: its package is only in debian's backports, and
  android's low memory killer needs `psi=1` on the pi kernel, where android
  otherwise gives up some 19 seconds into its boot
- for waydroid, the android images go to `/usr/share/waydroid-extra/images`,
  the place `waydroid init` looks before it downloads any. the build's copy
  of the system image gets the f-droid and osmand~ apks from
  `tools/preinstall-apks.py`; the cached download stays as fetched
- a session may name flatpak applications in `sessions/depends/NAME.flatpak`,
  for what debian stable has too old: phosh names gnome maps, whose version
  51 is the first to keep parts of the map for later, where stable has 48
  and lacks the libraries 51 wants. moving the image to debian testing was
  weighed and left: raspberry pi os follows stable, and testing changes
  under a build. `tools/fetch-flatpak.sh` installs them for aarch64 into a
  cache on the build host, which flatpak does without running anything of
  theirs, and the whole installation goes into the image as
  `/usr/share/behead/flatpak`. the image is built with no network and a
  device has none for a gigabyte, so nothing is installed on the device:
  phosh.sh names the directory in `FLATPAK_USER_DIR` and adds its exports
  to `XDG_DATA_DIRS`, and the shell lists and starts what is in it
- the map's places, `MAP_AREAS`, are fetched on the build host by gnome
  maps' own downloader, run with no window inside its flatpak for the host
  (`tools/fetch-map-areas.js`, in javascript because it runs gnome maps'
  modules; `tools/fetch-maps.sh` around it). what it leaves is gnome maps'
  own list and store, so there is no format of ours to keep up with theirs.
  the two files go into the image as `/usr/share/behead/maps`, and phosh.sh
  copies them to where the flatpak keeps its data, in the session's home,
  once for each list an image comes with: a home on a kept persist
  partition would otherwise hide a newer image's. gnome maps asks the
  desktop portal before it uses the location, and shows no window until it
  is answered, so phosh.sh grants it beforehand in the portal's store
- gnome maps searches and routes through services on the network, at
  addresses of which one is written into it. comaps, a second flatpak in
  phosh's list, does both on the device, from regions of its own format.
  `tools/fetch-comaps.py` reads the list of regions out of the comaps the
  image carries, which names each with a size and a sha-1 and the version
  of the data, and downloads the ones in `COMAPS_REGIONS` against those.
  they go into the image as `/usr/share/behead/comaps/VERSION`, and phosh.sh
  copies them into comaps' data in the session's home: a sandbox sees none
  of the image's own directories, so a link would point nowhere, and comaps
  removes a region it cannot read. phosh.sh also writes the two settings
  that answer what comaps asks at a first start, and the name of its dark
  or light map style, which comaps reads when it starts and takes from
  nowhere else. what a finger needs of its buttons is a qt style sheet,
  which comaps has no setting for and its own argument parser drops, unless
  it comes after a `--`: so the session puts a launcher entry of its own
  in front of flatpak's, with that at the end of its command
- `sessions/geoclue.conf` goes to `/etc/geoclue/conf.d`, and the unit passes
  `--nmea-socket` with the path it names, under a `RuntimeDirectory`.
  geoclue itself comes with phosh's packages

the unit always passes `--uinput`, which the demo ignores and sessions
need. `sessions/home.sh`, which every session script reads, makes
`BEHEAD_HOME` the home of the applications, `~/.behead` by default. the
unit sets `BEHEAD_HOME=/var/lib/behead`, since root's own home is in the ram
layer. `overlay/etc/persist.d/behead` lists that directory, and
raspi-provision binds every directory listed there from the persist
partition, as it does `/home`. so what sessions write under their home
survives: kodi's library, and android's data, which waydroid keeps in
`~/.local/share/waydroid`. the unit starts after `overlay-firstboot`, which
makes the bind on the first boot.

the unit also sets `BEHEAD_MEDIA=/home/behead/media`, on the same partition.
`kodi.sh` creates `videos` and `music` under it and, where kodi has no
`sources.xml` yet, writes one naming the two. the path comes from the unit
and not the script, so off the pi nothing is created outside the session's
home.

kodi enables by itself only the add-ons in its own manifest. one from a
package of its own (debian's kodi recommends kodi-visualization-spectrum)
goes into kodi's add-on database switched off, and kodi asks about each at
its first start (`ConfigureAndEnableAddons` in kodi's Application.cpp).
kodi adds only the add-ons its database lacks and keeps the rows it finds,
and it decides before the screen is up, so nothing can answer in time from
outside. `sessions/kodi-addons.py`, run by `kodi.sh` before kodi, therefore
makes the database where there is none, with every packaged add-on on. it
carries the six tables of kodi 20 and 21's `Addons33.db`, which is the
fragile part: a kodi with a newer schema upgrades a database it finds, one
with an older schema would ignore this one and ask again.

a source is not yet the library. kodi lists a film only when its folder has
a content type and a scraper has described the file, both normally set on
screen, and its film scrapers need the internet. `sessions/kodi-library.py`,
started by `kodi.sh` beside kodi, does it without either:

- it writes a `.nfo` with the title and year from the file name beside every
  video that has none. `metadata.local`, the one scraper that works offline,
  reads those and skips a file without one
- once kodi has made its video database, it adds the row "set content"
  would, the videos folder as movies with that scraper. kodi has no json-rpc
  call for this, so the row goes in with sqlite
- it asks kodi over json-rpc, on the tcp port kodi offers to localhost by
  default, to scan the videos and the music folder. music needs no content
  type: kodi reads the files' tags

it stops with the session, which it knows by its parent process, and writes
to stderr, since stdout is the video.

the pi has one usb device controller, and the base image gives it to
`g_ether` for ssh over usb. the service unloads `g_ether` before starting and
loads it again after stopping, so the two uses take turns and raspi-provision
needs no change.

the laptop takes its turn over the cable itself, since that cable is often
the only way to a pi in its case. beside the accessory requests the gadget
answers one of behead's own (`RELEASE` in `aap::accessory`, vendor request
0xbe with a key as its value, so that a host trying requests at random does
not take the phone off the bus): it acknowledges, then sends itself the
signal a stop sends. that is the one path that removes the gadget, and it
ends the server cleanly, so the unit does not restart it and its
`ExecStopPost` loads `g_ether` as after any stop. `tools/release-usb.py`
sends the request, `make release-rpi` runs it, and `make ota-rpi` runs it
before `raspi-provision ota`, which waits for the pi to answer ssh. the
firmware on the esp32 refuses the request: its port has no other use.

## web interface

`--web ADDR` starts a built-in HTTP/1.1 server (`web.rs`, zero extra crate
dependencies) serving a single-page UI (`web.html`) styled to match
`behead-launcher`. it exposes live logs and phone certificate management
without requiring SSH or `journalctl`:

- **live logs (`log.rs`)**: operational logs go to stderr and to an in-memory
  ring buffer (1000 server entries), while input and sensor lines go to a
  separate ring buffer (1000 entries) so high-rate touch traffic never evicts
  TLS handshake or error lines. `GET /api/logs` returns the snapshot,
  `GET /api/logs/stream` pushes live entries over Server-Sent Events (SSE)
  with `?events=1` to include input/sensor lines, and `POST /api/logs/clear`
  empties the buffers.
- **certificate management (`tls.rs`)**: `Credentials` is shared behind a
  mutex and keeps its ordered list of CLI sources. the first `--cert-dir` is
  the writable directory for uploaded pairs (`POST /api/keys`), while later
  directories and `--cert`/`--key` pairs are shown read-only. uploads validate
  the filename, PEM parsing, and public/private key consistency via `rustls`
  in memory before writing `NAME.key` (`0600`) and `NAME.crt` (`0644`)
  atomically, reloading credentials, and selecting the new pair for the next
  headunit connection. `POST /api/keys/<index>/select` switches the active
  certificate immediately, and `DELETE /api/keys/<name>` removes a custom pair
  (refusing to delete the last remaining certificate).
- **RPi4 integration**: `behead.service` sets `Environment=WEB=0.0.0.0:80`
  (overridable via `WEB=` in `/etc/behead/behead.env`) and passes
  `--cert-dir /var/lib/behead/certs --cert-dir /etc/behead/certs`. because
  `/var/lib/behead` is persisted by `/etc/persist.d/behead`, keys installed
  over the Wi-Fi hotspot (`http://10.55.2.1/`) or Ethernet (`http://10.55.1.1/`)
  survive reboots and take priority over the image's baked-in certificates.

## arm64 debian package

`make deb-arm64` runs `tools/build-deb.sh` over the static
`aarch64-unknown-linux-musl` release binaries to build a rootless,
deterministic `target/behead_<version>_arm64.deb` (`dpkg-deb
--root-owner-group` with `SOURCE_DATE_EPOCH`). it installs the binaries under
`/usr/local/bin`, all session scripts under `/usr/local/lib/behead/sessions`,
default configuration under `/etc/behead/behead.env` and
`/etc/geoclue/conf.d/90-behead.conf`, a systemd unit at
`/lib/systemd/system/behead.service`, and helper scripts
`ensure-certs.sh` and `behead-functionfs.sh` for phones using a usb gadget
daemon. no private keys are packaged; `postinst` and the service create a
self-signed fallback in `/etc/behead/certs` only when the directory is empty.

## protocol sources and quirks

google publishes only the usb layer: android open accessory 1.0 and 2.0 on
source.android.com, and the accessory driver in the android kernel. the
projection protocol above it has no public specification.

for that layer the sources are, strongest first: protobuf definitions
extracted from google's desktop head unit binary (the "galdocs" dump),
aa-proxy-rs, aasdk, and AACS. where they disagree this implementation
follows the first, and the differences are candidates for R9 quirks:

- frame rate enum: google has 60 = 1 and 30 = 2. aasdk and AACS have them
  reversed, so openauto advertising "30" is read here as 60.
- video focus: the headunit stays on its native screen until the phone sends
  a video focus request. AACS never sends one. we send it after video setup
  and also accept an unsolicited grant.
- touch: actions 5 and 6 are a further finger going down or up. aasdk lacks
  them, and AACS lacks the action index needed to tell which finger moved.
- accessory switch: AACS leaves its loop on any zero length control request.
  we switch on request 53 only.
- initial usb identity: AACS also exposes a mass storage function before the
  switch. we do not. a headunit that ignores a vendor-only device would need
  it.
- protocol version: we answer 1.5 as AACS does. google's constants say 1.6.

none of these has been settled against a real headunit.

## known risks

- real headunit coverage is still small (2021 Mercedes Sprinter, Nissan Micra
  K14, and Kia EV6). OpenAuto does not verify the phone certificate at all
  (aasdk sets SSL_VERIFY_NONE in SSLWrapper.cpp:123); Google's DHU 2.0
  (`make test-dhu`) does verify it against Google's root.
- phone certificate: the 2021 sprinter headunit accepts a self-signed phone
  certificate, as openauto does. a headunit following google's guide checks
  it against one root, "Google Automotive Link" (C=US, ST=California,
  L=Mountain View, valid 2014 to 2044); every headunit and phone
  certificate seen in AACS and aasdk is issued by it, and nothing points to
  vendor specific roots. `../dexter`, with its config for the app
  (`configs/com.google.android.projection.gearhead.toml`), takes the root from the
  android auto app, which carries it to check headunits, and the app's own
  phone pair: the key is not stored in the clear there, but aes encrypted in
  the app's code and keyed by a stream the app mixes from the two certificates
  it carries, which the tool replays. the google signed phone certificate AACS
  publishes, with its key, chains to it but expired on 2026-02-18.
  the ordered certificate list exists for these headunits; see
  R8. `make image-rpi` puts the extracted pairs in the image ahead of the
  self-signed one. the RPi4 forgets the accepted certificate at every boot,
  which in a car is every start, so with the self-signed one first a strict
  headunit refused the first connection of every drive. a headunit that
  checks nothing, as the Sprinter's appears to, takes either; the Sprinter
  is untried with Google's. the scripted headunit can verify like them: the
  session tests check that an expired certificate is reported, and, given
  the root (BEHEAD_GOOGLE_CA) and a Google signed pair (BEHEAD_GOOGLE_CERT
  and BEHEAD_GOOGLE_KEY), that the self-signed one is refused, the Google
  signed one accepted, and the image's list accepted on its first try.
  without them those three skip.
- rustls offers only modern tls 1.2 suites (ecdhe with aes-gcm or chacha).
  an older headunit that needs cbc or dhe suites would require another
  backend behind the `Tls` trait.
- laptops rarely have a usb device controller, so a laptop can only reach a
  wired-only headunit through extra hardware.
