//! rustls backed tls endpoint and reloadable phone certificate store

use crate::{log, x509};
use aap::{Error, Tls};
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    AlertDescription, CipherSuite, DigitallySignedStruct, DistinguishedName, ProtocolVersion, ServerConfig,
    ServerConnection, SignatureScheme,
};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// ClientHello layout: record header, handshake header, then the version and
/// random that precede the session id and cipher suites
const RECORD_HEADER_LEN: usize = 5;
const HANDSHAKE_HEADER_LEN: usize = 4;
const VERSION_LEN: usize = 2;
const RANDOM_LEN: usize = 32;
const CERT_EXTENSION: &str = "crt";
const KEY_EXTENSION: &str = "key";
const MAX_KEY_NAME_LEN: usize = 64;
const CERT_FILE_MODE: u32 = 0o644;
const KEY_FILE_MODE: u32 = 0o600;

/// alerts a client sends when it does not accept the server's certificate
const CERTIFICATE_REJECTIONS: [AlertDescription; 6] = [
    AlertDescription::BadCertificate,
    AlertDescription::UnsupportedCertificate,
    AlertDescription::CertificateRevoked,
    AlertDescription::CertificateExpired,
    AlertDescription::CertificateUnknown,
    AlertDescription::UnknownCA,
];

/// what to do when the headunit refuses the one certificate there is
const ONLY_CERTIFICATE_REFUSED: &str = "tls: the headunit refused the only phone certificate. a headunit that \
checks it against Google's authority needs a certificate Google signed: see docs/certificates.md";

/// where one or more phone certificates come from, in order of preference
#[derive(Clone)]
pub enum Source {
    Pair(PathBuf, PathBuf),
    Dir(PathBuf),
}

/// public metadata for one loaded certificate, shown in the web interface
#[derive(Clone, Debug)]
pub struct EntryInfo {
    pub index: usize,
    pub name: String,
    pub path: String,
    pub subject: String,
    pub issuer: String,
    pub valid_from: String,
    pub valid_until: String,
    pub expired: bool,
    pub active: bool,
    pub removable: bool,
}

struct LoadedCert {
    name: String,
    path: PathBuf,
    info: Option<x509::Info>,
    description: String,
    config: Arc<ServerConfig>,
    removable: bool,
}

/// requests the headunit certificate like a phone does, then accepts any.
/// the handshake signature is not checked either: it would only prove
/// possession of a key nobody vouches for, and checking it means parsing the
/// certificate with webpki, which rejects the x.509 v1 certificates that
/// openauto and older headunits present.
#[derive(Debug)]
struct AnyHeadunit(WebPkiSupportedAlgorithms);

impl ClientCertVerifier for AnyHeadunit {
    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

/// build a tls 1.2 server config from in-memory pem bytes, verifying that
/// the private key matches the certificate's public key
fn build_config(
    cert_pem: &[u8],
    key_pem: &[u8],
    label: &Path,
) -> Result<(Option<x509::Info>, String, Arc<ServerConfig>), String> {
    let certs = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("reading {}: {e}", label.display()))?;
    if certs.is_empty() {
        return Err(format!("no certificate found in {}", label.display()));
    }
    let key =
        PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| format!("reading key for {}: {e}", label.display()))?;
    let info = certs.first().and_then(|cert| x509::info(cert));
    let described = certs.first().and_then(|cert| x509::describe(cert));
    let description = format!("{} ({})", described.as_deref().unwrap_or("(unreadable)"), label.display());
    // android auto uses tls 1.2 only; ring keeps static cross builds small without post-quantum kx
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(AnyHeadunit(provider.signature_verification_algorithms));
    let config = ServerConfig::builder_with_provider(provider as Arc<CryptoProvider>)
        .with_protocol_versions(&[&rustls::version::TLS12])
        .and_then(|builder| builder.with_client_cert_verifier(verifier).with_single_cert(certs, key))
        .map_err(|e| format!("tls config for {}: {e}", label.display()))?;
    Ok((info, description, Arc::new(config)))
}

fn load_pair(cert: &Path, key: &Path, removable: bool) -> Result<LoadedCert, String> {
    let cert_pem = fs::read(cert).map_err(|e| format!("reading {}: {e}", cert.display()))?;
    let key_pem = fs::read(key).map_err(|e| format!("reading {}: {e}", key.display()))?;
    let (info, description, config) = build_config(&cert_pem, &key_pem, cert)?;
    let name = cert.file_stem().and_then(|s| s.to_str()).unwrap_or("cert").to_string();
    Ok(LoadedCert { name, path: cert.to_path_buf(), info, description, config, removable })
}

/// every certificate file in a directory with its key, in name order
fn dir_pairs(dir: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("reading {}: {e}", dir.display()))?;
    let mut certs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == CERT_EXTENSION))
        .collect();
    certs.sort();
    certs
        .into_iter()
        .map(|cert| match cert.with_extension(KEY_EXTENSION) {
            key if key.is_file() => Ok((cert, key)),
            _ => Err(format!("no key for {}", cert.display())),
        })
        .collect()
}

fn load_sources(sources: &[Source], writable_dir: Option<&Path>) -> Result<Vec<LoadedCert>, String> {
    let mut entries = Vec::new();
    for source in sources {
        match source {
            Source::Pair(cert, key) => entries.push(load_pair(cert, key, false)?),
            Source::Dir(dir) => {
                let removable = writable_dir.is_some_and(|writable| writable == dir.as_path());
                for (cert, key) in dir_pairs(dir)? {
                    entries.push(load_pair(&cert, &key, removable)?);
                }
            }
        }
    }
    if entries.is_empty() {
        return Err("no phone certificate found".into());
    }
    Ok(entries)
}

/// validate a user-supplied certificate basename before touching the filesystem
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_KEY_NAME_LEN {
        return Err(format!("key name must be 1 to {MAX_KEY_NAME_LEN} characters"));
    }
    if name.starts_with('.') || name.contains("..") {
        return Err("key name cannot start with '.' or contain '..'".into());
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
        return Err("key name may contain only ASCII letters, digits, '-', '_' and '.'".into());
    }
    if name.ends_with(".crt") || name.ends_with(".key") {
        return Err("key name should omit the .crt or .key extension".into());
    }
    Ok(())
}

/// write a file atomically in `dir` with the requested unix permissions
fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let temp = path.with_extension(format!("tmp.{}", std::process::id()));
    let write_result = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()));
    if let Err(e) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(format!("writing {}: {e}", path.display()));
    }
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("installing {}: {e}", path.display())
    })
}

/// the phone certificates on offer, most preferred first. a headunit only
/// says whether it accepts a certificate by finishing the handshake, so one
/// that refuses is offered the next on its following connection, wrapping
/// around after the last. the certificate it accepts stays in use.
pub struct Credentials {
    sources: Vec<Source>,
    writable_dir: Option<PathBuf>,
    entries: Vec<LoadedCert>,
    current: usize,
}

impl Credentials {
    pub fn open(sources: Vec<Source>) -> Result<Self, String> {
        let writable_dir = sources.iter().find_map(|source| match source {
            Source::Dir(dir) => Some(dir.clone()),
            Source::Pair(_, _) => None,
        });
        let entries = load_sources(&sources, writable_dir.as_deref())?;
        Ok(Self { sources, writable_dir, entries, current: 0 })
    }

    pub fn writable_dir(&self) -> Option<&Path> {
        self.writable_dir.as_deref()
    }

    /// a tls endpoint for the next connection, presenting the current certificate
    pub fn endpoint(&self) -> Result<RustlsTls, String> {
        let entry = &self.entries[self.current];
        RustlsTls::new(entry.config.clone(), entry.description.clone())
    }

    /// move on from a certificate the headunit refused, saying what happens next
    pub fn advance(&mut self) {
        let total = self.entries.len();
        self.current = (self.current + 1) % total;
        if total > 1 {
            log::info(format!(
                "tls: the headunit refused the phone certificate, the next connection gets certificate {} of {total}",
                self.current + 1
            ));
        } else {
            log::info(ONLY_CERTIFICATE_REFUSED);
        }
    }

    /// choose which loaded certificate is presented on the next connection
    pub fn select(&mut self, index: usize) -> Result<EntryInfo, String> {
        if index >= self.entries.len() {
            return Err(format!("no certificate at index {index}"));
        }
        self.current = index;
        let entry = &self.entries[index];
        log::info(format!("web: selected certificate {} ({})", entry.name, entry.description));
        Ok(self.entry_info(index, now_secs()))
    }

    /// metadata for every loaded certificate, in the order they are offered
    pub fn list(&self) -> Vec<EntryInfo> {
        let now = now_secs();
        (0..self.entries.len()).map(|index| self.entry_info(index, now)).collect()
    }

    /// validate and persist a new certificate/key pair into the writable dir,
    /// then reload and make it active for the next connection
    pub fn install(&mut self, name: &str, cert_pem: &[u8], key_pem: &[u8]) -> Result<EntryInfo, String> {
        let dir = self.writable_dir.clone().ok_or("no writable --cert-dir configured")?;
        validate_name(name)?;
        let cert_path = dir.join(format!("{name}.{CERT_EXTENSION}"));
        let key_path = dir.join(format!("{name}.{KEY_EXTENSION}"));
        let (_, description, _) = build_config(cert_pem, key_pem, &cert_path)?;
        fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        let previous_key = fs::read(&key_path).ok();
        write_atomic(&key_path, key_pem, KEY_FILE_MODE)?;
        if let Err(err) = write_atomic(&cert_path, cert_pem, CERT_FILE_MODE) {
            match previous_key {
                Some(old) => {
                    let _ = write_atomic(&key_path, &old, KEY_FILE_MODE);
                }
                None => {
                    let _ = fs::remove_file(&key_path);
                }
            }
            return Err(err);
        }
        self.entries = load_sources(&self.sources, self.writable_dir.as_deref())?;
        self.current = self.entries.iter().position(|e| e.path == cert_path).unwrap_or(0);
        log::info(format!("web: installed certificate {name} ({description})"));
        Ok(self.entry_info(self.current, now_secs()))
    }

    /// remove a user-installed certificate/key pair from the writable dir
    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        let dir = self.writable_dir.clone().ok_or("no writable --cert-dir configured")?;
        validate_name(name)?;
        let cert_path = dir.join(format!("{name}.{CERT_EXTENSION}"));
        let key_path = dir.join(format!("{name}.{KEY_EXTENSION}"));
        let Some(pos) = self.entries.iter().position(|e| e.path == cert_path && e.removable) else {
            return Err(format!("certificate {name} is not removable"));
        };
        if self.entries.len() <= 1 {
            return Err("cannot remove the last certificate".into());
        }
        fs::remove_file(&cert_path).map_err(|e| format!("removing {}: {e}", cert_path.display()))?;
        let _ = fs::remove_file(&key_path);
        self.entries = load_sources(&self.sources, self.writable_dir.as_deref())?;
        if self.current == pos {
            self.current = 0;
        } else if self.current > pos {
            self.current -= 1;
        }
        self.current = self.current.min(self.entries.len() - 1);
        log::info(format!("web: removed certificate {name}"));
        Ok(())
    }

    fn entry_info(&self, index: usize, now: u64) -> EntryInfo {
        let entry = &self.entries[index];
        let (subject, issuer, valid_from, valid_until) = match &entry.info {
            Some(info) => {
                (info.subject.clone(), info.issuer.clone(), info.valid_from.clone(), info.valid_until.clone())
            }
            None => (String::new(), String::new(), String::new(), String::new()),
        };
        let expired = x509::is_expired(&valid_until, now);
        EntryInfo {
            index,
            name: entry.name.clone(),
            path: entry.path.display().to_string(),
            subject,
            issuer,
            valid_from,
            valid_until,
            expired,
            active: index == self.current,
            removable: entry.removable,
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub struct RustlsTls {
    connection: ServerConnection,
    /// the phone certificate, logged once the headunit asks for it
    certificate: String,
    /// whether the headunit has begun the handshake
    started: bool,
    /// whether the handshake outcome has been logged
    reported: bool,
}

/// the headunit's tls version and cipher suites, from its ClientHello record
fn describe_client_hello(record: &[u8]) -> Option<String> {
    let hello = record.get(RECORD_HEADER_LEN + HANDSHAKE_HEADER_LEN..)?;
    let version = u16::from_be_bytes([*hello.first()?, *hello.get(1)?]);
    let session_id_at = VERSION_LEN + RANDOM_LEN;
    let suites_at = session_id_at + 1 + *hello.get(session_id_at)? as usize;
    let suites_len = u16::from_be_bytes([*hello.get(suites_at)?, *hello.get(suites_at + 1)?]) as usize;
    let suites = hello.get(suites_at + 2..suites_at + 2 + suites_len)?;
    let names: Vec<String> = suites
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| format!("{:?}", CipherSuite::from(u16::from_be_bytes(pair))))
        .collect();
    Some(format!("{:?} with cipher suites {}", ProtocolVersion::from(version), names.join(" ")))
}

/// a log line for a tls failure, naming the case that matters most: a
/// headunit that checks the phone certificate and does not accept ours
fn describe_failure(error: &rustls::Error) -> String {
    match error {
        rustls::Error::AlertReceived(alert) if CERTIFICATE_REJECTIONS.contains(alert) => {
            format!("tls: the headunit rejected the phone certificate (alert {alert:?})")
        }
        _ => format!("tls: {error}"),
    }
}

impl RustlsTls {
    pub fn new(config: Arc<ServerConfig>, certificate: String) -> Result<Self, String> {
        let connection = ServerConnection::new(config).map_err(|e| format!("tls: {e}"))?;
        Ok(Self { connection, certificate, started: false, reported: false })
    }

    /// whether the headunit began the handshake and it never finished, the
    /// sign of a headunit that will not accept the phone certificate
    pub fn refused(&self) -> bool {
        self.started && self.connection.is_handshaking()
    }

    fn feed(&mut self, mut input: &[u8]) -> Result<(), Error> {
        while !input.is_empty() {
            self.connection.read_tls(&mut input).map_err(tls_error)?;
            if let Err(error) = self.connection.process_new_packets() {
                log::info(describe_failure(&error));
                return Err(tls_error(error));
            }
        }
        Ok(())
    }

    /// log the negotiated parameters and the headunit's certificate, once
    fn report_handshake(&mut self) {
        if self.reported || self.connection.is_handshaking() {
            return;
        }
        self.reported = true;
        let version = self.connection.protocol_version().map_or("unknown version".into(), |v| format!("{v:?}"));
        let suite =
            self.connection.negotiated_cipher_suite().map_or("unknown suite".into(), |s| format!("{:?}", s.suite()));
        let certificate = self.connection.peer_certificates().and_then(|certs| certs.first());
        let headunit = match certificate.map(|cert| x509::describe(cert)) {
            Some(Some(description)) => format!("headunit certificate {description}"),
            Some(None) => "headunit certificate (unreadable)".to_string(),
            None => "headunit sent no certificate".to_string(),
        };
        log::info(format!("tls: handshake complete: {version} {suite}, {headunit}"));
    }

    fn drain(&mut self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        while self.connection.wants_write() {
            self.connection.write_tls(&mut out).map_err(tls_error)?;
        }
        Ok(out)
    }
}

fn tls_error(error: impl std::fmt::Display) -> Error {
    Error::Tls(format!("tls: {error}"))
}

impl Tls for RustlsTls {
    fn handshake(&mut self, input: &[u8]) -> Result<Vec<u8>, Error> {
        if !self.started {
            self.started = true;
            log::info(format!("tls: presenting certificate {}", self.certificate));
            if let Some(offer) = describe_client_hello(input) {
                log::info(format!("tls: headunit offers {offer}"));
            }
        }
        self.feed(input)?;
        let reply = self.drain();
        self.report_handshake();
        reply
    }

    fn encrypt(&mut self, plain: &[u8]) -> Result<Vec<u8>, Error> {
        self.connection.writer().write_all(plain).map_err(tls_error)?;
        self.drain()
    }

    fn decrypt(&mut self, cipher: &[u8]) -> Result<Vec<u8>, Error> {
        self.feed(cipher)?;
        let mut plain = Vec::new();
        match self.connection.reader().read_to_end(&mut plain) {
            Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => Err(tls_error(e)),
            _ => Ok(plain),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_key_names() {
        for ok in ["10-carservice", "google_2026", "my.key.1"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", ".hidden", "../evil", "a/b", "with space", "foo.crt", "foo.key"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }
}
