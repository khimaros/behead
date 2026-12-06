#!/bin/sh
# helper for a usb gadget daemon (such as usb-signaller or usb-moded):
# start behead attached to an existing functionfs mount using the system config.
set -eu

FFS_DIR=${1:?usage: behead-functionfs.sh FUNCTIONFS_DIR [EXTRA_ARGS...]}
shift

BEHEAD_BIN=${BEHEAD_BIN:-/usr/local/bin/behead}
CERT_DIR=${BEHEAD_CERT_DIR:-/etc/behead/certs}
ENSURE_CERTS=${BEHEAD_ENSURE_CERTS:-/usr/local/lib/behead/ensure-certs.sh}
NMEA_SOCKET=${BEHEAD_NMEA_SOCKET:-/run/behead/nmea.sock}
export BEHEAD_HOME="${BEHEAD_HOME:-/var/lib/behead}"
CUSTOM_CERT_DIR="$BEHEAD_HOME/certs"

WEB=
AUDIO_CMD=
AUDIO_DELAY=
KNOB=
BACK=
VIDEO_CMD=

# shellcheck source=/dev/null
[ -f /etc/behead/behead.env ] && . /etc/behead/behead.env
# shellcheck source=/dev/null
[ -f /etc/behead/session.env ] && . /etc/behead/session.env

mkdir -p "$CUSTOM_CERT_DIR"
"$ENSURE_CERTS" "$CERT_DIR"

exec "$BEHEAD_BIN" \
    --functionfs "$FFS_DIR" \
    --cert-dir "$CUSTOM_CERT_DIR" \
    --cert-dir "$CERT_DIR" \
    --web "$WEB" \
    --uinput \
    --knob "$KNOB" \
    --back "$BACK" \
    --nmea-socket "$NMEA_SOCKET" \
    --audio-cmd "$AUDIO_CMD" \
    --audio-delay "$AUDIO_DELAY" \
    --video-cmd "$VIDEO_CMD" \
    "$@"
