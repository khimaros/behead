//! no_std car telemetry dashboard renderer and drawing surface shared across
//! behead-launcher (Linux / ESP32-P4) and Flipper Zero's tile H.264 encoder.

#![no_std]

pub mod font;

pub use font::{glyph, glyph_byte, ADVANCE, HEIGHT as GLYPH_HEIGHT, WIDTH as GLYPH_WIDTH};

pub const BACKGROUND: [u8; 3] = [9, 9, 11];
pub const PANEL: [u8; 3] = [18, 18, 21];
pub const CONTROL: [u8; 3] = [35, 35, 41];
pub const ACCENT: [u8; 3] = [59, 130, 246];
pub const TEXT: [u8; 3] = [236, 236, 238];
pub const MUTED: [u8; 3] = [139, 139, 146];
pub const OK: [u8; 3] = [74, 222, 128];
pub const WARN: [u8; 3] = [251, 146, 60];

const UNITS: u32 = 160;
const BAR: u32 = 16;
const BUTTON_WIDTH: u32 = 44;
const PAD: u32 = 4;
const GRID_COLS: u32 = 50;
const BODY_ROWS: u32 = 27;
const RPM_BAR_COLS: u32 = 46;
const MAX_RPM: i32 = 7000;
const REDLINE_RPM: i32 = 5500;

/// drawing target in rgb, implemented by full-frame buffers (Canvas / Packed)
/// and by Flipper Zero's 16x16 clipped stack tile encoder.
pub trait Surface {
    fn size(&self) -> (u32, u32);

    fn fill(&mut self, colour: [u8; 3]);

    /// filled rectangle clipped to the surface
    fn rect(&mut self, x: i64, y: i64, width: u32, height: u32, colour: [u8; 3]);

    /// coalesce each glyph row's lit bits into horizontal spans so full-frame
    /// targets stay fast on ESP32-P4 and tile targets clip cleanly
    fn text(&mut self, x: i64, y: i64, scale: u32, colour: [u8; 3], text: &str) {
        for (index, c) in text.chars().enumerate() {
            let left = x + (index as u32 * ADVANCE * scale) as i64;
            for (row, &bits) in font::glyph(c).iter().enumerate() {
                let set = |column: u32| column < GLYPH_WIDTH && bits & (1 << (GLYPH_WIDTH - 1 - column)) != 0;
                let mut column = 0;
                while column < GLYPH_WIDTH {
                    let start = column;
                    while set(column) {
                        column += 1;
                    }
                    if column > start {
                        let (px, py) = (left + (start * scale) as i64, y + (row as u32 * scale) as i64);
                        self.rect(px, py, (column - start) * scale, scale, colour);
                    }
                    column += 1;
                }
            }
        }
    }
}

/// car telemetry snapshot rendered by the shared DASH screen
#[derive(Clone, Copy, Default, Debug, Hash, PartialEq, Eq)]
pub struct DashData {
    pub live: bool,
    pub speed_m_s_e3: Option<i32>,
    pub rpm: Option<i32>,
    pub gear: Option<i32>,
    pub fuel_level: Option<i32>,
    pub fuel_range: Option<i32>,
    pub fuel_low: bool,
    pub night_mode: Option<bool>,
    pub parking_brake: Option<bool>,
    pub location_e7: Option<(i32, i32)>,
    pub altitude_e2: Option<i32>,
    pub bearing_e6: Option<i32>,
}

impl DashData {
    /// update telemetry from one line formatted by `aap::sensors::lines`.
    /// returns true when any field changed.
    pub fn apply_line(&mut self, line: &str) -> bool {
        let before = *self;
        let mut it = line.split_whitespace();
        let Some(kind) = it.next() else {
            return false;
        };
        match kind {
            "speed" => {
                if let Some(v) = it.next().and_then(|s| parse_scaled(s, 3)) {
                    self.speed_m_s_e3 = Some(v);
                }
            }
            "rpm" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.rpm = Some(v);
                }
            }
            "gear" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.gear = Some(v);
                }
            }
            "fuel" => {
                if let Some(lvl) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.fuel_level = Some(lvl);
                }
                if let Some(rng) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.fuel_range = Some(rng);
                }
                if let Some(low) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.fuel_low = low != 0;
                }
            }
            "night" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.night_mode = Some(v != 0);
                }
            }
            "parking-brake" => {
                if let Some(v) = it.next().and_then(|s| s.parse::<i32>().ok()) {
                    self.parking_brake = Some(v != 0);
                }
            }
            "compass" => {
                if let Some(brg) = it.next().and_then(|s| parse_scaled(s, 6)) {
                    self.bearing_e6 = Some(brg);
                }
            }
            "location" => {
                let lat = it.next().and_then(|s| parse_scaled(s, 7));
                let lon = it.next().and_then(|s| parse_scaled(s, 7));
                let _acc = it.next();
                let alt = it.next().and_then(|s| parse_scaled(s, 2));
                let _spd = it.next();
                let brg = it.next().and_then(|s| parse_scaled(s, 6));
                if let (Some(lat), Some(lon)) = (lat, lon) {
                    self.location_e7 = Some((lat, lon));
                }
                if let Some(alt) = alt {
                    self.altitude_e2 = Some(alt);
                }
                if let Some(brg) = brg {
                    self.bearing_e6 = Some(brg);
                }
            }
            _ => return false,
        }
        self.live = true;
        *self != before
    }
}

/// parse an ascii decimal number into `value * 10^decimals` without floats
fn parse_scaled(s: &str, decimals: u32) -> Option<i32> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || s == "-" {
        return None;
    }
    let (neg, mut idx) = match bytes[0] {
        b'-' => (true, 1),
        b'+' => (false, 1),
        _ => (false, 0),
    };
    if idx >= bytes.len() {
        return None;
    }
    let mut whole: i64 = 0;
    let mut saw_digit = false;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        whole = whole.checked_mul(10)?.checked_add(i64::from(bytes[idx] - b'0'))?;
        saw_digit = true;
        idx += 1;
    }
    let mut frac: i64 = 0;
    let mut frac_digits: u32 = 0;
    if idx < bytes.len() && bytes[idx] == b'.' {
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            saw_digit = true;
            if frac_digits < decimals {
                frac = frac * 10 + i64::from(bytes[idx] - b'0');
                frac_digits += 1;
            }
            idx += 1;
        }
    }
    if !saw_digit || idx != bytes.len() {
        return None;
    }
    let mut scale: i64 = 1;
    for _ in 0..decimals {
        scale *= 10;
    }
    while frac_digits < decimals {
        frac *= 10;
        frac_digits += 1;
    }
    let combined = whole.checked_mul(scale)?.checked_add(frac)?;
    let signed = if neg { -combined } else { combined };
    i32::try_from(signed).ok()
}

/// stack ascii formatter avoiding `core::fmt` overhead on Cortex-M4
struct StrBuf {
    buf: [u8; 40],
    len: usize,
}

impl StrBuf {
    fn new() -> Self {
        Self { buf: [0; 40], len: 0 }
    }

    #[inline(never)]
    fn byte(&mut self, b: u8) {
        if self.len < self.buf.len() {
            // enforce pure ASCII invariant so `as_str` needs no UTF-8 validation table
            self.buf[self.len] = b & 0x7f;
            self.len += 1;
        }
    }

    #[inline(never)]
    fn push(&mut self, s: &str) {
        for b in s.bytes() {
            self.byte(b);
        }
    }

    #[inline(never)]
    fn u32(&mut self, mut v: u32) {
        if v == 0 {
            self.byte(b'0');
            return;
        }
        let mut tmp = [0u8; 10];
        let mut n = 0usize;
        while v > 0 && n < tmp.len() {
            tmp[n] = b'0' + (v % 10) as u8;
            v /= 10;
            n += 1;
        }
        while n > 0 {
            n -= 1;
            self.byte(tmp[n]);
        }
    }

    #[inline(never)]
    fn i32(&mut self, mut v: i32) {
        if v < 0 {
            self.byte(b'-');
            v = v.saturating_neg();
        }
        self.u32(v as u32);
    }

    #[inline(never)]
    fn coord(&mut self, tag: &str, e7: i32) {
        let abs = e7.unsigned_abs();
        self.push(tag);
        self.byte(if e7 < 0 { b'-' } else { b'+' });
        self.u32(abs / 10_000_000);
        self.byte(b'.');
        let frac = (abs / 1000) % 10_000;
        let mut div = 1000u32;
        while div > 0 {
            self.byte(b'0' + ((frac / div) % 10) as u8);
            div /= 10;
        }
    }

    fn as_str(&self) -> &str {
        // SAFETY: `byte()` masks every stored byte to 7-bit ASCII (< 0x80)
        unsafe { core::str::from_utf8_unchecked(&self.buf[..self.len]) }
    }

    #[inline(never)]
    fn flush(&mut self, surface: &mut impl Surface, x: u32, y: u32, scale: u32, colour: [u8; 3]) {
        surface.text(x as i64, y as i64, scale, colour, self.as_str());
        self.len = 0;
    }
}

fn gear_str(gear: i32) -> &'static str {
    match gear {
        0 => "N",
        1 => "1",
        2 => "2",
        3 => "3",
        4 => "4",
        5 => "5",
        6 => "6",
        7 => "7",
        8 => "8",
        100 => "D",
        101 => "P",
        102 => "R",
        _ => "-",
    }
}

fn cardinal(deg: i32) -> &'static str {
    const NAMES: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    NAMES[((deg.rem_euclid(360) + 22) / 45) as usize % 8]
}

struct Grid {
    w: u32,
    header_h: u32,
    body_h: u32,
    scale: u32,
    lbl: u32,
    big: u32,
    gear: u32,
}

impl Grid {
    fn new(w: u32, h: u32) -> Self {
        let scale = (h / UNITS).max(1);
        let header_h = BAR * scale;
        Self {
            w,
            header_h,
            body_h: h.saturating_sub(header_h),
            scale,
            lbl: ((scale * 2) / 3).max(1),
            big: ((scale * 4) / 3).max(1),
            gear: ((scale * 4) / 3).max(1),
        }
    }

    fn x(&self, col: u32) -> u32 {
        (self.w * col) / GRID_COLS
    }

    fn y(&self, row: u32) -> u32 {
        self.header_h + (self.body_h * row) / BODY_ROWS
    }

    #[inline(never)]
    fn panel(&self, surface: &mut impl Surface, c0: u32, r0: u32, c1: u32, r1: u32, colour: [u8; 3]) {
        let (x0, y0) = (self.x(c0), self.y(r0));
        surface.rect(x0 as i64, y0 as i64, self.x(c1).saturating_sub(x0), self.y(r1).saturating_sub(y0), colour);
    }

    fn center_y(top: u32, height: u32, scale: u32) -> u32 {
        top + height.saturating_sub(GLYPH_HEIGHT * scale) / 2
    }
}

fn draw_header(surface: &mut impl Surface, g: &Grid, data: &DashData, standalone: bool) {
    surface.rect(0, 0, g.w, g.header_h, PANEL);
    // keep header text inside the middle macroblock row at 800x480 so top/bottom rows stay solid
    let hscale = if standalone { g.lbl } else { g.scale };
    let ty = Grid::center_y(0, g.header_h, hscale);
    if standalone {
        surface.text(g.x(1) as i64, ty as i64, hscale, TEXT, "BEHEAD");
        let dash_w = 4 * ADVANCE * hscale;
        surface.text((g.w.saturating_sub(dash_w) / 2) as i64, ty as i64, hscale, MUTED, "DASH");
    } else {
        let left = (BUTTON_WIDTH + PAD) * g.scale;
        surface.text(left as i64, ty as i64, hscale, TEXT, "DASH");
    }
    let (badge, colour) = if data.live { ("LIVE", OK) } else { ("LINK", MUTED) };
    let bw = badge.len() as u32 * ADVANCE * hscale;
    let bx = g.w.saturating_sub(bw + PAD * g.scale);
    surface.text(bx as i64, ty as i64, hscale, colour, badge);
}

fn draw_speed_card(surface: &mut impl Surface, g: &Grid, data: &DashData, buf: &mut StrBuf) {
    g.panel(surface, 1, 1, 29, 13, PANEL);
    surface.text(g.x(2) as i64, g.y(2) as i64, g.lbl, MUTED, "SPEED");
    if let Some(ms_e3) = data.speed_m_s_e3 {
        buf.i32((ms_e3 * 36) / 10_000);
        buf.flush(surface, g.x(2), g.y(4), g.big, TEXT);
        surface.text(g.x(11) as i64, g.y(5) as i64, g.lbl, MUTED, "KMH");
        buf.i32((ms_e3 * 2237) / 1_000_000);
        buf.push(" MPH");
        buf.flush(surface, g.x(2), g.y(10), g.lbl, MUTED);
    } else {
        surface.text(g.x(2) as i64, g.y(4) as i64, g.big, MUTED, "--");
        surface.text(g.x(2) as i64, g.y(10) as i64, g.lbl, MUTED, "WAIT CAR");
    }
}

fn draw_status_card(surface: &mut impl Surface, g: &Grid, data: &DashData, buf: &mut StrBuf) {
    g.panel(surface, 30, 1, 49, 13, PANEL);
    surface.text(g.x(31) as i64, g.y(2) as i64, g.lbl, MUTED, "GEAR");
    let badge_col = if data.gear.is_some() { ACCENT } else { CONTROL };
    g.panel(surface, 31, 4, 36, 8, badge_col);
    let gear = data.gear.map_or("-", gear_str);
    let (bx, by) = (g.x(31), g.y(4));
    let (bw, bh) = (g.x(36).saturating_sub(bx), g.y(8).saturating_sub(by));
    let gx = bx + bw.saturating_sub(GLYPH_WIDTH * g.gear) / 2;
    let gy = Grid::center_y(by, bh, g.gear);
    surface.text(gx as i64, gy as i64, g.gear, TEXT, gear);

    let (light, lcol) = match data.night_mode {
        Some(true) => ("NIGHT", TEXT),
        Some(false) => ("DAY", TEXT),
        None => ("--", MUTED),
    };
    surface.text(g.x(38) as i64, g.y(4) as i64, g.lbl, lcol, light);

    let (brk, bcol) = match data.parking_brake {
        Some(true) => ("BRK ON", WARN),
        Some(false) => ("BRK OFF", OK),
        None => ("BRK --", MUTED),
    };
    surface.text(g.x(38) as i64, g.y(6) as i64, g.lbl, bcol, brk);

    if let Some(level) = data.fuel_level {
        buf.push("FUEL ");
        buf.i32(level);
        buf.byte(b'%');
        if let Some(range) = data.fuel_range {
            buf.push(" RNG ");
            buf.i32(range);
        }
        buf.flush(surface, g.x(31), g.y(10), g.lbl, if data.fuel_low { WARN } else { TEXT });
    } else {
        surface.text(g.x(31) as i64, g.y(10) as i64, g.lbl, MUTED, "FUEL --");
    }
}

fn draw_rpm_card(surface: &mut impl Surface, g: &Grid, data: &DashData, buf: &mut StrBuf) {
    g.panel(surface, 1, 14, 49, 20, PANEL);
    buf.push("RPM ");
    let rcol = if let Some(rpm) = data.rpm {
        buf.i32(rpm);
        TEXT
    } else {
        buf.push("--");
        MUTED
    };
    buf.flush(surface, g.x(2), g.y(15), g.lbl, rcol);
    g.panel(surface, 2, 17, 48, 19, CONTROL);
    if let Some(rpm) = data.rpm {
        let cols = ((rpm.clamp(0, MAX_RPM) as u32) * RPM_BAR_COLS) / MAX_RPM as u32;
        if cols > 0 {
            let fill = if rpm >= REDLINE_RPM { WARN } else { ACCENT };
            g.panel(surface, 2, 17, 2 + cols, 19, fill);
        }
    }
}

fn draw_gps_card(surface: &mut impl Surface, g: &Grid, data: &DashData, buf: &mut StrBuf) {
    g.panel(surface, 1, 21, 49, 26, PANEL);
    surface.text(g.x(2) as i64, g.y(22) as i64, g.lbl, MUTED, "GPS");
    if let Some((lat, lon)) = data.location_e7 {
        buf.coord("LAT ", lat);
        buf.push("  ");
        buf.coord("LON ", lon);
        buf.flush(surface, g.x(2), g.y(24), g.lbl, TEXT);
    } else {
        surface.text(g.x(2) as i64, g.y(24) as i64, g.lbl, MUTED, "WAIT GPS");
    }
    if data.bearing_e6.is_some() || data.altitude_e2.is_some() {
        if let Some(brg) = data.bearing_e6 {
            let deg = (brg / 1_000_000).rem_euclid(360);
            buf.push("HDG ");
            buf.i32(deg);
            buf.byte(b' ');
            buf.push(cardinal(deg));
        }
        if let Some(alt) = data.altitude_e2 {
            if buf.len > 0 {
                buf.push("  ");
            }
            buf.push("ALT ");
            buf.i32(alt / 100);
            buf.byte(b'M');
        }
        buf.flush(surface, g.x(30), g.y(24), g.lbl, TEXT);
    }
}

/// draw the unified OLED car dashboard onto `surface`.
/// `standalone` draws `BEHEAD` in the top-left (Flipper Zero); when false,
/// leaves the top-left slot clear for the launcher's `BACK` button.
pub fn render(surface: &mut impl Surface, data: &DashData, standalone: bool) {
    let (w, h) = surface.size();
    let g = Grid::new(w, h);
    let mut buf = StrBuf::new();
    surface.fill(BACKGROUND);
    draw_header(surface, &g, data, standalone);
    draw_speed_card(surface, &g, data, &mut buf);
    draw_status_card(surface, &g, data, &mut buf);
    draw_rpm_card(surface, &g, data, &mut buf);
    draw_gps_card(surface, &g, data, &mut buf);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountSurface {
        w: u32,
        h: u32,
        rects: u32,
        accent_area: u64,
    }

    impl Surface for CountSurface {
        fn size(&self) -> (u32, u32) {
            (self.w, self.h)
        }
        fn fill(&mut self, _colour: [u8; 3]) {}
        fn rect(&mut self, _x: i64, _y: i64, width: u32, height: u32, colour: [u8; 3]) {
            self.rects += 1;
            if colour == ACCENT {
                self.accent_area += u64::from(width) * u64::from(height);
            }
        }
    }

    #[test]
    fn parses_sensor_lines_into_dash_data() {
        let mut d = DashData::default();
        assert!(d.apply_line("speed 29.057"));
        assert!(d.apply_line("rpm 3600"));
        assert!(d.apply_line("gear 100"));
        assert!(d.apply_line("fuel 72 340 0"));
        assert!(d.apply_line("night 1"));
        assert!(d.apply_line("parking-brake 0"));
        assert!(d.apply_line("location 37.7749 -122.4194 5 15 12.5 90"));
        assert_eq!(d.speed_m_s_e3, Some(29057));
        assert_eq!(d.rpm, Some(3600));
        assert_eq!(d.gear, Some(100));
        assert_eq!((d.fuel_level, d.fuel_range, d.fuel_low), (Some(72), Some(340), false));
        assert_eq!(d.night_mode, Some(true));
        assert_eq!(d.parking_brake, Some(false));
        assert_eq!(d.location_e7, Some((377_749_000, -1_224_194_000)));
        assert_eq!(d.altitude_e2, Some(1500));
        assert_eq!(d.bearing_e6, Some(90_000_000));
        assert!(!d.apply_line("touch down 0 0:10,20"));
    }

    #[test]
    fn renders_at_multiple_resolutions_and_lights_up_accents_with_telemetry() {
        let mut data = DashData::default();
        for (w, h) in [(320, 160), (800, 480), (1280, 720), (1920, 1080)] {
            let mut s = CountSurface { w, h, rects: 0, accent_area: 0 };
            render(&mut s, &data, true);
            assert!(s.rects > 10);
            assert_eq!(s.accent_area, 0);
        }
        data.rpm = Some(3600);
        data.gear = Some(100);
        let mut s = CountSurface { w: 800, h: 480, rects: 0, accent_area: 0 };
        render(&mut s, &data, false);
        assert!(s.accent_area > 12_000, "expected blue RPM + gear accents, got {}", s.accent_area);
    }
}
