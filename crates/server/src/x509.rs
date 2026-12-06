//! just enough x.509 parsing to name a certificate in the log and web ui:
//! subject, issuer and validity dates. anything unexpected yields None.

const VERSION_TAG: u8 = 0xa0;
const UTC_TIME_TAG: u8 = 0x17;
/// distinguished name attributes, by the last byte of their 2.5.4.x identifier
const ATTRIBUTE_PREFIX: [u8; 2] = [0x55, 0x04];
const ATTRIBUTES: [(u8, &str); 6] = [(6, "C"), (8, "ST"), (7, "L"), (10, "O"), (11, "OU"), (3, "CN")];
/// two digit years below this are 20xx, the rest 19xx, as rfc 5280 says
const UTC_CENTURY_PIVOT: u32 = 50;
const SECONDS_PER_DAY: u64 = 86_400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub subject: String,
    pub issuer: String,
    pub valid_from: String,
    pub valid_until: String,
}

/// the first der element in `data`: (tag, contents, what follows)
fn element(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = data.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (length, rest) = if first < 0x80 {
        (first as usize, rest)
    } else {
        let count = (first & 0x7f) as usize;
        let bytes = rest.get(..count).filter(|_| count <= 4)?;
        (bytes.iter().fold(0, |length, &byte| length << 8 | byte as usize), &rest[count..])
    };
    rest.get(..length).map(|contents| (tag, contents, &rest[length..]))
}

/// the elements inside a constructed der element's contents
fn children(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let (tag, contents, rest) = element(data)?;
        data = rest;
        Some((tag, contents))
    })
}

/// a distinguished name as `C=US/O=Example/CN=host`
fn name(der: &[u8]) -> String {
    let attributes = children(der).flat_map(|(_, set)| children(set)).filter_map(|(_, pair)| {
        let mut parts = children(pair);
        let ((_, oid), (_, value)) = (parts.next()?, parts.next()?);
        let id = oid.strip_prefix(&ATTRIBUTE_PREFIX[..]).filter(|id| id.len() == 1)?[0];
        let key = ATTRIBUTES.iter().find(|(known, _)| *known == id)?.1;
        Some(format!("{key}={}", String::from_utf8_lossy(value)))
    });
    attributes.collect::<Vec<_>>().join("/")
}

/// a utc or generalized time as YYYY-MM-DD
fn date(tag: u8, value: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(value).ok()?;
    let (year, rest) = if tag == UTC_TIME_TAG {
        let year: u32 = text.get(..2)?.parse().ok()?;
        (if year < UTC_CENTURY_PIVOT { 2000 + year } else { 1900 + year }, text.get(2..)?)
    } else {
        (text.get(..4)?.parse().ok()?, text.get(4..)?)
    };
    Some(format!("{year}-{}-{}", rest.get(..2)?, rest.get(2..4)?))
}

/// structured subject, issuer and validity dates for a der certificate
pub fn info(der: &[u8]) -> Option<Info> {
    let (_, certificate, _) = element(der)?;
    let (_, tbs) = children(certificate).next()?;
    // the version field is absent from v1 certificates
    let mut fields = children(tbs).skip_while(|(tag, _)| *tag == VERSION_TAG).skip(2);
    let ((_, issuer), (_, validity), (_, subject)) = (fields.next()?, fields.next()?, fields.next()?);
    let mut dates = children(validity).map(|(tag, value)| date(tag, value));
    let (valid_from, valid_until) = (dates.next()??, dates.next()??);
    Some(Info { subject: name(subject), issuer: name(issuer), valid_from, valid_until })
}

/// `subject ..., issuer ..., valid FROM to UNTIL` for a der certificate
pub fn describe(der: &[u8]) -> Option<String> {
    let parsed = info(der)?;
    Some(format!(
        "subject {}, issuer {}, valid {} to {}",
        parsed.subject, parsed.issuer, parsed.valid_from, parsed.valid_until
    ))
}

/// civil UTC date YYYY-MM-DD from unix epoch seconds (howard hinnant's formula)
pub fn utc_date(secs: u64) -> String {
    let z = (secs / SECONDS_PER_DAY) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// whether a YYYY-MM-DD validity end date is strictly before today's UTC date
pub fn is_expired(valid_until: &str, now_secs: u64) -> bool {
    !valid_until.is_empty() && valid_until < utc_date(now_secs).as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_time_formats() {
        assert_eq!(date(UTC_TIME_TAG, b"140704000000Z").as_deref(), Some("2014-07-04"));
        assert_eq!(date(UTC_TIME_TAG, b"991231235959Z").as_deref(), Some("1999-12-31"));
        assert_eq!(date(0x18, b"20480801172123Z").as_deref(), Some("2048-08-01"));
    }

    #[test]
    fn reads_long_form_lengths_and_rejects_truncation() {
        let long = [&[0x04, 0x81, 0x80][..], &[7; 0x80]].concat();
        assert_eq!(element(&long).map(|(tag, contents, rest)| (tag, contents.len(), rest.len())), Some((4, 0x80, 0)));
        assert_eq!(element(&long[..10]), None);
        assert_eq!(describe(b"not a certificate"), None);
    }

    #[test]
    fn converts_epoch_seconds_to_utc_date_and_checks_expiry() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_700_000_000), "2023-11-14");
        assert_eq!(utc_date(1_709_164_800), "2024-02-29");
        assert!(is_expired("2020-01-02", 1_700_000_000));
        assert!(!is_expired("2026-12-23", 1_700_000_000));
    }
}
