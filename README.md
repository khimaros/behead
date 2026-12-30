# <img src="docs/media/icon.svg" alt="" width="40"> behead

an Android Auto server in Rust that lets a Raspberry Pi, ESP32-P4, Linux phone, or laptop project its own interface onto a car headunit over USB or TCP.

![behead OLED headunit projection](docs/media/hero.png)

most Android Auto setups tie your car screen to an Android phone running Google Play Services. `behead` implements the phone half of the Android Auto protocol directly in Rust, piping any H.264 video and PCM audio source to the headunit while forwarding touch, rotary knob, buttons, microphone, and GPS back.

## features

- **USB and TCP projection**: presents an Android Auto AOA/FunctionFS USB gadget (`--usb`, `--functionfs`) or TCP endpoint (`--listen`) with TLS 1.2 and automatic certificate fallback (`--cert-dir`).
- **built-in car launcher**: lightweight dark OLED interface (`behead-launcher`) with MP3/FLAC/Opus/WAV music playback, offline `.bmap` vector maps, and an input tester; runs on Linux, Raspberry Pi 4, and ESP32-P4.
- **desktop and mobile sessions**: launch headless Sway kiosks, Kodi, Phosh (with GNOME Maps, CoMaps, and Gapless), or Waydroid with `--uinput` touch/rotary controls and `geoclue` NMEA GPS forwarding.
- **built-in web UI**: optional HTTP dashboard (`--web`) for streaming live server/TLS logs and uploading or rotating phone certificates without reflashing.
- **appliances and firmware**: read-only overlay Raspberry Pi 4 images (`make image-rpi`, `make ota-rpi`) and standalone ESP32-P4 firmware (`esp32/`) with hardware H.264 encoding.

## quick start

install the prebuilt Linux binary with [reap](https://github.com/khimaros/reap) (or download the archive and `SHA256SUMS` from [GitHub Releases](https://github.com/khimaros/behead/releases)):

```sh
reap install github.com/khimaros/behead
behead --version
```

generate a development phone certificate and start a test stream over TCP (for OpenAuto or a local headunit):

```sh
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /O=behead-dev -keyout phone.key -out phone.crt
behead --cert phone.crt --key phone.key --listen 127.0.0.1:5277 \
  --video-cmd 'ffmpeg -f lavfi -i testsrc2=size={width}x{height}:rate={fps},realtime -pix_fmt yuv420p -c:v libx264 -preset ultrafast -tune zerolatency -profile:v baseline -g {fps} -f h264 -'
```

## usage

common ways to run `behead`:

```sh
# run the built-in music, map, and input launcher over TCP
behead --cert phone.crt --key phone.key \
  --video-cmd 'sessions/launcher.sh {width} {height} {fps}' \
  --audio-cmd 'sessions/launcher.sh --audio {rate} {channels}'

# expose a Linux USB gadget with kernel input devices and the web UI
sudo behead --usb auto --cert-dir /etc/behead/certs --uinput --web 0.0.0.0:8080 \
  --video-cmd 'sessions/phosh.sh {width} {height} {fps}' \
  --audio-cmd 'sessions/audio.sh {rate} {channels}'

# build and flash a Raspberry Pi 4 appliance image (launcher, kodi, phosh, waydroid)
make image-rpi SESSION=launcher && make flash-rpi SESSION=launcher

# flash standalone ESP32-P4 firmware
make build-esp32 && make flash-esp32
```

see [docs/usage.md](docs/usage.md) for the full CLI flag reference, desktop sessions, VM/DHU/browser demos, RPi4 OTA commands, and stdout/stdin event protocol; see [docs/certificates.md](docs/certificates.md) for Google-signed phone certificates and [esp32/README.md](esp32/README.md) for microcontroller wiring.

## architecture

```text
car headunit (USB / TCP, TLS 1.2)
  <-> behead (AAP framing, media channels, --uinput, --nmea-socket, --web)
  <-> video / audio source (behead-launcher, Sway, Kodi, Phosh, Waydroid)
```

| target / headunit | status | notes |
|---|---|---|
| OpenAuto, 2021 Mercedes Sprinter, Nissan Micra K14 | works | accepts self-signed phone certificates |
| Google DHU 2.0, Kia EV6 (1920x720@60) | works | requires a Google-signed phone certificate |
| Linux desktop / phone, Raspberry Pi 4 | works | static musl binaries, read-only RPi4 overlay image |
| ESP32-P4 (`esp32/`) | works | hardware H.264 up to 1280x720@30, FAT32 microSD |

caveats: strict headunits (such as Kia EV6 and Google DHU 2.0) close the connection after the TLS handshake unless presented with a Google-signed certificate ([docs/certificates.md](docs/certificates.md)); Waydroid sessions do not forward audio yet; some car USB ports brown out a Raspberry Pi 4 under load without GPIO power; built-in `.bmap` maps support display, pan, and zoom without routing.

## development

toolchains are pinned in [mise.toml](mise.toml):

```sh
mise install
make                      # build release binaries
make lint                 # rustfmt and clippy (-D warnings)
make test                 # rust unit tests
make test-e2e             # python TCP end-to-end tests
make precommit            # full pre-commit gate
make release              # local tarball and SHA256SUMS in dist/
make media                # regenerate docs/media/hero.png
make clean                # remove build and dist outputs
make clean-intermediates  # remove debug and intermediate build files
```

see [REQUIREMENTS.md](REQUIREMENTS.md), [DESIGN.md](DESIGN.md), [ROADMAP.md](ROADMAP.md), [CONTRIBUTING.md](CONTRIBUTING.md), [docs/usage.md](docs/usage.md), [docs/certificates.md](docs/certificates.md), and [docs/protocol-survey.md](docs/protocol-survey.md).
