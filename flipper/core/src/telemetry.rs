//! lightweight no_std android auto session and live telemetry snapshot
//! shared between flipper/core and the flipper zero 128x64 gui.

use crate::aap_lite::{self, encode_frame, pb_bytes, pb_i32, pb_varint, FrameReader, PbIter, PbVal};
use crate::crypto::CryptoBackend;
use crate::pem::{parse_cert_chain, parse_private_key};
use crate::tls12::MiniTls;
use alloc::vec::Vec;

const TOUCH_DOWN: i32 = 0;
const TOUCH_POINTER_DOWN: i32 = 5;
const MAX_VIDEO_HEIGHT: u32 = 480;
const FPS_60: i32 = 1;

/// plain C-compatible snapshot copied to the Flipper Zero UI thread
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TelemetrySnapshot {
    pub authenticated: bool,
    pub rejected: bool,
    pub video_started: bool,
    pub video_width: u32,
    pub video_height: u32,
    pub video_fps: u32,
    pub frames_sent: u32,
    pub rx_events: u32,

    pub has_location: bool,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub accuracy_e3: u32,
    pub altitude_e2: i32,
    pub gps_speed_e3: i32,
    pub bearing_e6: i32,

    pub has_compass: bool,
    pub compass_bearing_e6: i32,

    pub has_speed: bool,
    pub speed_m_s_e3: i32,
    pub has_rpm: bool,
    pub rpm: i32,
    pub has_odometer: bool,
    pub odometer_total: i32,
    pub has_fuel: bool,
    pub fuel_level: i32,
    pub fuel_range: i32,
    pub fuel_low: bool,

    pub has_gear: bool,
    pub gear: i32,
    pub has_night_mode: bool,
    pub night_mode: bool,
    pub has_parking_brake: bool,
    pub parking_brake: bool,
    pub has_driving_status: bool,
    pub driving_status: i32,

    pub touches: u32,
    pub last_touch_x: u32,
    pub last_touch_y: u32,
    pub last_button: u32,
    pub rotary_delta: i32,

    pub head_unit: [u8; 32],
    pub car_model: [u8; 32],
    pub last_error: [u8; 64],
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            authenticated: false,
            rejected: false,
            video_started: false,
            video_width: 0,
            video_height: 0,
            video_fps: 0,
            frames_sent: 0,
            rx_events: 0,
            has_location: false,
            lat_e7: 0,
            lon_e7: 0,
            accuracy_e3: 0,
            altitude_e2: 0,
            gps_speed_e3: 0,
            bearing_e6: 0,
            has_compass: false,
            compass_bearing_e6: 0,
            has_speed: false,
            speed_m_s_e3: 0,
            has_rpm: false,
            rpm: 0,
            has_odometer: false,
            odometer_total: 0,
            has_fuel: false,
            fuel_level: 0,
            fuel_range: 0,
            fuel_low: false,
            has_gear: false,
            gear: 0,
            has_night_mode: false,
            night_mode: false,
            has_parking_brake: false,
            parking_brake: false,
            has_driving_status: false,
            driving_status: 0,
            touches: 0,
            last_touch_x: 0,
            last_touch_y: 0,
            last_button: 0,
            rotary_delta: 0,
            head_unit: [0; 32],
            car_model: [0; 32],
            last_error: [0; 64],
        }
    }
}

#[derive(Clone, Copy)]
struct VideoMode {
    width: u32,
    height: u32,
    fps: u32,
}

#[derive(Default)]
struct VideoState {
    channel: u8,
    configs: Vec<VideoMode>,
    config_idx: u32,
    max_unacked: u32,
    unacked: u32,
    setup: bool,
    focused: bool,
    started: bool,
    sent_config: Vec<u8>,
}

struct InputChan {
    channel: u8,
    keycodes: Vec<u32>,
}

struct SensorChan {
    channel: u8,
    types: Vec<i32>,
}

pub struct FlipperSession<B: CryptoBackend> {
    tls: MiniTls<B>,
    reader: FrameReader,
    partial: Vec<(u8, Vec<u8>)>,
    out: Vec<u8>,
    video: Option<VideoState>,
    inputs: Vec<InputChan>,
    sensors: Option<SensorChan>,
    splash_due: bool,
    snapshot: TelemetrySnapshot,
    shutdown: bool,
}

fn copy_cstr_bytes(dst: &mut [u8], src: &[u8]) {
    dst.fill(0);
    let n = src.len().min(dst.len().saturating_sub(1));
    dst[..n].copy_from_slice(&src[..n]);
}

fn parse_video_config(buf: &[u8]) -> VideoMode {
    let (mut res, mut fps_code, mut mw, mut mh) = (1i32, 0i32, 0u32, 0u32);
    for (f, v) in PbIter::new(buf) {
        if let PbVal::Varint(n) = v {
            match f {
                1 => res = n as i32,
                2 => fps_code = n as i32,
                3 => mw = n as u32,
                4 => mh = n as u32,
                _ => {}
            }
        }
    }
    let idx = (res.max(1) as usize - 1).min(aap_lite::RESOLUTIONS.len() - 1);
    let (w, h) = aap_lite::RESOLUTIONS[idx];
    VideoMode {
        width: w.saturating_sub(mw),
        height: h.saturating_sub(mh),
        fps: if fps_code == FPS_60 { 60 } else { 30 },
    }
}

fn choose_video_config(configs: &[VideoMode], asked: u32) -> u32 {
    if configs.get(asked as usize).is_none_or(|m| m.height <= MAX_VIDEO_HEIGHT) {
        return asked;
    }
    let mut best = None;
    let mut best_px = 0u32;
    for (i, m) in configs.iter().enumerate() {
        if m.height <= MAX_VIDEO_HEIGHT && m.width * m.height >= best_px {
            best_px = m.width * m.height;
            best = Some(i as u32);
        }
    }
    best.unwrap_or(asked)
}

struct ChunkSink<'a, B: CryptoBackend> {
    tls: &'a mut MiniTls<B>,
    out: &'a mut Vec<u8>,
    ch: u8,
    flags: u8,
    total: usize,
    sent: usize,
    chunk: Vec<u8>,
    frame: Vec<u8>,
    err: Option<&'static str>,
}

impl<'a, B: CryptoBackend> ChunkSink<'a, B> {
    fn new(tls: &'a mut MiniTls<B>, out: &'a mut Vec<u8>, ch: u8, flags: u8, total: usize) -> Self {
        let cap = total.min(aap_lite::MAX_FRAME_PAYLOAD);
        Self {
            tls,
            out,
            ch,
            flags,
            total,
            sent: 0,
            chunk: Vec::with_capacity(cap),
            frame: Vec::with_capacity(8 + 5 + 8 + cap + 16),
            err: None,
        }
    }

    fn flush(&mut self, final_chunk: bool) {
        if self.err.is_some() || self.chunk.is_empty() {
            return;
        }
        let first = self.sent == 0;
        self.sent += self.chunk.len();
        let last = final_chunk || self.sent >= self.total;
        let pos = if first { aap_lite::FLAG_FIRST } else { 0 } | if last { aap_lite::FLAG_LAST } else { 0 };
        let hdr_flags = self.flags | pos | aap_lite::FLAG_ENCRYPTED;
        let cipher_len = 5 + 8 + self.chunk.len() + 16;
        self.frame.clear();
        self.frame.push(self.ch);
        self.frame.push(hdr_flags);
        self.frame.extend_from_slice(&(cipher_len as u16).to_be_bytes());
        if hdr_flags & aap_lite::FLAG_BULK == aap_lite::FLAG_FIRST {
            self.frame.extend_from_slice(&(self.total as u32).to_be_bytes());
        }
        match self.tls.encrypt_into(&self.chunk, &mut self.frame) {
            Ok(()) => match self.tls.backend_mut().tx_write(&self.frame) {
                Some(true) => {}
                Some(false) => self.err = Some("usb tx failed"),
                None => self.out.extend_from_slice(&self.frame),
            },
            Err(e) => self.err = Some(e),
        }
        self.chunk.clear();
    }

    fn write_slice(&mut self, mut data: &[u8]) {
        while !data.is_empty() && self.err.is_none() {
            let take = data.len().min(aap_lite::MAX_FRAME_PAYLOAD - self.chunk.len());
            self.chunk.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.chunk.len() >= aap_lite::MAX_FRAME_PAYLOAD {
                self.flush(false);
            }
        }
    }

    fn finish(mut self) -> Result<(), &'static str> {
        self.flush(true);
        match self.err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

impl<B: CryptoBackend> FlipperSession<B> {
    pub fn new(backend: B, cert_pem: &[u8], key_pem: &[u8]) -> Result<Self, &'static str> {
        let certs = parse_cert_chain(cert_pem)?;
        let key = parse_private_key(key_pem)?;
        Ok(Self {
            tls: MiniTls::new(backend, certs, key),
            reader: FrameReader::default(),
            partial: Vec::new(),
            out: Vec::new(),
            video: None,
            inputs: Vec::new(),
            sensors: None,
            splash_due: false,
            snapshot: TelemetrySnapshot::default(),
            shutdown: false,
        })
    }

    pub fn request_keyframe(&mut self) {
        self.splash_due = true;
    }

    pub fn snapshot(&self) -> TelemetrySnapshot {
        self.snapshot
    }

    pub fn is_shutdown(&self) -> bool {
        self.shutdown
    }

    pub fn video_ready(&self) -> bool {
        self.video.as_ref().is_some_and(|v| v.started && v.unacked < v.max_unacked)
    }

    pub fn needs_splash(&self) -> bool {
        self.splash_due && self.video_ready()
    }

    pub fn take_output(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.out)
    }

    pub fn pop_output(&mut self, dst: &mut [u8]) -> usize {
        let n = self.out.len().min(dst.len());
        if n > 0 {
            dst[..n].copy_from_slice(&self.out[..n]);
            self.out.drain(..n);
            if self.out.is_empty() {
                self.out = Vec::new();
            }
        }
        n
    }

    pub fn receive(&mut self, data: &[u8], splash: &[u8], now_us: u64) -> Result<(), &'static str> {
        self.reader.push(data);
        while let Some((ch, flags, payload)) = self.reader.next_frame() {
            let res = self.handle_frame(ch, flags, payload, splash, now_us);
            if let Err(err) = res {
                copy_cstr_bytes(&mut self.snapshot.last_error, err.as_bytes());
                return Err(err);
            }
        }
        Ok(())
    }

    pub fn send_splash(&mut self, splash: &[u8], now_us: u64) -> bool {
        if !self.video_ready() {
            return false;
        }
        #[cfg(not(target_os = "none"))]
        if !splash.is_empty() {
            return self.send_video_unit(splash, now_us);
        }
        let _ = (splash, now_us);
        false
    }

    /// stream a pre-encoded H.264 splash frame from a reader callback without
    /// buffering the entire file in heap RAM (prevents OOM on Flipper Zero).
    #[inline(never)]
    pub fn send_video_stream(
        &mut self,
        cfg: &[u8],
        pic_len: usize,
        read_pic: &mut dyn FnMut(&mut [u8]) -> usize,
        now_us: u64,
    ) -> bool {
        if !self.video_ready() {
            return false;
        }
        let Some(channel) = self.video.as_ref().map(|v| v.channel) else {
            return false;
        };
        // consume the pending request up front so a failed USB write does not spin-loop reopening storage
        self.splash_due = false;
        if !cfg.is_empty() && self.video.as_ref().is_some_and(|v| cfg != v.sent_config.as_slice()) {
            if let Some(v) = self.video.as_mut() {
                v.sent_config = cfg.to_vec();
            }
            if let Err(e) = self.send_msg(channel, 0, aap_lite::AV_MEDIA, cfg, true) {
                copy_cstr_bytes(&mut self.snapshot.last_error, e.as_bytes());
                return false;
            }
        }
        if pic_len == 0 {
            return true;
        }
        let total = 2 + 8 + pic_len;
        let mut sink = ChunkSink::new(&mut self.tls, &mut self.out, channel, 0, total);
        sink.write_slice(&aap_lite::AV_MEDIA_TS.to_be_bytes());
        sink.write_slice(&now_us.to_be_bytes());
        let mut buf = [0u8; 256];
        let mut remaining = pic_len;
        while remaining > 0 && sink.err.is_none() {
            let want = remaining.min(buf.len());
            let got = read_pic(&mut buf[..want]);
            if got == 0 {
                copy_cstr_bytes(&mut self.snapshot.last_error, b"short splash read");
                return false;
            }
            let take = got.min(remaining);
            sink.write_slice(&buf[..take]);
            remaining -= take;
        }
        match sink.finish() {
            Ok(()) => {
                if let Some(v) = self.video.as_mut() {
                    v.unacked += 1;
                }
                self.snapshot.frames_sent = self.snapshot.frames_sent.wrapping_add(1);
                true
            }
            Err(e) => {
                copy_cstr_bytes(&mut self.snapshot.last_error, e.as_bytes());
                false
            }
        }
    }

    #[cfg(not(target_os = "none"))]
    fn send_video_unit(&mut self, unit: &[u8], now_us: u64) -> bool {
        let (cfg, pic) = aap_lite::split_h264_config(unit);
        let mut pos = 0usize;
        self.send_video_stream(
            cfg,
            pic.len(),
            &mut |dst| {
                let n = (pic.len() - pos).min(dst.len());
                dst[..n].copy_from_slice(&pic[pos..pos + n]);
                pos += n;
                n
            },
            now_us,
        )
    }

    #[inline(never)]
    fn send_msg(&mut self, ch: u8, flags: u8, id: u16, body: &[u8], encrypted: bool) -> Result<(), &'static str> {
        let id_bytes = id.to_be_bytes();
        let total = 2 + body.len();
        if !encrypted {
            let mut plain = Vec::with_capacity(total);
            plain.extend_from_slice(&id_bytes);
            plain.extend_from_slice(body);
            encode_frame(ch, flags | aap_lite::FLAG_BULK, total as u32, &plain, &mut self.out);
            return Ok(());
        }
        let mut sink = ChunkSink::new(&mut self.tls, &mut self.out, ch, flags, total);
        sink.write_slice(&id_bytes);
        sink.write_slice(body);
        sink.finish()
    }

    fn handle_frame(
        &mut self,
        ch: u8,
        flags: u8,
        payload: Vec<u8>,
        splash: &[u8],
        now_us: u64,
    ) -> Result<(), &'static str> {
        let encrypted = flags & aap_lite::FLAG_ENCRYPTED != 0;
        let plain_unexpected = encrypted
            && flags & aap_lite::FLAG_BULK == aap_lite::FLAG_BULK
            && payload == aap_lite::MSG_UNEXPECTED.to_be_bytes();
        if encrypted && !plain_unexpected && !(payload.len() >= 5 && (20..=23).contains(&payload[0])) {
            return Err("unencrypted frame");
        }
        let chunk = if encrypted && !plain_unexpected { self.tls.decrypt(&payload)? } else { payload };
        let msg = if flags & aap_lite::FLAG_BULK == aap_lite::FLAG_BULK {
            chunk
        } else {
            if flags & aap_lite::FLAG_FIRST != 0 {
                if let Some(entry) = self.partial.iter_mut().find(|(c, _)| *c == ch) {
                    entry.1 = chunk;
                } else {
                    self.partial.push((ch, chunk));
                }
            } else if let Some(entry) = self.partial.iter_mut().find(|(c, _)| *c == ch) {
                entry.1.extend_from_slice(&chunk);
            } else {
                return Err("bad continuation");
            }
            if flags & aap_lite::FLAG_LAST == 0 {
                return Ok(());
            }
            let pos = self.partial.iter().position(|(c, _)| *c == ch).ok_or("missing partial")?;
            self.partial.swap_remove(pos).1
        };
        if msg.len() < 2 {
            return Err("short msg");
        }
        let id = u16::from_be_bytes([msg[0], msg[1]]);
        let body = &msg[2..];
        if id == aap_lite::MSG_UNEXPECTED {
            return Ok(());
        }
        self.snapshot.rx_events = self.snapshot.rx_events.wrapping_add(1);
        if ch == aap_lite::CONTROL_CHANNEL || flags & aap_lite::FLAG_CONTROL != 0 {
            self.on_control(ch, id, body)
        } else if self.video.as_ref().is_some_and(|v| v.channel == ch) {
            self.on_video(id, body, splash, now_us)
        } else if self.sensors.as_ref().is_some_and(|s| s.channel == ch) {
            if id == aap_lite::SENSOR_EVENT {
                self.parse_sensor_event(body);
            }
            Ok(())
        } else if self.inputs.iter().any(|i| i.channel == ch) {
            if id == aap_lite::INPUT_EVENT {
                self.parse_input_event(body);
            }
            Ok(())
        } else {
            Ok(())
        }
    }

    fn on_control(&mut self, ch: u8, id: u16, body: &[u8]) -> Result<(), &'static str> {
        match id {
            aap_lite::MSG_VERSION_REQ => {
                // if this session already consumed its cert/key during an earlier TLS handshake,
                // tell the host app to recreate FlipperSession with fresh certs; otherwise reply now.
                if self.snapshot.authenticated {
                    return Err("session reset");
                }
                self.send_msg(aap_lite::CONTROL_CHANNEL, 0, aap_lite::MSG_VERSION_RESP, &[0, 1, 0, 5, 0, 0], false)
            }
            aap_lite::MSG_SSL_HANDSHAKE => {
                let reply = self.tls.handshake(body).inspect_err(|&e| {
                    if e == crate::tls12::ERR_TLS_CERT_ALERT {
                        self.snapshot.rejected = true;
                    }
                })?;
                if !reply.is_empty() {
                    self.send_msg(aap_lite::CONTROL_CHANNEL, 0, aap_lite::MSG_SSL_HANDSHAKE, &reply, false)?;
                }
                Ok(())
            }
            aap_lite::MSG_AUTH_COMPLETE => {
                let mut status = 0i32;
                for (f, v) in PbIter::new(body) {
                    if f == 1 {
                        if let PbVal::Varint(n) = v {
                            status = n as i32;
                        }
                    }
                }
                if status < 0 {
                    self.snapshot.rejected = true;
                    return Err("auth rejected");
                }
                self.snapshot.authenticated = true;
                let mut req = Vec::with_capacity(24);
                pb_bytes(&mut req, 4, b"behead");
                pb_bytes(&mut req, 5, b"khimaros");
                self.send_msg(aap_lite::CONTROL_CHANNEL, 0, aap_lite::MSG_DISCOVERY_REQ, &req, true)
            }
            aap_lite::MSG_DISCOVERY_RESP => self.on_discovery(body),
            aap_lite::MSG_CH_OPEN_RESP => self.on_channel_open(ch, body),
            aap_lite::MSG_PING_REQ => self.send_msg(aap_lite::CONTROL_CHANNEL, 0, aap_lite::MSG_PING_RESP, body, true),
            aap_lite::MSG_SHUTDOWN_REQ => {
                self.shutdown = true;
                self.send_msg(aap_lite::CONTROL_CHANNEL, 0, aap_lite::MSG_SHUTDOWN_RESP, &[], true)
            }
            _ => Ok(()),
        }
    }

    fn on_discovery(&mut self, body: &[u8]) -> Result<(), &'static str> {
        for (f, v) in PbIter::new(body) {
            match (f, v) {
                (2, PbVal::Bytes(b)) => copy_cstr_bytes(&mut self.snapshot.head_unit, b),
                (3, PbVal::Bytes(b)) => copy_cstr_bytes(&mut self.snapshot.car_model, b),
                (1, PbVal::Bytes(desc)) => self.register_channel(desc)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn register_channel(&mut self, desc: &[u8]) -> Result<(), &'static str> {
        let mut ch = 0u8;
        let (mut sensor_b, mut av_b, mut input_b) = (None, None, None);
        for (f, v) in PbIter::new(desc) {
            match (f, v) {
                (1, PbVal::Varint(n)) => ch = n as u8,
                (2, PbVal::Bytes(b)) => sensor_b = Some(b),
                (3, PbVal::Bytes(b)) => av_b = Some(b),
                (4, PbVal::Bytes(b)) => input_b = Some(b),
                _ => {}
            }
        }
        let mut opened = false;
        if let Some(av) = av_b {
            let mut stream_type = None;
            let mut vcfgs = Vec::new();
            for (f, v) in PbIter::new(av) {
                match (f, v) {
                    (1, PbVal::Varint(n)) => stream_type = Some(n as i32),
                    (4, PbVal::Bytes(b)) => vcfgs.push(parse_video_config(b)),
                    _ => {}
                }
            }
            let is_video = stream_type == Some(aap_lite::STREAM_VIDEO) || (stream_type.is_none() && !vcfgs.is_empty());
            if is_video && self.video.is_none() {
                self.video = Some(VideoState { channel: ch, configs: vcfgs, ..VideoState::default() });
                opened = true;
            }
        } else if let Some(inp) = input_b {
            let mut keys = Vec::new();
            for (f, v) in PbIter::new(inp) {
                if f == 1 {
                    match v {
                        PbVal::Varint(n) => keys.push(n as u32),
                        PbVal::Bytes(mut packed) => {
                            while let Some((n, used)) = aap_lite::read_varint(packed) {
                                keys.push(n as u32);
                                packed = &packed[used..];
                            }
                        }
                        PbVal::Skip => {}
                    }
                }
            }
            self.inputs.push(InputChan { channel: ch, keycodes: keys });
            opened = true;
        } else if let Some(sens) = sensor_b {
            if self.sensors.is_none() {
                let mut types = Vec::new();
                for (f, v) in PbIter::new(sens) {
                    if f == 1 {
                        if let PbVal::Bytes(sb) = v {
                            for (sf, sv) in PbIter::new(sb) {
                                if sf == 1 {
                                    if let PbVal::Varint(st) = sv {
                                        let t = st as i32;
                                        if aap_lite::SENSOR_TYPES.contains(&t) {
                                            types.push(t);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                self.sensors = Some(SensorChan { channel: ch, types });
                opened = true;
            }
        }
        if opened {
            let mut req = Vec::with_capacity(8);
            pb_i32(&mut req, 1, 0);
            pb_i32(&mut req, 2, i32::from(ch));
            self.send_msg(ch, aap_lite::FLAG_CONTROL, aap_lite::MSG_CH_OPEN_REQ, &req, true)?;
        }
        Ok(())
    }

    fn on_channel_open(&mut self, ch: u8, body: &[u8]) -> Result<(), &'static str> {
        let mut status = -1i32;
        for (f, v) in PbIter::new(body) {
            if f == 1 {
                if let PbVal::Varint(n) = v {
                    status = n as i32;
                }
            }
        }
        if status != 0 {
            return Err("ch open refused");
        }
        if self.video.as_ref().is_some_and(|v| v.channel == ch) {
            let mut req = Vec::with_capacity(4);
            pb_varint(&mut req, 1, aap_lite::CODEC_H264_BP);
            self.send_msg(ch, 0, aap_lite::AV_SETUP_REQ, &req, true)
        } else if let Some(keys) = self.inputs.iter().find(|i| i.channel == ch).map(|i| i.keycodes.clone()) {
            let mut req = Vec::new();
            for k in keys {
                pb_i32(&mut req, 1, k as i32);
            }
            self.send_msg(ch, 0, aap_lite::INPUT_BIND_REQ, &req, true)
        } else if let Some(types) = self.sensors.as_ref().filter(|s| s.channel == ch).map(|s| s.types.clone()) {
            for t in types {
                let mut req = Vec::with_capacity(8);
                pb_i32(&mut req, 1, t);
                pb_varint(&mut req, 2, 0);
                self.send_msg(ch, 0, aap_lite::SENSOR_START_REQ, &req, true)?;
            }
            Ok(())
        } else {
            Ok(())
        }
    }

    fn on_video(&mut self, id: u16, body: &[u8], splash: &[u8], now_us: u64) -> Result<(), &'static str> {
        let v = self.video.as_mut().ok_or("no video")?;
        let ch = v.channel;
        match id {
            aap_lite::AV_SETUP_RESP => {
                let (mut status, mut max_unacked, mut cfg) = (0i32, 1u32, None);
                for (f, val) in PbIter::new(body) {
                    if let PbVal::Varint(n) = val {
                        match f {
                            1 => status = n as i32,
                            2 => max_unacked = (n as u32).max(1),
                            3 if cfg.is_none() => cfg = Some(n as u32),
                            _ => {}
                        }
                    }
                }
                if status != aap_lite::SETUP_STATUS_OK {
                    return Err("video setup fail");
                }
                v.max_unacked = max_unacked;
                v.config_idx = cfg.unwrap_or(0);
                v.setup = true;
                if !v.focused {
                    let mut req = Vec::with_capacity(4);
                    pb_i32(&mut req, 2, aap_lite::VIDEO_FOCUSED);
                    self.send_msg(ch, 0, aap_lite::AV_FOCUS_REQ, &req, true)?;
                }
            }
            aap_lite::AV_FOCUS_IND => {
                let mut mode = 0i32;
                for (f, val) in PbIter::new(body) {
                    if f == 1 {
                        if let PbVal::Varint(n) = val {
                            mode = n as i32;
                        }
                    }
                }
                v.focused = mode == aap_lite::VIDEO_FOCUSED;
            }
            aap_lite::AV_MEDIA_ACK => {
                let mut count = 1u32;
                for (f, val) in PbIter::new(body) {
                    if f == 2 {
                        if let PbVal::Varint(n) = val {
                            count = n as u32;
                        }
                    }
                }
                v.unacked = v.unacked.saturating_sub(count);
                return Ok(());
            }
            _ => return Ok(()),
        }
        self.sync_video(splash, now_us)
    }

    fn sync_video(&mut self, splash: &[u8], now_us: u64) -> Result<(), &'static str> {
        let v = self.video.as_mut().ok_or("no video")?;
        let want = v.setup && v.focused;
        if want == v.started {
            return Ok(());
        }
        v.started = want;
        v.unacked = 0;
        let ch = v.channel;
        if !want {
            self.snapshot.video_started = false;
            return self.send_msg(ch, 0, aap_lite::AV_STOP_IND, &[], true);
        }
        v.sent_config.clear();
        let chosen = choose_video_config(&v.configs, v.config_idx);
        v.config_idx = chosen;
        let mode = v.configs.get(chosen as usize).copied().unwrap_or(VideoMode { width: 800, height: 480, fps: 30 });
        self.snapshot.video_started = true;
        self.snapshot.video_width = mode.width;
        self.snapshot.video_height = mode.height;
        self.snapshot.video_fps = mode.fps;
        let mut start = Vec::with_capacity(8);
        pb_i32(&mut start, 1, 0);
        pb_varint(&mut start, 2, u64::from(chosen));
        self.send_msg(ch, 0, aap_lite::AV_START_IND, &start, true)?;
        self.splash_due = true;
        let _ = self.send_splash(splash, now_us);
        Ok(())
    }

    fn parse_sensor_event(&mut self, body: &[u8]) {
        for (f, v) in PbIter::new(body) {
            let PbVal::Bytes(sub) = v else { continue };
            match f {
                1 => self.parse_location(sub),
                2 => {
                    for (sf, sv) in PbIter::new(sub) {
                        if sf == 1 {
                            if let PbVal::Varint(n) = sv {
                                self.snapshot.has_compass = true;
                                self.snapshot.compass_bearing_e6 = n as i32;
                            }
                        }
                    }
                }
                3 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_speed = true;
                        self.snapshot.speed_m_s_e3 = n as i32;
                    }
                }
                4 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_rpm = true;
                        self.snapshot.rpm = n as i32;
                    }
                }
                5 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_odometer = true;
                        self.snapshot.odometer_total = n as i32;
                    }
                }
                6 => {
                    self.snapshot.has_fuel = true;
                    for (sf, sv) in PbIter::new(sub) {
                        if let PbVal::Varint(n) = sv {
                            match sf {
                                1 => self.snapshot.fuel_level = n as i32,
                                2 => self.snapshot.fuel_range = n as i32,
                                3 => self.snapshot.fuel_low = n != 0,
                                _ => {}
                            }
                        }
                    }
                }
                7 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_parking_brake = true;
                        self.snapshot.parking_brake = n != 0;
                    }
                }
                8 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_gear = true;
                        self.snapshot.gear = n as i32;
                    }
                }
                10 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_night_mode = true;
                        self.snapshot.night_mode = n != 0;
                    }
                }
                13 => {
                    if let Some(n) = first_varint(sub, 1) {
                        self.snapshot.has_driving_status = true;
                        self.snapshot.driving_status = n as i32;
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_location(&mut self, sub: &[u8]) {
        let (mut has_lat, mut has_lon) = (false, false);
        let (mut lat, mut lon) = (0i32, 0i32);
        for (sf, sv) in PbIter::new(sub) {
            if let PbVal::Varint(n) = sv {
                match sf {
                    2 => {
                        has_lat = true;
                        lat = n as i32;
                    }
                    3 => {
                        has_lon = true;
                        lon = n as i32;
                    }
                    4 => self.snapshot.accuracy_e3 = n as u32,
                    5 => self.snapshot.altitude_e2 = n as i32,
                    6 => self.snapshot.gps_speed_e3 = n as i32,
                    7 => self.snapshot.bearing_e6 = n as i32,
                    _ => {}
                }
            }
        }
        if has_lat && has_lon {
            self.snapshot.has_location = true;
            self.snapshot.lat_e7 = lat;
            self.snapshot.lon_e7 = lon;
        }
    }

    fn parse_input_event(&mut self, body: &[u8]) {
        for (f, v) in PbIter::new(body) {
            let PbVal::Bytes(sub) = v else { continue };
            match f {
                3 | 7 => {
                    let mut action = -1i32;
                    let mut first_pt = None;
                    for (tf, tv) in PbIter::new(sub) {
                        match (tf, tv) {
                            (1, PbVal::Bytes(pt)) if first_pt.is_none() => {
                                if let (Some(x), Some(y)) = (first_varint(pt, 1), first_varint(pt, 2)) {
                                    first_pt = Some((x as u32, y as u32));
                                }
                            }
                            (3, PbVal::Varint(n)) => action = n as i32,
                            _ => {}
                        }
                    }
                    if action == TOUCH_DOWN || action == TOUCH_POINTER_DOWN {
                        self.snapshot.touches = self.snapshot.touches.wrapping_add(1);
                    }
                    if let Some((x, y)) = first_pt {
                        self.snapshot.last_touch_x = x;
                        self.snapshot.last_touch_y = y;
                    }
                }
                4 => {
                    for (bf, bv) in PbIter::new(sub) {
                        if bf == 1 {
                            if let PbVal::Bytes(ev) = bv {
                                let pressed = first_varint(ev, 2).is_none_or(|p| p != 0);
                                if let Some(code) = first_varint(ev, 1) {
                                    if pressed || self.snapshot.last_button == 0 {
                                        self.snapshot.last_button = code as u32;
                                    }
                                }
                            }
                        }
                    }
                }
                5 => {
                    for (af, av) in PbIter::new(sub) {
                        if af == 1 {
                            if let PbVal::Bytes(ev) = av {
                                if let Some(code) = first_varint(ev, 1) {
                                    self.snapshot.last_button = code as u32;
                                }
                                if let Some(val) = first_varint(ev, 2) {
                                    self.snapshot.rotary_delta = val as i32;
                                }
                            }
                        }
                    }
                }
                6 => {
                    for (rf, rv) in PbIter::new(sub) {
                        if rf == 1 {
                            if let PbVal::Bytes(ev) = rv {
                                if let Some(code) = first_varint(ev, 1) {
                                    if self.snapshot.last_button == 0 {
                                        self.snapshot.last_button = code as u32;
                                    }
                                }
                                if let Some(d) = first_varint(ev, 2) {
                                    let delta = d as i32;
                                    self.snapshot.rotary_delta = self.snapshot.rotary_delta.saturating_add(delta);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn first_varint(buf: &[u8], target: u32) -> Option<u64> {
    for (f, v) in PbIter::new(buf) {
        if f == target {
            if let PbVal::Varint(n) = v {
                return Some(n);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KeyKind;
    use crate::pem::ParsedKey;

    struct DummyBackend;
    impl CryptoBackend for DummyBackend {
        fn random(&mut self, _: &mut [u8]) -> Result<(), &'static str> {
            Ok(())
        }
        fn ecdhe_p256_gen(&mut self) -> Result<([u8; 32], [u8; 65]), &'static str> {
            Ok(([0; 32], [0; 65]))
        }
        fn ecdhe_p256_shared(&mut self, _: &[u8; 32], _: &[u8; 65]) -> Result<[u8; 32], &'static str> {
            Ok([0; 32])
        }
        fn sign_sha256(&mut self, _: KeyKind, _: &[u8], _: &[u8; 32]) -> Result<Vec<u8>, &'static str> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn sensor_event_in_splash_mode_does_not_retrigger_splash_stream() {
        let mut s = FlipperSession {
            tls: MiniTls::new(DummyBackend, Vec::new(), ParsedKey { kind: KeyKind::EcdsaP256, key_bytes: Vec::new() }),
            reader: FrameReader::default(),
            partial: Vec::new(),
            out: Vec::new(),
            video: Some(VideoState { channel: 3, max_unacked: 1, started: true, ..VideoState::default() }),
            inputs: Vec::new(),
            sensors: None,
            splash_due: false,
            snapshot: TelemetrySnapshot::default(),
            shutdown: false,
        };
        assert!(!s.needs_splash());
        // SensorEvent { speed (field 3) { speed (field 1) = 29057 } }
        let mut spd = Vec::new();
        pb_i32(&mut spd, 1, 29057);
        let mut ev = Vec::new();
        pb_bytes(&mut ev, 3, &spd);
        s.parse_sensor_event(&ev);
        assert!(s.snapshot.has_speed);
        assert_eq!(s.snapshot.speed_m_s_e3, 29057);
        assert!(!s.needs_splash(), "static SPLASH mode must not re-stream splash.h264 on sensor updates");
    }

    #[test]
    fn tls_certificate_alert_marks_session_rejected_for_cert_rotation() {
        for alert_code in [42u8, 45u8, 48u8] {
            let mut s = FlipperSession {
                tls: MiniTls::new(DummyBackend, Vec::new(), ParsedKey { kind: KeyKind::Rsa, key_bytes: Vec::new() }),
                reader: FrameReader::default(),
                partial: Vec::new(),
                out: Vec::new(),
                video: None,
                inputs: Vec::new(),
                sensors: None,
                splash_due: false,
                snapshot: TelemetrySnapshot::default(),
                shutdown: false,
            };
            // TLS 1.2 fatal alert record (type=21, ver=3.3, len=2, level=2, desc=alert_code)
            let tls_alert = [21u8, 3, 3, 0, 2, 2, alert_code];
            let res = s.on_control(aap_lite::CONTROL_CHANNEL, aap_lite::MSG_SSL_HANDSHAKE, &tls_alert);
            assert!(res.is_err(), "TLS cert alert {alert_code} must fail handshake");
            assert!(
                s.snapshot.rejected,
                "TLS cert alert {alert_code} must mark snapshot.rejected so Flipper rotates to the next certificate"
            );
        }
    }

    #[test]
    fn packed_supported_keycodes_and_all_input_events_are_parsed() {
        let mut s = FlipperSession {
            tls: MiniTls::new(DummyBackend, Vec::new(), ParsedKey { kind: KeyKind::Rsa, key_bytes: Vec::new() }),
            reader: FrameReader::default(),
            partial: Vec::new(),
            out: Vec::new(),
            video: None,
            inputs: Vec::new(),
            sensors: None,
            splash_due: false,
            snapshot: TelemetrySnapshot::default(),
            shutdown: false,
        };
        // InputChannel { supported_keycodes = packed [3, 4, 19, 65536] }
        let mut packed = Vec::new();
        for k in [3u64, 4, 19, 65536] {
            aap_lite::pb_write_varint(&mut packed, k);
        }
        let mut inp = Vec::new();
        pb_bytes(&mut inp, 1, &packed);
        let mut desc = Vec::new();
        pb_varint(&mut desc, 1, 4); // channel 4
        pb_bytes(&mut desc, 4, &inp);
        // register_channel sends CH_OPEN_REQ (which fails only because TLS isn't ready; inputs is populated first)
        let _ = s.register_channel(&desc);
        assert_eq!(s.inputs.len(), 1);
        assert_eq!(s.inputs[0].keycodes, alloc::vec![3, 4, 19, 65536]);

        // touchpad_event (tag 7, e.g. Sprinter steering wheel touchpad) increments touches
        let mut pt = Vec::new();
        pb_varint(&mut pt, 1, 120);
        pb_varint(&mut pt, 2, 80);
        let mut te = Vec::new();
        pb_bytes(&mut te, 1, &pt);
        pb_i32(&mut te, 3, TOUCH_DOWN);
        let mut ev = Vec::new();
        pb_bytes(&mut ev, 7, &te);
        s.parse_input_event(&ev);
        assert_eq!(s.snapshot.touches, 1);
        assert_eq!((s.snapshot.last_touch_x, s.snapshot.last_touch_y), (120, 80));

        // absolute_event (tag 5) updates last_button and rotary_delta
        let mut ae_item = Vec::new();
        pb_varint(&mut ae_item, 1, 87);
        pb_i32(&mut ae_item, 2, 5);
        let mut ae = Vec::new();
        pb_bytes(&mut ae, 1, &ae_item);
        let mut ev2 = Vec::new();
        pb_bytes(&mut ev2, 5, &ae);
        s.parse_input_event(&ev2);
        assert_eq!(s.snapshot.last_button, 87);
        assert_eq!(s.snapshot.rotary_delta, 5);
    }
}
