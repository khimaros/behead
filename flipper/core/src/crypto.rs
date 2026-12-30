//! minimal no_std symmetric primitives (sha-256, hmac-sha256, tls 1.2 prf,
//! aes-128, aes-128-gcm) and the asymmetric crypto backend trait shared by
//! flipper zero (mbedtls) and the host simulator.

use alloc::vec::Vec;

pub const SHA256_LEN: usize = 32;
pub const AES128_KEY_LEN: usize = 16;
pub const GCM_NONCE_LEN: usize = 12;
pub const GCM_TAG_LEN: usize = 16;

const SHA256_INIT: [u32; 8] =
    [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

#[rustfmt::skip]
const AES_SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

const AES_RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

/// incremental sha-256 hasher (fips 180-4)
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self { state: SHA256_INIT, buf: [0; 64], buf_len: 0, total_len: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let take = data.len().min(64 - self.buf_len);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; SHA256_LEN] {
        let bits = self.total_len * 8;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = [0u8; SHA256_LEN];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub fn clone_finalize(&self) -> [u8; SHA256_LEN] {
        self.clone().finalize()
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        let next = [a, b, c, d, e, f, g, h];
        for i in 0..8 {
            self.state[i] = self.state[i].wrapping_add(next[i]);
        }
    }
}

pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; SHA256_LEN] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..SHA256_LEN].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    outer.finalize()
}

/// tls 1.2 prf with sha-256 (rfc 5246 section 5)
pub fn tls12_prf(secret: &[u8], label: &[u8], seed: &[u8], out_len: usize) -> Vec<u8> {
    let mut full_seed = Vec::with_capacity(label.len() + seed.len());
    full_seed.extend_from_slice(label);
    full_seed.extend_from_slice(seed);

    let mut out = Vec::with_capacity(out_len);
    let mut a = hmac_sha256(secret, &full_seed);
    while out.len() < out_len {
        let mut msg = Vec::with_capacity(SHA256_LEN + full_seed.len());
        msg.extend_from_slice(&a);
        msg.extend_from_slice(&full_seed);
        let block = hmac_sha256(secret, &msg);
        let take = (out_len - out.len()).min(SHA256_LEN);
        out.extend_from_slice(&block[..take]);
        a = hmac_sha256(secret, &a);
    }
    out
}

/// aes-128 block cipher (encryption only, sufficient for gcm)
#[derive(Clone)]
pub struct Aes128 {
    rk: [[u8; 16]; 11],
}

impl Aes128 {
    pub fn new(key: &[u8; AES128_KEY_LEN]) -> Self {
        let mut rk = [[0u8; 16]; 11];
        rk[0] = *key;
        for r in 1..=10 {
            let prev = rk[r - 1];
            let mut next = [0u8; 16];
            next[0] = prev[0] ^ AES_SBOX[prev[13] as usize] ^ AES_RCON[r - 1];
            next[1] = prev[1] ^ AES_SBOX[prev[14] as usize];
            next[2] = prev[2] ^ AES_SBOX[prev[15] as usize];
            next[3] = prev[3] ^ AES_SBOX[prev[12] as usize];
            for i in 4..16 {
                next[i] = prev[i] ^ next[i - 4];
            }
            rk[r] = next;
        }
        Self { rk }
    }

    pub fn encrypt_block(&self, input: &[u8; 16]) -> [u8; 16] {
        let mut s = *input;
        xor_16(&mut s, &self.rk[0]);
        for (i, rk) in self.rk[1..].iter().enumerate() {
            for b in &mut s {
                *b = AES_SBOX[*b as usize];
            }
            shift_rows(&mut s);
            if i < 9 {
                mix_columns(&mut s);
            }
            xor_16(&mut s, rk);
        }
        s
    }
}

fn xor_16(dst: &mut [u8; 16], src: &[u8; 16]) {
    for i in 0..16 {
        dst[i] ^= src[i];
    }
}

fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

fn shift_rows(s: &mut [u8; 16]) {
    let t = s[1];
    s[1] = s[5];
    s[5] = s[9];
    s[9] = s[13];
    s[13] = t;
    s.swap(2, 10);
    s.swap(6, 14);
    let t = s[15];
    s[15] = s[11];
    s[11] = s[7];
    s[7] = s[3];
    s[3] = t;
}

fn mix_columns(s: &mut [u8; 16]) {
    for col in 0..4 {
        let i = col * 4;
        let [a, b, c, d] = [s[i], s[i + 1], s[i + 2], s[i + 3]];
        let t = a ^ b ^ c ^ d;
        s[i] ^= t ^ xtime(a ^ b);
        s[i + 1] ^= t ^ xtime(b ^ c);
        s[i + 2] ^= t ^ xtime(c ^ d);
        s[i + 3] ^= t ^ xtime(d ^ a);
    }
}

/// gf(2^128) multiplication for ghash (nist sp 800-38d)
fn gf_mul(x: [u8; 16], y: [u8; 16]) -> [u8; 16] {
    let mut z = 0u128;
    let mut v = u128::from_be_bytes(y);
    let xb = u128::from_be_bytes(x);
    for i in 0..128 {
        if (xb >> (127 - i)) & 1 != 0 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb != 0 {
            v ^= 0xe100_0000_0000_0000_0000_0000_0000_0000u128;
        }
    }
    z.to_be_bytes()
}

fn ghash(h: &[u8; 16], aad: &[u8], cipher: &[u8]) -> [u8; 16] {
    let mut y = [0u8; 16];
    for data in [aad, cipher] {
        for chunk in data.chunks(16) {
            for (i, &b) in chunk.iter().enumerate() {
                y[i] ^= b;
            }
            y = gf_mul(y, *h);
        }
    }
    let mut lens = [0u8; 16];
    lens[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
    lens[8..].copy_from_slice(&((cipher.len() as u64) * 8).to_be_bytes());
    xor_16(&mut y, &lens);
    gf_mul(y, *h)
}

fn gctr_in_place(aes: &Aes128, icb: [u8; 16], data: &mut [u8]) {
    let mut ctr = u32::from_be_bytes(icb[12..16].try_into().unwrap());
    let mut block = icb;
    for chunk in data.chunks_mut(16) {
        block[12..16].copy_from_slice(&ctr.to_be_bytes());
        let mask = aes.encrypt_block(&block);
        for (b, m) in chunk.iter_mut().zip(mask.iter()) {
            *b ^= *m;
        }
        ctr = ctr.wrapping_add(1);
    }
}

fn gcm_setup(key: &[u8; AES128_KEY_LEN], nonce: &[u8; GCM_NONCE_LEN]) -> (Aes128, [u8; 16], [u8; 16], [u8; 16]) {
    let aes = Aes128::new(key);
    let h = aes.encrypt_block(&[0u8; 16]);
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce);
    j0[15] = 1;
    let mut icb = j0;
    icb[15] = 2;
    (aes, h, j0, icb)
}

fn gcm_tag(aes: &Aes128, h: &[u8; 16], j0: &[u8; 16], aad: &[u8], cipher: &[u8]) -> [u8; 16] {
    let s = ghash(h, aad, cipher);
    let mut tag = aes.encrypt_block(j0);
    xor_16(&mut tag, &s);
    tag
}

/// zero-allocation in-place aes-128-gcm encryption; returns the 16-byte tag
pub fn aes128_gcm_encrypt_in_place(
    key: &[u8; AES128_KEY_LEN],
    nonce: &[u8; GCM_NONCE_LEN],
    aad: &[u8],
    data: &mut [u8],
) -> [u8; GCM_TAG_LEN] {
    let (aes, h, j0, icb) = gcm_setup(key, nonce);
    gctr_in_place(&aes, icb, data);
    gcm_tag(&aes, &h, &j0, aad, data)
}

/// aes-128-gcm authenticated encryption (returns ciphertext || 16-byte tag)
pub fn aes128_gcm_encrypt(
    key: &[u8; AES128_KEY_LEN],
    nonce: &[u8; GCM_NONCE_LEN],
    aad: &[u8],
    plain: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() + GCM_TAG_LEN);
    out.extend_from_slice(plain);
    let tag = aes128_gcm_encrypt_in_place(key, nonce, aad, &mut out);
    out.extend_from_slice(&tag);
    out
}

/// aes-128-gcm authenticated decryption (input is ciphertext || 16-byte tag)
pub fn aes128_gcm_decrypt(
    key: &[u8; AES128_KEY_LEN],
    nonce: &[u8; GCM_NONCE_LEN],
    aad: &[u8],
    cipher_and_tag: &[u8],
) -> Option<Vec<u8>> {
    if cipher_and_tag.len() < GCM_TAG_LEN {
        return None;
    }
    let (cipher, tag) = cipher_and_tag.split_at(cipher_and_tag.len() - GCM_TAG_LEN);
    let (aes, h, j0, icb) = gcm_setup(key, nonce);
    let expected = gcm_tag(&aes, &h, &j0, aad, cipher);
    let mut diff = 0u8;
    for i in 0..GCM_TAG_LEN {
        diff |= expected[i] ^ tag[i];
    }
    if diff != 0 {
        return None;
    }
    let mut plain = cipher.to_vec();
    gctr_in_place(&aes, icb, &mut plain);
    Some(plain)
}

/// key kind passed across the c crypto backend boundary
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    EcdsaP256 = 1,
    Rsa = 2,
}

/// asymmetric + rng callbacks provided by the platform (flipper mbedtls or host sim)
pub trait CryptoBackend {
    fn random(&mut self, out: &mut [u8]) -> Result<(), &'static str>;
    fn ecdhe_p256_gen(&mut self) -> Result<([u8; 32], [u8; 65]), &'static str>;
    fn ecdhe_p256_shared(&mut self, priv_key: &[u8; 32], peer_pub: &[u8; 65]) -> Result<[u8; 32], &'static str>;
    fn sign_sha256(&mut self, kind: KeyKind, key_der: &[u8], hash: &[u8; 32]) -> Result<Vec<u8>, &'static str>;
    /// optional direct transport writer; when Some, encrypted AAP frames flush
    /// immediately in 2 KB chunks without buffering whole frames in SRAM.
    fn tx_write(&mut self, _data: &[u8]) -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_aes_gcm_match_nist_vectors() {
        let digest = sha256(b"abc");
        let expect = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23, 0xb0, 0x03,
            0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(digest, expect);

        // nist gcm test case 2 (key=0, iv=0, pt=16 zero bytes, aad=empty)
        let ct = aes128_gcm_encrypt(&[0u8; 16], &[0u8; 12], b"", &[0u8; 16]);
        let expect_ct = [
            0x03, 0x88, 0xda, 0xce, 0x60, 0xb6, 0xa3, 0x92, 0xf3, 0x28, 0xc2, 0xb9, 0x71, 0xb2, 0xfe, 0x78, 0xab, 0x6e,
            0x47, 0xd4, 0x2c, 0xec, 0x13, 0xbd, 0xf5, 0x3a, 0x67, 0xb2, 0x12, 0x57, 0xbd, 0xdf,
        ];
        assert_eq!(ct, expect_ct);
        assert_eq!(aes128_gcm_decrypt(&[0u8; 16], &[0u8; 12], b"", &ct), Some(alloc::vec![0u8; 16]));
    }
}
