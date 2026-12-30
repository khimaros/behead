//! minimal no_std pem / base64 / asn.1 der parser for x.509 certificate chains
//! and ecdsa p-256 or rsa private keys.

use crate::crypto::KeyKind;
use alloc::vec::Vec;

const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

pub struct ParsedKey {
    pub kind: KeyKind,
    /// for ecdsa p-256: 32-byte raw big-endian scalar; for rsa: pkcs#1 der bytes
    pub key_bytes: Vec<u8>,
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn base64_decode(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u8;
    for &b in input {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = b64_val(b).ok_or("pem: invalid base64")?;
        acc = (acc << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// extract all pem blocks matching `begin`..`end` markers as raw der
pub fn parse_pem_blocks(pem: &[u8], begin: &[u8], end: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    let mut blocks = Vec::new();
    let mut rest = pem;
    while let Some(start) = find_subslice(rest, begin) {
        let after_begin = &rest[start + begin.len()..];
        let stop = find_subslice(after_begin, end).ok_or("pem: missing END marker")?;
        blocks.push(base64_decode(&after_begin[..stop])?);
        rest = &after_begin[stop + end.len()..];
    }
    Ok(blocks)
}

/// parse one asn.1 der tlv element, returning (tag, content, remainder)
fn der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), &'static str> {
    let (&tag, rest) = input.split_first().ok_or("der: unexpected eof")?;
    let (&first, mut rest) = rest.split_first().ok_or("der: missing length")?;
    let len = if first < 0x80 {
        first as usize
    } else {
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 4 || rest.len() < count {
            return Err("der: invalid length");
        }
        let mut n = 0usize;
        for &b in &rest[..count] {
            n = (n << 8) | b as usize;
        }
        rest = &rest[count..];
        n
    };
    if rest.len() < len {
        return Err("der: truncated element");
    }
    Ok((tag, &rest[..len], &rest[len..]))
}

/// extract the 32-byte scalar from a sec1 ec private key der structure
fn extract_ec_scalar(sec1: &[u8]) -> Result<Vec<u8>, &'static str> {
    let (tag, body, _) = der_tlv(sec1)?;
    if tag != 0x30 {
        return Err("ec key: expected sequence");
    }
    let (_, _, rest) = der_tlv(body)?; // version
    let (tag, octets, _) = der_tlv(rest)?; // privateKey OCTET STRING
    if tag != 0x04 || octets.is_empty() || octets.len() > 32 {
        return Err("ec key: expected 32-byte scalar");
    }
    let mut scalar = alloc::vec![0u8; 32];
    scalar[32 - octets.len()..].copy_from_slice(octets);
    Ok(scalar)
}

/// parse a pem-encoded certificate chain (one or more certificates)
pub fn parse_cert_chain(pem: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
    let certs = parse_pem_blocks(pem, b"-----BEGIN CERTIFICATE-----", b"-----END CERTIFICATE-----")?;
    if certs.is_empty() {
        return Err("pem: no certificate found");
    }
    Ok(certs)
}

/// parse an ecdsa p-256 or rsa private key from pkcs#8, sec1, or pkcs#1 pem
pub fn parse_private_key(pem: &[u8]) -> Result<ParsedKey, &'static str> {
    if let Some(sec1) =
        parse_pem_blocks(pem, b"-----BEGIN EC PRIVATE KEY-----", b"-----END EC PRIVATE KEY-----")?.into_iter().next()
    {
        return Ok(ParsedKey { kind: KeyKind::EcdsaP256, key_bytes: extract_ec_scalar(&sec1)? });
    }
    if let Some(pkcs1) =
        parse_pem_blocks(pem, b"-----BEGIN RSA PRIVATE KEY-----", b"-----END RSA PRIVATE KEY-----")?.into_iter().next()
    {
        return Ok(ParsedKey { kind: KeyKind::Rsa, key_bytes: pkcs1 });
    }
    if let Some(pkcs8) =
        parse_pem_blocks(pem, b"-----BEGIN PRIVATE KEY-----", b"-----END PRIVATE KEY-----")?.into_iter().next()
    {
        let (tag, body, _) = der_tlv(&pkcs8)?;
        if tag != 0x30 {
            return Err("pkcs8: expected sequence");
        }
        let (_, _, rest) = der_tlv(body)?; // version
        let (alg_tag, alg_body, rest) = der_tlv(rest)?;
        if alg_tag != 0x30 {
            return Err("pkcs8: expected algorithm identifier");
        }
        let (oid_tag, oid, _) = der_tlv(alg_body)?;
        if oid_tag != 0x06 {
            return Err("pkcs8: expected oid");
        }
        let (key_tag, inner, _) = der_tlv(rest)?;
        if key_tag != 0x04 {
            return Err("pkcs8: expected private key octets");
        }
        if oid == OID_EC {
            return Ok(ParsedKey { kind: KeyKind::EcdsaP256, key_bytes: extract_ec_scalar(inner)? });
        }
        if oid == OID_RSA {
            return Ok(ParsedKey { kind: KeyKind::Rsa, key_bytes: inner.to_vec() });
        }
        return Err("pkcs8: unsupported key algorithm");
    }
    Err("pem: no supported private key found")
}
