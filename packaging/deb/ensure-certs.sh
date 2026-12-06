#!/bin/sh
# ensure a certificate directory holds at least one cert/key pair, creating a
# self-signed fallback if empty. non-fatal if openssl is unavailable.
set -eu

CERT_DIR=${1:-/etc/behead/certs}
SELF_SIGNED="$CERT_DIR/90-self-signed"
CERT_DAYS=3650

mkdir -p "$CERT_DIR"
for existing in "$CERT_DIR"/*.crt; do
    [ -f "$existing" ] && exit 0
done
command -v openssl >/dev/null 2>&1 || exit 0
umask 077
openssl req -x509 -newkey rsa:2048 -nodes -days "$CERT_DAYS" \
    -subj /O=behead-dev -keyout "$SELF_SIGNED.key" -out "$SELF_SIGNED.crt" >/dev/null 2>&1
chmod 644 "$SELF_SIGNED.crt"
chmod 600 "$SELF_SIGNED.key"
