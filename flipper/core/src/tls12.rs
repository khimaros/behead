//! minimal no_std tls 1.2 server.
//! supports TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 (0xc02b) and
//! TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 (0xc02f), requests a client
//! certificate and accepts any headunit certificate (like AnyHeadunit).

use crate::crypto::{
    aes128_gcm_decrypt, aes128_gcm_encrypt_in_place, sha256, tls12_prf, CryptoBackend, KeyKind, Sha256, AES128_KEY_LEN,
};
use crate::pem::ParsedKey;
use alloc::vec::Vec;

const RECORD_CHANGE_CIPHER_SPEC: u8 = 20;
const RECORD_ALERT: u8 = 21;
const RECORD_HANDSHAKE: u8 = 22;
const RECORD_APPLICATION_DATA: u8 = 23;

const HS_CLIENT_HELLO: u8 = 1;
const HS_SERVER_HELLO: u8 = 2;
const HS_CERTIFICATE: u8 = 11;
const HS_SERVER_KEY_EXCHANGE: u8 = 12;
const HS_CERTIFICATE_REQUEST: u8 = 13;
const HS_SERVER_HELLO_DONE: u8 = 14;
const HS_CERTIFICATE_VERIFY: u8 = 15;
const HS_CLIENT_KEY_EXCHANGE: u8 = 16;
const HS_FINISHED: u8 = 20;

const SUITE_ECDHE_ECDSA_AES128_GCM_SHA256: u16 = 0xc02b;
const SUITE_ECDHE_RSA_AES128_GCM_SHA256: u16 = 0xc02f;
const SCSV_EMPTY_RENEGOTIATION_INFO: u16 = 0x00ff;
const EXT_EXTENDED_MASTER_SECRET: u16 = 0x0017;
const EXT_RENEGOTIATION_INFO: u16 = 0xff01;
const CURVE_SECP256R1: u16 = 0x0017;
const SIG_SHA256_RSA: [u8; 2] = [0x04, 0x01];
const SIG_SHA256_ECDSA: [u8; 2] = [0x04, 0x03];
const MAX_RECORD_PLAIN: usize = 2048;
/// RFC 5246 certificate rejection alerts: bad/unsupported/revoked/expired/unknown cert, unknown_ca
const ALERT_CERT_REJECTIONS: [u8; 6] = [42, 43, 44, 45, 46, 48];
pub const ERR_TLS_CERT_ALERT: &str = "tls cert alert";

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    ExpectClientHello,
    ExpectClientFlight,
    ExpectClientFinished,
    Ready,
}

struct TrafficKeys {
    client_key: [u8; AES128_KEY_LEN],
    server_key: [u8; AES128_KEY_LEN],
    client_iv: [u8; 4],
    server_iv: [u8; 4],
    client_seq: u64,
    server_seq: u64,
}

pub struct MiniTls<B: CryptoBackend> {
    backend: B,
    certs: Vec<Vec<u8>>,
    key: ParsedKey,
    state: State,
    record_buf: Vec<u8>,
    hs_buf: Vec<u8>,
    transcript: Sha256,
    client_random: [u8; 32],
    server_random: [u8; 32],
    eph_priv: [u8; 32],
    use_ems: bool,
    use_reneg: bool,
    master_secret: [u8; 48],
    keys: Option<TrafficKeys>,
}

impl<B: CryptoBackend> MiniTls<B> {
    pub fn new(backend: B, certs: Vec<Vec<u8>>, key: ParsedKey) -> Self {
        Self {
            backend,
            certs,
            key,
            state: State::ExpectClientHello,
            record_buf: Vec::new(),
            hs_buf: Vec::new(),
            transcript: Sha256::new(),
            client_random: [0; 32],
            server_random: [0; 32],
            eph_priv: [0; 32],
            use_ems: false,
            use_reneg: false,
            master_secret: [0; 48],
            keys: None,
        }
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn reset(&mut self) {
        self.state = State::ExpectClientHello;
        self.record_buf.clear();
        self.hs_buf.clear();
        self.transcript = Sha256::new();
        self.use_ems = false;
        self.use_reneg = false;
        self.keys = None;
    }

    fn cipher_suite(&self) -> u16 {
        match self.key.kind {
            KeyKind::EcdsaP256 => SUITE_ECDHE_ECDSA_AES128_GCM_SHA256,
            KeyKind::Rsa => SUITE_ECDHE_RSA_AES128_GCM_SHA256,
        }
    }

    fn next_record(&mut self) -> Result<Option<(u8, Vec<u8>)>, &'static str> {
        if self.record_buf.len() < 5 {
            return Ok(None);
        }
        let content_type = self.record_buf[0];
        let major = self.record_buf[1];
        let len = u16::from_be_bytes([self.record_buf[3], self.record_buf[4]]) as usize;
        if major != 3 || len > 18432 {
            return Err("bad tls record");
        }
        if self.record_buf.len() < 5 + len {
            return Ok(None);
        }
        let payload = self.record_buf[5..5 + len].to_vec();
        self.record_buf.drain(..5 + len);
        if self.record_buf.is_empty() && self.record_buf.capacity() > 256 {
            self.record_buf = Vec::new();
        }
        Ok(Some((content_type, payload)))
    }

    fn next_handshake(&mut self) -> Result<Option<(u8, Vec<u8>)>, &'static str> {
        if self.hs_buf.len() < 4 {
            return Ok(None);
        }
        let hs_type = self.hs_buf[0];
        let len = ((self.hs_buf[1] as usize) << 16) | ((self.hs_buf[2] as usize) << 8) | self.hs_buf[3] as usize;
        if self.hs_buf.len() < 4 + len {
            return Ok(None);
        }
        let raw = self.hs_buf[..4 + len].to_vec();
        self.hs_buf.drain(..4 + len);
        if self.hs_buf.is_empty() && self.hs_buf.capacity() > 256 {
            self.hs_buf = Vec::new();
        }
        Ok(Some((hs_type, raw)))
    }

    fn decrypt_record(&mut self, content_type: u8, payload: &[u8]) -> Result<Vec<u8>, &'static str> {
        let keys = self.keys.as_mut().ok_or("no traffic keys")?;
        if payload.len() < 8 + 16 {
            return Err("short tls record");
        }
        let (explicit_nonce, ct_and_tag) = payload.split_at(8);
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&keys.client_iv);
        nonce[4..].copy_from_slice(explicit_nonce);
        let plain_len = ct_and_tag.len() - 16;
        let aad = build_aad(keys.client_seq, content_type, plain_len);
        let plain = aes128_gcm_decrypt(&keys.client_key, &nonce, &aad, ct_and_tag).ok_or("gcm auth failed")?;
        keys.client_seq += 1;
        Ok(plain)
    }

    fn encrypt_record_into(&mut self, content_type: u8, plain: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
        let keys = self.keys.as_mut().ok_or("no traffic keys")?;
        let explicit = keys.server_seq.to_be_bytes();
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&keys.server_iv);
        nonce[4..].copy_from_slice(&explicit);
        let aad = build_aad(keys.server_seq, content_type, plain.len());
        keys.server_seq += 1;
        let total = 8 + plain.len() + 16;
        out.extend_from_slice(&[content_type, 3, 3]);
        out.extend_from_slice(&(total as u16).to_be_bytes());
        out.extend_from_slice(&explicit);
        let body_start = out.len();
        out.extend_from_slice(plain);
        let tag = aes128_gcm_encrypt_in_place(&keys.server_key, &nonce, &aad, &mut out[body_start..]);
        out.extend_from_slice(&tag);
        Ok(())
    }

    fn encrypt_record(&mut self, content_type: u8, plain: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut rec = Vec::with_capacity(5 + 8 + plain.len() + 16);
        self.encrypt_record_into(content_type, plain, &mut rec)?;
        Ok(rec)
    }

    fn handle_client_hello(&mut self, raw: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
        self.transcript.update(raw);
        let body = &raw[4..];
        if body.len() < 38 {
            return Err("short client hello");
        }
        self.client_random.copy_from_slice(&body[2..34]);
        let sid_len = body[34] as usize;
        let suites_at = 35 + sid_len;
        if body.len() < suites_at + 2 {
            return Err("short suites");
        }
        let suites_len = u16::from_be_bytes([body[suites_at], body[suites_at + 1]]) as usize;
        let suites_end = suites_at + 2 + suites_len;
        if body.len() < suites_end + 1 {
            return Err("short suites");
        }
        let wanted = self.cipher_suite();
        let suite_pairs = body[suites_at + 2..suites_end].as_chunks::<2>().0;
        let offered = suite_pairs.iter().any(|&pair| u16::from_be_bytes(pair) == wanted);
        if !offered {
            return Err("no common suite");
        }
        let has_reneg_scsv = suite_pairs.iter().any(|&pair| u16::from_be_bytes(pair) == SCSV_EMPTY_RENEGOTIATION_INFO);
        let comp_len = body[suites_end] as usize;
        let ext_at = suites_end + 1 + comp_len;
        let ext_bytes = body.get(ext_at..).unwrap_or(&[]);
        self.use_ems = has_extension(ext_bytes, EXT_EXTENDED_MASTER_SECRET);
        self.use_reneg = has_reneg_scsv || has_extension(ext_bytes, EXT_RENEGOTIATION_INFO);

        self.backend.random(&mut self.server_random)?;
        let (eph_priv, eph_pub) = self.backend.ecdhe_p256_gen()?;
        self.eph_priv = eph_priv;

        let mut flight = Vec::new();
        self.push_hs(&mut flight, HS_SERVER_HELLO, &self.build_server_hello());
        self.push_hs(&mut flight, HS_CERTIFICATE, &self.build_certificate());
        let ske = self.build_server_key_exchange(&eph_pub)?;
        self.push_hs(&mut flight, HS_SERVER_KEY_EXCHANGE, &ske);
        self.push_hs(&mut flight, HS_CERTIFICATE_REQUEST, &build_cert_request());
        self.push_hs(&mut flight, HS_SERVER_HELLO_DONE, &[]);

        for chunk in flight.chunks(MAX_RECORD_PLAIN) {
            out.extend_from_slice(&plain_record(RECORD_HANDSHAKE, chunk));
        }
        // release cert chain and private key once our server flight is signed
        self.certs = Vec::new();
        self.key.key_bytes = Vec::new();
        self.state = State::ExpectClientFlight;
        Ok(())
    }

    fn handle_client_key_exchange(&mut self, raw: &[u8]) -> Result<(), &'static str> {
        self.transcript.update(raw);
        let body = &raw[4..];
        if body.len() < 66 || body[0] != 65 {
            return Err("bad ecdhe key");
        }
        let mut peer_pub = [0u8; 65];
        peer_pub.copy_from_slice(&body[1..66]);
        let premaster = self.backend.ecdhe_p256_shared(&self.eph_priv, &peer_pub)?;
        let master = if self.use_ems {
            let hash = self.transcript.clone_finalize();
            tls12_prf(&premaster, b"extended master secret", &hash, 48)
        } else {
            let mut seed = [0u8; 64];
            seed[..32].copy_from_slice(&self.client_random);
            seed[32..].copy_from_slice(&self.server_random);
            tls12_prf(&premaster, b"master secret", &seed, 48)
        };
        self.master_secret.copy_from_slice(&master);

        let mut kb_seed = [0u8; 64];
        kb_seed[..32].copy_from_slice(&self.server_random);
        kb_seed[32..].copy_from_slice(&self.client_random);
        let kb = tls12_prf(&self.master_secret, b"key expansion", &kb_seed, 40);
        let mut keys = TrafficKeys {
            client_key: [0; 16],
            server_key: [0; 16],
            client_iv: [0; 4],
            server_iv: [0; 4],
            client_seq: 0,
            server_seq: 0,
        };
        keys.client_key.copy_from_slice(&kb[0..16]);
        keys.server_key.copy_from_slice(&kb[16..32]);
        keys.client_iv.copy_from_slice(&kb[32..36]);
        keys.server_iv.copy_from_slice(&kb[36..40]);
        self.keys = Some(keys);
        Ok(())
    }

    fn handle_client_finished(&mut self, plain: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
        if plain.len() != 16 || plain[0] != HS_FINISHED || plain[1..4] != [0, 0, 12] {
            return Err("bad finished");
        }
        let expected = tls12_prf(&self.master_secret, b"client finished", &self.transcript.clone_finalize(), 12);
        if plain[4..16] != expected[..] {
            return Err("finished mismatch");
        }
        self.transcript.update(plain);

        out.extend_from_slice(&plain_record(RECORD_CHANGE_CIPHER_SPEC, &[1]));
        let verify = tls12_prf(&self.master_secret, b"server finished", &self.transcript.clone_finalize(), 12);
        let mut fin = Vec::with_capacity(16);
        fin.extend_from_slice(&[HS_FINISHED, 0, 0, 12]);
        fin.extend_from_slice(&verify);
        out.extend_from_slice(&self.encrypt_record(RECORD_HANDSHAKE, &fin)?);
        self.hs_buf = Vec::new();
        self.state = State::Ready;
        Ok(())
    }

    fn push_hs(&mut self, out: &mut Vec<u8>, hs_type: u8, body: &[u8]) {
        let start = out.len();
        out.push(hs_type);
        push_u24(out, body.len());
        out.extend_from_slice(body);
        self.transcript.update(&out[start..]);
    }

    fn build_server_hello(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(64);
        body.extend_from_slice(&[3, 3]);
        body.extend_from_slice(&self.server_random);
        body.push(0); // empty session id
        body.extend_from_slice(&self.cipher_suite().to_be_bytes());
        body.push(0); // null compression
        let mut exts = Vec::new();
        if self.use_reneg {
            exts.extend_from_slice(&EXT_RENEGOTIATION_INFO.to_be_bytes());
            exts.extend_from_slice(&1u16.to_be_bytes());
            exts.push(0);
        }
        if self.use_ems {
            exts.extend_from_slice(&EXT_EXTENDED_MASTER_SECRET.to_be_bytes());
            exts.extend_from_slice(&0u16.to_be_bytes());
        }
        if !exts.is_empty() {
            body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
            body.extend_from_slice(&exts);
        }
        body
    }

    fn build_certificate(&self) -> Vec<u8> {
        let total: usize = self.certs.iter().map(|c| 3 + c.len()).sum();
        let mut body = Vec::with_capacity(3 + total);
        push_u24(&mut body, total);
        for cert in &self.certs {
            push_u24(&mut body, cert.len());
            body.extend_from_slice(cert);
        }
        body
    }

    fn build_server_key_exchange(&mut self, eph_pub: &[u8; 65]) -> Result<Vec<u8>, &'static str> {
        let mut params = Vec::with_capacity(4 + 65);
        params.push(3); // named_curve
        params.extend_from_slice(&CURVE_SECP256R1.to_be_bytes());
        params.push(65);
        params.extend_from_slice(eph_pub);

        let mut signed = Vec::with_capacity(64 + params.len());
        signed.extend_from_slice(&self.client_random);
        signed.extend_from_slice(&self.server_random);
        signed.extend_from_slice(&params);
        let digest = sha256(&signed);

        let sig = self.backend.sign_sha256(self.key.kind, &self.key.key_bytes, &digest)?;
        let alg = match self.key.kind {
            KeyKind::EcdsaP256 => SIG_SHA256_ECDSA,
            KeyKind::Rsa => SIG_SHA256_RSA,
        };
        let mut body = Vec::with_capacity(params.len() + 4 + sig.len());
        body.extend_from_slice(&params);
        body.extend_from_slice(&alg);
        body.extend_from_slice(&(sig.len() as u16).to_be_bytes());
        body.extend_from_slice(&sig);
        Ok(body)
    }

    pub fn handshake(&mut self, input: &[u8]) -> Result<Vec<u8>, &'static str> {
        self.record_buf.extend_from_slice(input);
        let mut out = Vec::new();
        while let Some((ctype, payload)) = self.next_record()? {
            match (self.state, ctype) {
                (State::ExpectClientHello | State::ExpectClientFlight, RECORD_HANDSHAKE) => {
                    self.hs_buf.extend_from_slice(&payload);
                    while let Some((hs_type, raw)) = self.next_handshake()? {
                        match (self.state, hs_type) {
                            (State::ExpectClientHello, HS_CLIENT_HELLO) => self.handle_client_hello(&raw, &mut out)?,
                            (State::ExpectClientFlight, HS_CERTIFICATE | HS_CERTIFICATE_VERIFY) => {
                                self.transcript.update(&raw);
                            }
                            (State::ExpectClientFlight, HS_CLIENT_KEY_EXCHANGE) => {
                                self.handle_client_key_exchange(&raw)?;
                            }
                            _ => return Err("bad handshake msg"),
                        }
                    }
                }
                (State::ExpectClientFlight, RECORD_CHANGE_CIPHER_SPEC) => {
                    if self.keys.is_none() || payload != [1] {
                        return Err("bad ccs");
                    }
                    self.state = State::ExpectClientFinished;
                }
                (State::ExpectClientFinished, RECORD_HANDSHAKE) => {
                    let plain = self.decrypt_record(RECORD_HANDSHAKE, &payload)?;
                    self.handle_client_finished(&plain, &mut out)?;
                }
                (_, RECORD_ALERT) => {
                    if payload.len() >= 2 && ALERT_CERT_REJECTIONS.contains(&payload[1]) {
                        return Err(ERR_TLS_CERT_ALERT);
                    }
                    return Err("tls alert");
                }
                _ => return Err("bad tls record"),
            }
        }
        Ok(out)
    }

    /// encrypt application data directly into `out` without temporary allocations
    pub fn encrypt_into(&mut self, plain: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
        if self.state != State::Ready {
            return Err("tls not ready");
        }
        for chunk in plain.chunks(MAX_RECORD_PLAIN) {
            self.encrypt_record_into(RECORD_APPLICATION_DATA, chunk, out)?;
        }
        Ok(())
    }

    pub fn decrypt(&mut self, cipher: &[u8]) -> Result<Vec<u8>, &'static str> {
        if self.state != State::Ready {
            return Err("tls not ready");
        }
        self.record_buf.extend_from_slice(cipher);
        let mut plain = Vec::new();
        while let Some((ctype, payload)) = self.next_record()? {
            match ctype {
                RECORD_APPLICATION_DATA => {
                    plain.extend_from_slice(&self.decrypt_record(RECORD_APPLICATION_DATA, &payload)?);
                }
                RECORD_ALERT => {
                    let _ = self.decrypt_record(RECORD_ALERT, &payload);
                }
                _ => return Err("bad tls data"),
            }
        }
        Ok(plain)
    }
}

fn push_u24(out: &mut Vec<u8>, n: usize) {
    out.push(((n >> 16) & 0xff) as u8);
    out.push(((n >> 8) & 0xff) as u8);
    out.push((n & 0xff) as u8);
}

fn plain_record(content_type: u8, body: &[u8]) -> Vec<u8> {
    let mut rec = Vec::with_capacity(5 + body.len());
    rec.extend_from_slice(&[content_type, 3, 3]);
    rec.extend_from_slice(&(body.len() as u16).to_be_bytes());
    rec.extend_from_slice(body);
    rec
}

fn build_aad(seq: u64, content_type: u8, plain_len: usize) -> [u8; 13] {
    let mut aad = [0u8; 13];
    aad[..8].copy_from_slice(&seq.to_be_bytes());
    aad[8] = content_type;
    aad[9] = 3;
    aad[10] = 3;
    aad[11..13].copy_from_slice(&(plain_len as u16).to_be_bytes());
    aad
}

fn build_cert_request() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&[2, 1, 64]); // rsa_sign, ecdsa_sign
    let algs: &[u8] = &[0x04, 0x01, 0x04, 0x03, 0x02, 0x01];
    body.extend_from_slice(&(algs.len() as u16).to_be_bytes());
    body.extend_from_slice(algs);
    body.extend_from_slice(&0u16.to_be_bytes()); // empty CA list
    body
}

fn has_extension(ext_block: &[u8], target: u16) -> bool {
    if ext_block.len() < 2 {
        return false;
    }
    let total = u16::from_be_bytes([ext_block[0], ext_block[1]]) as usize;
    let mut rest = ext_block.get(2..2 + total).unwrap_or(&[]);
    while rest.len() >= 4 {
        let ext_type = u16::from_be_bytes([rest[0], rest[1]]);
        let ext_len = u16::from_be_bytes([rest[2], rest[3]]) as usize;
        if ext_type == target {
            return true;
        }
        rest = rest.get(4 + ext_len..).unwrap_or(&[]);
    }
    false
}
