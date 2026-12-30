//! host tcp simulator running the exact no_std flipper/core session, tls 1.2
//! server, retro h.264 splash streaming, and telemetry snapshotter for e2e tests.

use behead_flipper::crypto::{CryptoBackend, KeyKind};
use behead_flipper::telemetry::{FlipperSession, TelemetrySnapshot};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

struct OpenSslBackend {
    tmp: PathBuf,
    counter: u32,
}

impl OpenSslBackend {
    fn new() -> Self {
        let tmp = std::env::temp_dir().join(format!("behead-fz-sim-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp);
        Self { tmp, counter: 0 }
    }

    fn next_path(&mut self, suffix: &str) -> PathBuf {
        self.counter += 1;
        self.tmp.join(format!("{}-{suffix}", self.counter))
    }
}

impl Drop for OpenSslBackend {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.tmp);
    }
}

fn openssl_ok(args: &[&str]) -> Result<Vec<u8>, &'static str> {
    let out = Command::new("openssl").args(args).output().map_err(|_| "openssl spawn failed")?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err("openssl command failed")
    }
}

/// wrap a 32-byte raw p-256 private scalar in sec1 der for openssl
fn p256_sec1_der(scalar: &[u8; 32]) -> Vec<u8> {
    // SEQUENCE { INTEGER 1, OCTET STRING(32), [0] OID prime256v1 }
    let oid: &[u8] = &[0xa0, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    let mut body = Vec::new();
    body.extend_from_slice(&[0x02, 0x01, 0x01, 0x04, 0x20]);
    body.extend_from_slice(scalar);
    body.extend_from_slice(oid);
    let mut der = vec![0x30, body.len() as u8];
    der.extend_from_slice(&body);
    der
}

/// wrap a 65-byte uncompressed p-256 public key in spki der for openssl
fn p256_spki_der(pub65: &[u8; 65]) -> Vec<u8> {
    let prefix: &[u8] = &[
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
        0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    let mut der = Vec::with_capacity(prefix.len() + 65);
    der.extend_from_slice(prefix);
    der.extend_from_slice(pub65);
    der
}

impl CryptoBackend for OpenSslBackend {
    fn random(&mut self, out: &mut [u8]) -> Result<(), &'static str> {
        let mut f = fs::File::open("/dev/urandom").map_err(|_| "urandom open failed")?;
        f.read_exact(out).map_err(|_| "urandom read failed")
    }

    fn ecdhe_p256_gen(&mut self) -> Result<([u8; 32], [u8; 65]), &'static str> {
        let priv_path = self.next_path("eph.der");
        let priv_str = priv_path.to_string_lossy().into_owned();
        openssl_ok(&["ecparam", "-name", "prime256v1", "-genkey", "-noout", "-outform", "DER", "-out", &priv_str])?;
        let text = openssl_ok(&["ec", "-inform", "DER", "-in", &priv_str, "-text", "-noout"])?;
        let text = String::from_utf8_lossy(&text);
        let priv_bytes = parse_openssl_hex(&text, "priv:", "pub:")?;
        let pub_bytes = parse_openssl_hex(&text, "pub:", "ASN1 OID:")?;
        let mut priv32 = [0u8; 32];
        let trimmed = if priv_bytes.len() > 32 && priv_bytes[0] == 0 { &priv_bytes[1..] } else { &priv_bytes };
        priv32[32 - trimmed.len()..].copy_from_slice(trimmed);
        let pub65: [u8; 65] = pub_bytes.try_into().map_err(|_| "bad p256 pub len")?;
        Ok((priv32, pub65))
    }

    fn ecdhe_p256_shared(&mut self, priv_key: &[u8; 32], peer_pub: &[u8; 65]) -> Result<[u8; 32], &'static str> {
        let priv_path = self.next_path("priv.der");
        let peer_path = self.next_path("peer.der");
        fs::write(&priv_path, p256_sec1_der(priv_key)).map_err(|_| "write priv failed")?;
        fs::write(&peer_path, p256_spki_der(peer_pub)).map_err(|_| "write peer failed")?;
        let secret = openssl_ok(&[
            "pkeyutl",
            "-derive",
            "-keyform",
            "DER",
            "-inkey",
            &priv_path.to_string_lossy(),
            "-peerform",
            "DER",
            "-peerkey",
            &peer_path.to_string_lossy(),
        ])?;
        secret.try_into().map_err(|_| "bad ecdhe secret length")
    }

    fn sign_sha256(&mut self, kind: KeyKind, key_der: &[u8], hash: &[u8; 32]) -> Result<Vec<u8>, &'static str> {
        let key_path = self.next_path("sign.der");
        let hash_path = self.next_path("hash.bin");
        let der = match kind {
            KeyKind::EcdsaP256 => {
                let scalar: [u8; 32] = key_der.try_into().map_err(|_| "bad ec scalar")?;
                p256_sec1_der(&scalar)
            }
            KeyKind::Rsa => key_der.to_vec(),
        };
        fs::write(&key_path, der).map_err(|_| "write key failed")?;
        fs::write(&hash_path, hash).map_err(|_| "write hash failed")?;
        let key_s = key_path.to_string_lossy().into_owned();
        let hash_s = hash_path.to_string_lossy().into_owned();
        match kind {
            KeyKind::EcdsaP256 => {
                openssl_ok(&["pkeyutl", "-sign", "-keyform", "DER", "-inkey", &key_s, "-in", &hash_s])
            }
            KeyKind::Rsa => openssl_ok(&[
                "pkeyutl",
                "-sign",
                "-keyform",
                "DER",
                "-inkey",
                &key_s,
                "-in",
                &hash_s,
                "-pkeyopt",
                "digest:sha256",
                "-pkeyopt",
                "rsa_padding_mode:pkcs1",
            ]),
        }
    }
}

fn parse_openssl_hex(text: &str, start_marker: &str, end_marker: &str) -> Result<Vec<u8>, &'static str> {
    let start = text.find(start_marker).ok_or("missing hex start")? + start_marker.len();
    let rest = &text[start..];
    let end = rest.find(end_marker).unwrap_or(rest.len());
    let mut bytes = Vec::new();
    for tok in rest[..end].split(|c: char| c == ':' || c.is_whitespace()) {
        if tok.len() == 2 {
            bytes.push(u8::from_str_radix(tok, 16).map_err(|_| "bad hex byte")?);
        }
    }
    Ok(bytes)
}

fn snapshot_json(s: &TelemetrySnapshot) -> String {
    format!(
        "{{\"authenticated\":{},\"rejected\":{},\"video_started\":{},\"video_width\":{},\"video_height\":{},\"video_fps\":{},\"frames_sent\":{},\"has_location\":{},\"lat_e7\":{},\"lon_e7\":{},\"speed_m_s_e3\":{},\"gear\":{},\"night_mode\":{},\"parking_brake\":{},\"touches\":{},\"last_touch_x\":{},\"last_touch_y\":{},\"last_button\":{},\"rotary_delta\":{}}}\n",
        s.authenticated,
        s.rejected,
        s.video_started,
        s.video_width,
        s.video_height,
        s.video_fps,
        s.frames_sent,
        s.has_location,
        s.lat_e7,
        s.lon_e7,
        s.speed_m_s_e3,
        s.gear,
        s.night_mode,
        s.parking_brake,
        s.touches,
        s.last_touch_x,
        s.last_touch_y,
        s.last_button,
        s.rotary_delta,
    )
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut listen, mut cert, mut key, mut splash, mut state_out) = (None, None, None, None, None);
    while let Some(flag) = args.next() {
        let val = args.next().expect("missing flag value");
        match flag.as_str() {
            "--listen" => listen = Some(val),
            "--cert" => cert = Some(PathBuf::from(val)),
            "--key" => key = Some(PathBuf::from(val)),
            "--splash" => splash = Some(PathBuf::from(val)),
            "--state-out" => state_out = Some(PathBuf::from(val)),
            _ => panic!("unknown flag {flag}"),
        }
    }
    let cert_pem = fs::read(cert.expect("--cert required")).expect("read cert");
    let key_pem = fs::read(key.expect("--key required")).expect("read key");
    let splash_bytes = fs::read(splash.expect("--splash required")).expect("read splash");
    let listener = TcpListener::bind(listen.expect("--listen required")).expect("bind");
    eprintln!("listening on {}", listener.local_addr().expect("local_addr"));
    let (mut stream, _) = listener.accept().expect("accept");
    stream.set_read_timeout(Some(Duration::from_millis(50))).expect("timeout");

    let mut session = FlipperSession::new(OpenSslBackend::new(), &cert_pem, &key_pem).expect("session init");
    let start = Instant::now();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let now_us = start.elapsed().as_micros() as u64;
                if let Err(err) = session.receive(&buf[..n], &splash_bytes, now_us) {
                    eprintln!("flipper-sim error: {err}");
                    break;
                }
                let out = session.take_output();
                if !out.is_empty() && stream.write_all(&out).is_err() {
                    break;
                }
                if let Some(ref path) = state_out {
                    let _ = fs::write(path, snapshot_json(&session.snapshot()));
                }
                if session.is_shutdown() {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => break,
        }
    }
}
