//! zero-dependency no_std android auto framing, wire protobuf, usb aoa
//! setup classification, and h.264 annex-b config splitting for flipper zero.

use alloc::vec::Vec;

pub const CONTROL_CHANNEL: u8 = 0;
pub const FLAG_FIRST: u8 = 1 << 0;
pub const FLAG_LAST: u8 = 1 << 1;
pub const FLAG_BULK: u8 = FLAG_FIRST | FLAG_LAST;
pub const FLAG_CONTROL: u8 = 1 << 2;
pub const FLAG_ENCRYPTED: u8 = 1 << 3;
// keep frame chunks at 1 KB so Flipper Zero SRAM never peaks or fragments
pub const MAX_FRAME_PAYLOAD: usize = 1024;

pub const MSG_VERSION_REQ: u16 = 0x0001;
pub const MSG_VERSION_RESP: u16 = 0x0002;
pub const MSG_SSL_HANDSHAKE: u16 = 0x0003;
pub const MSG_AUTH_COMPLETE: u16 = 0x0004;
pub const MSG_DISCOVERY_REQ: u16 = 0x0005;
pub const MSG_DISCOVERY_RESP: u16 = 0x0006;
pub const MSG_CH_OPEN_REQ: u16 = 0x0007;
pub const MSG_CH_OPEN_RESP: u16 = 0x0008;
pub const MSG_PING_REQ: u16 = 0x000b;
pub const MSG_PING_RESP: u16 = 0x000c;
pub const MSG_SHUTDOWN_REQ: u16 = 0x000f;
pub const MSG_SHUTDOWN_RESP: u16 = 0x0010;
pub const MSG_UNEXPECTED: u16 = 0x00ff;

pub const AV_MEDIA_TS: u16 = 0x0000;
pub const AV_MEDIA: u16 = 0x0001;
pub const AV_SETUP_REQ: u16 = 0x8000;
pub const AV_START_IND: u16 = 0x8001;
pub const AV_STOP_IND: u16 = 0x8002;
pub const AV_SETUP_RESP: u16 = 0x8003;
pub const AV_MEDIA_ACK: u16 = 0x8004;
pub const AV_FOCUS_REQ: u16 = 0x8007;
pub const AV_FOCUS_IND: u16 = 0x8008;

pub const INPUT_EVENT: u16 = 0x8001;
pub const INPUT_BIND_REQ: u16 = 0x8002;
pub const INPUT_BIND_RESP: u16 = 0x8003;

pub const SENSOR_START_REQ: u16 = 0x8001;
pub const SENSOR_START_RESP: u16 = 0x8002;
pub const SENSOR_EVENT: u16 = 0x8003;

pub const STREAM_VIDEO: i32 = 3;
pub const CODEC_H264_BP: u64 = 3;
pub const SETUP_STATUS_OK: i32 = 2;
pub const VIDEO_FOCUSED: i32 = 1;
pub const SENSOR_TYPES: [i32; 11] = [1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 13];

pub const RESOLUTIONS: [(u32, u32); 9] = [
    (800, 480),
    (1280, 720),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
    (720, 1280),
    (1080, 1920),
    (1440, 2560),
    (2160, 3840),
];

/// classify an 8-byte usb setup packet for android open accessory:
/// 0=stall, 1=send_version, 2=receive, 3=start, 4=release.
pub fn aoa_classify(setup: &[u8]) -> (u8, [u8; 2]) {
    if setup.len() < 8 {
        return (0, [0, 0]);
    }
    let to_host = setup[0] & 0x80 != 0;
    let req = setup[1];
    let val = u16::from_le_bytes([setup[2], setup[3]]);
    let len = u16::from_le_bytes([setup[6], setup[7]]);
    match (req, to_host) {
        (51, true) => (1, 2u16.to_le_bytes()),
        (52, false) => (2, [0, 0]),
        (53, false) => (3, [0, 0]),
        (0xbe, false) if val == 0x6568 && len == 0 => (4, [0, 0]),
        _ => (0, [0, 0]),
    }
}

/// split an annex-b h.264 access unit into leading sps/pps nals and picture data
pub fn split_h264_config(unit: &[u8]) -> (&[u8], &[u8]) {
    let mut from = 0;
    while let Some(rel) = unit.get(from..).and_then(|s| s.windows(3).position(|w| w == [0, 0, 1])) {
        let code = from + rel;
        let nal = unit.get(code + 3).map_or(0, |b| b & 0x1f);
        if nal != 7 && nal != 8 {
            let start = if from == 0 {
                0
            } else if unit[code - 1] == 0 {
                code - 1
            } else {
                code
            };
            return unit.split_at(start);
        }
        from = code + 3;
    }
    (unit, &[])
}

pub fn encode_frame(channel: u8, flags: u8, total: u32, payload: &[u8], out: &mut Vec<u8>) {
    out.push(channel);
    out.push(flags);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    if flags & FLAG_BULK == FLAG_FIRST {
        out.extend_from_slice(&total.to_be_bytes());
    }
    out.extend_from_slice(payload);
}

#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn next_frame(&mut self) -> Option<(u8, u8, Vec<u8>)> {
        if self.buf.len() < 4 {
            return None;
        }
        let (ch, flags) = (self.buf[0], self.buf[1]);
        let len = u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize;
        let start = 4 + if flags & FLAG_BULK == FLAG_FIRST { 4 } else { 0 };
        if self.buf.len() < start + len {
            return None;
        }
        let payload = self.buf[start..start + len].to_vec();
        self.buf.drain(..start + len);
        if self.buf.is_empty() && self.buf.capacity() > 256 {
            self.buf = Vec::new();
        }
        Some((ch, flags, payload))
    }
}

pub enum PbVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Skip,
}

pub struct PbIter<'a> {
    rest: &'a [u8],
}

impl<'a> PbIter<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { rest: buf }
    }
}

pub fn read_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &b) in buf.iter().enumerate().take(10) {
        v |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

impl<'a> Iterator for PbIter<'a> {
    type Item = (u32, PbVal<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let (tag, n) = read_varint(self.rest)?;
        self.rest = &self.rest[n..];
        let field = (tag >> 3) as u32;
        match tag & 7 {
            0 => {
                let (v, m) = read_varint(self.rest)?;
                self.rest = &self.rest[m..];
                Some((field, PbVal::Varint(v)))
            }
            1 => {
                if self.rest.len() < 8 {
                    self.rest = &[];
                    return None;
                }
                self.rest = &self.rest[8..];
                Some((field, PbVal::Skip))
            }
            2 => {
                let (len, m) = read_varint(self.rest)?;
                let end = m.checked_add(len as usize)?;
                let slice = self.rest.get(m..end)?;
                self.rest = &self.rest[end..];
                Some((field, PbVal::Bytes(slice)))
            }
            5 => {
                if self.rest.len() < 4 {
                    self.rest = &[];
                    return None;
                }
                self.rest = &self.rest[4..];
                Some((field, PbVal::Skip))
            }
            _ => {
                self.rest = &[];
                None
            }
        }
    }
}

pub fn pb_write_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

pub fn pb_varint(out: &mut Vec<u8>, field: u32, v: u64) {
    pb_write_varint(out, u64::from(field) << 3);
    pb_write_varint(out, v);
}

pub fn pb_i32(out: &mut Vec<u8>, field: u32, v: i32) {
    pb_varint(out, field, v as i64 as u64);
}

pub fn pb_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    pb_write_varint(out, (u64::from(field) << 3) | 2);
    pb_write_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}
