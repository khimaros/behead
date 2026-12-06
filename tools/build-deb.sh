#!/bin/sh
# build a deterministic, rootless .deb package for behead.
set -eu

REPO=$(cd "$(dirname "$0")/.." && pwd)
BINS="behead behead-demo behead-launcher"
ARCH=arm64
BIN_DIR=
OUT=
VERSION=

while [ $# -gt 0 ]; do
    case $1 in
        --bin-dir) BIN_DIR=$2; shift 2 ;;
        --out) OUT=$2; shift 2 ;;
        --version) VERSION=$2; shift 2 ;;
        --arch) ARCH=$2; shift 2 ;;
        *) echo "usage: $0 --bin-dir DIR --out FILE --version VER [--arch ARCH]" >&2; exit 2 ;;
    esac
done

[ -n "$BIN_DIR" ] && [ -n "$OUT" ] && [ -n "$VERSION" ] || {
    echo "usage: $0 --bin-dir DIR --out FILE --version VER [--arch ARCH]" >&2
    exit 2
}

if [ -z "${SOURCE_DATE_EPOCH:-}" ]; then
    SOURCE_DATE_EPOCH=$(git -C "$REPO" log -1 --format=%ct 2>/dev/null || echo 0)
fi
export SOURCE_DATE_EPOCH

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

install -d -m 755 \
    "$stage/DEBIAN" \
    "$stage/usr/local/bin" \
    "$stage/usr/local/lib/behead/sessions" \
    "$stage/etc/behead/certs" \
    "$stage/etc/geoclue/conf.d" \
    "$stage/lib/systemd/system"

for bin in $BINS; do
    [ -f "$BIN_DIR/$bin" ] || { echo "missing binary: $BIN_DIR/$bin" >&2; exit 1; }
    install -m 755 "$BIN_DIR/$bin" "$stage/usr/local/bin/$bin"
done

for script in "$REPO"/sessions/*.sh "$REPO"/sessions/*.py; do
    [ -f "$script" ] || continue
    install -m 755 "$script" "$stage/usr/local/lib/behead/sessions/$(basename "$script")"
done

install -m 755 "$REPO/packaging/deb/ensure-certs.sh" "$stage/usr/local/lib/behead/ensure-certs.sh"
install -m 755 "$REPO/packaging/deb/behead-functionfs.sh" "$stage/usr/local/lib/behead/behead-functionfs.sh"
install -m 644 "$REPO/rpi/overlay/etc/behead/behead.env" "$stage/etc/behead/behead.env"
install -m 644 "$REPO/sessions/geoclue.conf" "$stage/etc/geoclue/conf.d/90-behead.conf"
install -m 644 "$REPO/packaging/deb/behead.service" "$stage/lib/systemd/system/behead.service"

installed_size=$(du -sk --apparent-size "$stage/usr" "$stage/etc" "$stage/lib" | awk '{sum += $1} END {print sum}')

cat > "$stage/DEBIAN/control" <<EOF
Package: behead
Version: $VERSION
Section: misc
Priority: optional
Architecture: $ARCH
Maintainer: behead developers <behead@localhost>
Installed-Size: $installed_size
Depends: ffmpeg
Recommends: openssl
Description: android auto server for linux hosts
 presents a linux device to a car headunit as an android auto phone,
 streaming h.264 video and media audio and forwarding touch, button,
 rotary knob, microphone, and sensor events.
EOF

cat > "$stage/DEBIAN/conffiles" <<EOF
/etc/behead/behead.env
/etc/geoclue/conf.d/90-behead.conf
EOF

cat > "$stage/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -eu
if [ "${1:-}" = configure ]; then
    /usr/local/lib/behead/ensure-certs.sh /etc/behead/certs || true
    if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
        systemctl daemon-reload || true
    fi
fi
EOF

chmod 644 "$stage/DEBIAN/control" "$stage/DEBIAN/conffiles"
chmod 755 "$stage/DEBIAN/postinst"
find "$stage" -type d -exec chmod 755 {} +
find "$stage" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +

mkdir -p "$(dirname "$OUT")"
dpkg-deb --root-owner-group -Zxz --uniform-compression --build "$stage" "$OUT" >/dev/null
