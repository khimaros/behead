# behead on Flipper Zero

minimal Android Auto `.fap` for the Flipper Zero: negotiates USB Android Open
Accessory (`18d1:2d00`), completes a TLS 1.2 handshake using a zero-dependency
`#![no_std]` AAP core and Flipper's `mbedtls`, streams a retro 800x480 H.264
Baseline splash directly from storage in small chunks (zero full-file heap
buffer), and displays live car telemetry and settings through native Flipper
Zero menus.

## building and deploying

```sh
make build-flipper                     # builds flipper/dist/behead.fap for Unleashed (release)
make build-flipper FLIPPER_FW=momentum # or target Momentum firmware
make build-flipper FLIPPER_FW=official # or target Official firmware
make flash-flipper                     # releases active USB AOA if needed, deploys, and launches
make push-certs-flipper                # pushes cached ~/.cache/behead/certs pairs to Flipper SD
make reboot-flipper                    # hands-free reboot via USB-ISR (AOA) or serial (CDC)
```

`make build-flipper` requires `rustup target add thumbv7em-none-eabihf`, `uv`
(used to run `ufbt`), `openssl`, and `ffmpeg`. pass `FLIPPER_CHANNEL=development`
if your Flipper runs a dev firmware build.

## Flipper Zero menus

- **Live Monitor**: 3-page 128x64 dashboard (`STATUS`, `CAR`, `GPS`) with
  `Prev` / `Sync` / `Next` button pills (`Left` / `OK` / `Right`)
- **Certificates**: `Submenu` listing discovered SD pairs and the built-in
  cert, plus `Browse SD (.crt)...` via Flipper's native file browser (the last
  selected or browsed path is remembered in `/ext/apps_data/behead/cert.cfg`)
- **About**: scrollable `Widget` showing cert source, free heap, and SD cert
  directory

press **Back** from the main menu (or run `python3 tools/release-usb.py` from a
connected host) to stop USB AOA, restore normal USB CDC, and exit cleanly. if
app threads stall, `tools/release-usb.py` automatically falls back to a USB EP0
ISR hardware reset (or pass `--reboot` directly).

## certificates and custom splash

by default, `make build-flipper` bundles a self-signed ECDSA P-256 certificate
(`phone.crt` / `phone.key`, accepted by OpenAuto, Sprinter, Micra, and
`make headunit`) plus the generated retro 800x480 `splash.h264` inside the
`.fap` assets.

for strict headunits (such as Kia EV6 or Google DHU 2.0) that require a
Google-signed RSA-2048 phone certificate, or to show a custom H.264 keyframe,
copy `.crt` + `.key` pairs onto the Flipper's microSD card under:

```text
/ext/apps_data/behead/certs/<name>.crt
/ext/apps_data/behead/certs/<name>.key
/ext/apps_data/behead/splash.h264
```

pairs in `/ext/apps_data/behead/certs/` are loaded in alphabetical order ahead
of the bundled fallback and auto-advance if a headunit rejects a certificate.
