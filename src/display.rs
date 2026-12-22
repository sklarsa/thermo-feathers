//! 480×320 TFT UI renderer, 12-hour sparkline history, and touch paging/scrolling logic.
//!
//! Pure `no_std`, zero heap allocation, band-rendered directly into a big-endian RGB565 buffer so
//! the gateway only needs ~60 KB of PSRAM and can stream each horizontal band straight over SPI.
//! Host-tested in `scripts/host-test.sh`.

use core::fmt::{self, Write};

use crate::font_data::{FONT_BODY, FONT_MONO, FONT_TEMP, FONT_TITLE, Font};
use crate::web::{LOW_BATTERY_PCT, MAX_NODES, Nodes, STALE_WAKES, Seen, Settings};

pub const WIDTH: i32 = 480;
pub const HEIGHT: i32 = 320;
/// Band height for streaming SPI updates: 480 × 64 × 2 = 61,440 bytes (~60 KB), 5 bands = 320 px.
pub const BAND_H: i32 = 64;
pub const BAND_BYTES: usize = (WIDTH * BAND_H * 2) as usize;
pub const ROWS_PER_PAGE: usize = 3;

/// 48 buckets × 15 min = 12 hours of trend history per node.
pub const SPARK_BUCKETS: usize = 48;
pub const BUCKET_S: u64 = 900;

const EMPTY_CC: i16 = i16::MIN;

// Palette (Mockup B — deep navy-slate telemetry)
const BG: u16 = rgb(0x0D, 0x11, 0x17);
const TOPBAR_BG: u16 = rgb(0x13, 0x19, 0x22);
const TOPBAR_LINE: u16 = rgb(0x21, 0x29, 0x36);
const CARD_BG: u16 = rgb(0x16, 0x1B, 0x22);
const CARD_BORDER: u16 = rgb(0x26, 0x2E, 0x3B);
const GRID_LINE: u16 = rgb(0x21, 0x26, 0x2D);
const TEXT_HERO: u16 = rgb(0xF0, 0xF6, 0xFC);
const TEXT_PRIMARY: u16 = rgb(0xE6, 0xED, 0xF3);
const TEXT_CLOCK: u16 = rgb(0xC9, 0xD1, 0xD9);
const TEXT_MUTED: u16 = rgb(0x8B, 0x94, 0x9E);
const TEXT_DIM: u16 = rgb(0x6E, 0x76, 0x81);
const BAR_DIM: u16 = rgb(0x2D, 0x33, 0x3B);
const PILL_BG: u16 = rgb(0x1F, 0x26, 0x30);
const PILL_BORDER: u16 = rgb(0x30, 0x36, 0x3D);

const GREEN: u16 = rgb(0x3F, 0xB9, 0x50);
const RED: u16 = rgb(0xF8, 0x51, 0x49);
const BLUE: u16 = rgb(0x58, 0xA6, 0xFF);
const ORANGE: u16 = rgb(0xF0, 0x88, 0x3E);
const GOLD: u16 = rgb(0xE3, 0xB3, 0x41);

const FILL_ORANGE: u16 = rgb(0x2A, 0x1D, 0x14);
const FILL_GOLD: u16 = rgb(0x26, 0x20, 0x13);
const FILL_BLUE: u16 = rgb(0x13, 0x22, 0x34);
const FILL_RED: u16 = rgb(0x2B, 0x16, 0x18);

pub const fn rgb(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xF8) << 8) | ((g as u16 & 0xFC) << 3) | (b as u16 >> 3)
}

/// Blends `fg` over `bg` using a 4-bit alpha (`0..=15`).
#[inline]
fn blend(bg: u16, fg: u16, a: u8) -> u16 {
    if a == 0 {
        return bg;
    }
    if a >= 15 {
        return fg;
    }
    let a = a as u32;
    let inv = 15 - a;
    let br = ((bg >> 11) & 0x1F) as u32;
    let bg_ = ((bg >> 5) & 0x3F) as u32;
    let bb = (bg & 0x1F) as u32;
    let fr = ((fg >> 11) & 0x1F) as u32;
    let fg_ = ((fg >> 5) & 0x3F) as u32;
    let fb = (fg & 0x1F) as u32;
    let r = (br * inv + fr * a + 7) / 15;
    let g = (bg_ * inv + fg_ * a + 7) / 15;
    let b = (bb * inv + fb * a + 7) / 15;
    ((r as u16) << 11) | ((g as u16) << 5) | (b as u16)
}

/// Fixed-capacity stack string so rendering never allocates.
struct Buf<const N: usize> {
    len: usize,
    b: [u8; N],
}

impl<const N: usize> Buf<N> {
    const fn new() -> Self {
        Self { len: 0, b: [0; N] }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let avail = N - self.len;
        if avail == 0 {
            return Ok(());
        }
        let mut take = s.len().min(avail);
        while take > 0 && !s.is_char_boundary(take) {
            take -= 1;
        }
        self.b[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

/// One node's 12-hour sparkline ring buffer (48 × 15-minute buckets, centi-°C).
#[derive(Clone, Copy, Debug)]
struct NodeHistory {
    id: [u8; 6],
    used: bool,
    last_bucket: u64,
    head: u8,
    count: u8,
    temps_cc: [i16; SPARK_BUCKETS],
}

impl NodeHistory {
    const EMPTY: Self = Self {
        id: [0; 6],
        used: false,
        last_bucket: 0,
        head: 0,
        count: 0,
        temps_cc: [EMPTY_CC; SPARK_BUCKETS],
    };

    fn push(&mut self, bucket: u64, cc: i16) {
        if self.count == 0 {
            self.last_bucket = bucket;
            self.head = 0;
            self.count = 1;
            self.temps_cc[0] = cc;
            return;
        }
        if bucket <= self.last_bucket {
            // Same bucket (or clock reset): update the newest sample in place.
            let idx = (self.head as usize + self.count as usize - 1) % SPARK_BUCKETS;
            self.temps_cc[idx] = cc;
            return;
        }
        let diff = bucket - self.last_bucket;
        if diff >= SPARK_BUCKETS as u64 {
            self.last_bucket = bucket;
            self.head = 0;
            self.count = 1;
            self.temps_cc[0] = cc;
            return;
        }
        let advance = diff as usize;
        for step in 1..=advance {
            let val = if step == advance { cc } else { EMPTY_CC };
            if (self.count as usize) < SPARK_BUCKETS {
                let idx = (self.head as usize + self.count as usize) % SPARK_BUCKETS;
                self.temps_cc[idx] = val;
                self.count += 1;
            } else {
                let idx = self.head as usize;
                self.temps_cc[idx] = val;
                self.head = ((self.head as usize + 1) % SPARK_BUCKETS) as u8;
            }
        }
        self.last_bucket = bucket;
    }

    /// Copies valid temperatures in chronological order into `out` (in °F or °C), returning count.
    fn series(&self, fahrenheit: bool, out: &mut [f32; SPARK_BUCKETS]) -> usize {
        let mut n = 0;
        for i in 0..self.count as usize {
            let cc = self.temps_cc[(self.head as usize + i) % SPARK_BUCKETS];
            if cc != EMPTY_CC {
                let c = cc as f32 / 100.0;
                out[n] = if fahrenheit { c * 9.0 / 5.0 + 32.0 } else { c };
                n += 1;
            }
        }
        n
    }
}

/// Per-node 12-hour temperature history kept in gateway RAM (~832 bytes total).
#[derive(Clone, Copy, Debug)]
pub struct History {
    nodes: [NodeHistory; MAX_NODES],
}

impl History {
    pub const EMPTY: Self = Self {
        nodes: [NodeHistory::EMPTY; MAX_NODES],
    };

    /// Records a reading at timestamp `ts_s` seconds (bucketed to 15-minute intervals).
    pub fn record(&mut self, id: [u8; 6], ts_s: u64, temp_c: f32) {
        self.record_bucket(id, ts_s / BUCKET_S, temp_c);
    }

    /// Records a reading directly into a 15-minute `bucket` index.
    pub fn record_bucket(&mut self, id: [u8; 6], bucket: u64, temp_c: f32) {
        if temp_c.is_nan() {
            return;
        }
        let cc = (temp_c * 100.0 + if temp_c < 0.0 { -0.5 } else { 0.5 }) as i16;
        if cc == EMPTY_CC {
            return;
        }
        if let Some(slot) = self.nodes.iter_mut().find(|n| n.used && n.id == id) {
            slot.push(bucket, cc);
            return;
        }
        let idx = self.nodes.iter().position(|n| !n.used).unwrap_or_else(|| {
            (0..MAX_NODES)
                .min_by_key(|&i| self.nodes[i].last_bucket)
                .unwrap_or(0)
        });
        let slot = &mut self.nodes[idx];
        *slot = NodeHistory::EMPTY;
        slot.id = id;
        slot.used = true;
        slot.push(bucket, cc);
    }

    /// Parses one CSV line from QuestDB `/exp`: `bucket,"a1b2c3",23.15` (quotes optional).
    /// Returns `true` if a valid reading was recorded.
    pub fn record_csv_line(&mut self, line: &str) -> bool {
        let line = line.trim();
        let mut parts = line.split(',');
        let (Some(b_str), Some(dev_str), Some(t_str)) = (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let Ok(bucket) = b_str.trim().parse::<u64>() else {
            return false;
        };
        let dev = dev_str.trim().trim_matches('"');
        let Some(id) = crate::web::parse_id(dev) else {
            return false;
        };
        let Ok(temp_c) = t_str.trim().parse::<f32>() else {
            return false;
        };
        self.record_bucket(id, bucket, temp_c);
        true
    }

    /// Replaces `self` with backfilled history `seeded`, re-applying any newer live buckets that
    /// arrived in `self` before the backfill finished.
    pub fn merge_seeded(&mut self, mut seeded: History) {
        for live in &self.nodes {
            if !live.used || live.count == 0 {
                continue;
            }
            let first_bucket = live.last_bucket.saturating_sub(live.count as u64 - 1);
            for i in 0..live.count as usize {
                let cc = live.temps_cc[(live.head as usize + i) % SPARK_BUCKETS];
                if cc != EMPTY_CC {
                    let b = first_bucket + i as u64;
                    let seeded_last = seeded
                        .nodes
                        .iter()
                        .find(|n| n.used && n.id == live.id)
                        .map_or(0, |n| n.last_bucket);
                    if b >= seeded_last {
                        seeded.record_bucket(live.id, b, cc as f32 / 100.0);
                    }
                }
            }
        }
        *self = seeded;
    }

    pub fn series(&self, id: &[u8; 6], fahrenheit: bool, out: &mut [f32; SPARK_BUCKETS]) -> usize {
        self.nodes
            .iter()
            .find(|n| n.used && n.id == *id)
            .map_or(0, |n| n.series(fahrenheit, out))
    }
}

/// Gateway metadata shown in the top bar and footer.
#[derive(Clone, Copy, Debug, Default)]
pub struct StatusBar {
    pub up_s: u64,
    pub channel: u32,
    pub waiting: usize,
    pub last_error: u32,
    pub ip: [u8; 4],
    /// Local wall-clock hour/minute (`0..24`, `0..60`) once SNTP has synced.
    pub clock_hm: Option<(u8, u8)>,
}

/// Interactive UI state: current page + optional zoomed single-room detail view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewState {
    pub page: usize,
    pub detail: Option<[u8; 6]>,
}

/// Result of a touch gesture (swipe or tap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Changed,
}

/// Tracks press/drag/release from raw display coordinates `(0..480, 0..320)` to distinguish vertical
/// scroll swipes from taps.
#[derive(Clone, Copy, Debug, Default)]
pub struct TouchTracker {
    down: bool,
    start_x: i32,
    start_y: i32,
    last_x: i32,
    last_y: i32,
}

const SWIPE_THRESHOLD: i32 = 36;

impl TouchTracker {
    pub const fn new() -> Self {
        Self {
            down: false,
            start_x: 0,
            start_y: 0,
            last_x: 0,
            last_y: 0,
        }
    }

    /// Feeds one touch sample (`Some((x, y))` while pressed, `None` when released).
    pub fn update(
        &mut self,
        sample: Option<(i32, i32)>,
        view: &mut ViewState,
        settings: &Settings,
        nodes: &Nodes,
    ) -> Action {
        match sample {
            Some((x, y)) => {
                if !self.down {
                    self.down = true;
                    self.start_x = x;
                    self.start_y = y;
                }
                self.last_x = x;
                self.last_y = y;
                Action::None
            }
            None if self.down => {
                self.down = false;
                let dx = self.last_x - self.start_x;
                let dy = self.last_y - self.start_y;
                self.handle_gesture(self.last_x, self.last_y, dx, dy, view, settings, nodes)
            }
            None => Action::None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_gesture(
        &self,
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
        view: &mut ViewState,
        settings: &Settings,
        nodes: &Nodes,
    ) -> Action {
        let (rows, n) = collect_rows(settings, nodes);
        let pages = page_count(n);

        // In detail view: tap or swipe returns to list.
        if view.detail.is_some() {
            view.detail = None;
            return Action::Changed;
        }

        // Vertical swipe scrolls pages when there is more than one page.
        if pages > 1 && dy.abs() >= SWIPE_THRESHOLD && dy.abs() > dx.abs() {
            if dy < 0 {
                view.page = (view.page + 1) % pages;
            } else {
                view.page = (view.page + pages - 1) % pages;
            }
            return Action::Changed;
        }

        // Horizontal swipe also flips pages naturally.
        if pages > 1 && dx.abs() >= SWIPE_THRESHOLD && dx.abs() > dy.abs() {
            if dx < 0 {
                view.page = (view.page + 1) % pages;
            } else {
                view.page = (view.page + pages - 1) % pages;
            }
            return Action::Changed;
        }

        // Footer prev/next buttons (generous touch targets along bottom right).
        if y >= 280 && pages > 1 {
            if (330..410).contains(&x) {
                view.page = (view.page + pages - 1) % pages;
                return Action::Changed;
            }
            if x >= 410 {
                view.page = (view.page + 1) % pages;
                return Action::Changed;
            }
        }

        // Tap a room row -> open detail view for that room.
        if (38..292).contains(&y) {
            let slot = ((y - 40) / 86).clamp(0, (ROWS_PER_PAGE - 1) as i32) as usize;
            let idx = view.page.min(pages - 1) * ROWS_PER_PAGE + slot;
            if idx < n {
                view.detail = Some(rows[idx].0);
                return Action::Changed;
            }
        }

        Action::None
    }
}

pub fn page_count(n_nodes: usize) -> usize {
    n_nodes.max(1).div_ceil(ROWS_PER_PAGE)
}

/// Horizontal band canvas in big-endian RGB565 covering `y0 .. y0 + h`.
pub struct Canvas<'a> {
    y0: i32,
    h: i32,
    buf: &'a mut [u8],
}

impl<'a> Canvas<'a> {
    pub fn new(y0: i32, h: i32, buf: &'a mut [u8]) -> Self {
        debug_assert!(buf.len() >= (WIDTH * h * 2) as usize);
        Self { y0, h, buf }
    }

    pub fn fill(&mut self, color: u16) {
        let hi = (color >> 8) as u8;
        let lo = color as u8;
        let bytes = (WIDTH * self.h * 2) as usize;
        for px in self.buf[..bytes].chunks_exact_mut(2) {
            px[0] = hi;
            px[1] = lo;
        }
    }

    #[inline]
    fn set_px(&mut self, x: i32, y: i32, color: u16) {
        if !(0..WIDTH).contains(&x) || !(self.y0..self.y0 + self.h).contains(&y) {
            return;
        }
        let off = (((y - self.y0) * WIDTH + x) * 2) as usize;
        self.buf[off] = (color >> 8) as u8;
        self.buf[off + 1] = color as u8;
    }

    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, color: u16, alpha4: u8) {
        if alpha4 == 0 || !(0..WIDTH).contains(&x) || !(self.y0..self.y0 + self.h).contains(&y) {
            return;
        }
        let off = (((y - self.y0) * WIDTH + x) * 2) as usize;
        let out = if alpha4 >= 15 {
            color
        } else {
            let bg = u16::from_be_bytes([self.buf[off], self.buf[off + 1]]);
            blend(bg, color, alpha4)
        };
        self.buf[off] = (out >> 8) as u8;
        self.buf[off + 1] = out as u8;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u16) {
        let x0 = x.max(0);
        let x1 = (x + w).min(WIDTH);
        let y0 = y.max(self.y0);
        let y1 = (y + h).min(self.y0 + self.h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let hi = (color >> 8) as u8;
        let lo = color as u8;
        for py in y0..y1 {
            let row = ((py - self.y0) * WIDTH) as usize;
            let start = (row + x0 as usize) * 2;
            let end = (row + x1 as usize) * 2;
            for px in self.buf[start..end].chunks_exact_mut(2) {
                px[0] = hi;
                px[1] = lo;
            }
        }
    }

    fn hline(&mut self, x: i32, y: i32, w: i32, color: u16) {
        self.fill_rect(x, y, w, 1, color);
    }

    fn vline(&mut self, x: i32, y: i32, h: i32, color: u16) {
        self.fill_rect(x, y, 1, h, color);
    }

    /// Rounded rectangle with fill and optional 1px outline.
    #[allow(clippy::too_many_arguments)]
    fn rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: i32,
        fill: u16,
        border: Option<u16>,
    ) {
        let r = r.min(w / 2).min(h / 2).max(0);
        let y0 = y.max(self.y0);
        let y1 = (y + h).min(self.y0 + self.h);
        if y0 >= y1 || w <= 0 {
            return;
        }
        let r2 = r * r;
        let r_in2 = (r - 1).max(0) * (r - 1).max(0);

        for py in y0..y1 {
            let dy_top = (y + r - 1) - py;
            let dy_bot = py - (y + h - r);
            let dy = dy_top.max(dy_bot);
            if dy <= 0 {
                self.hline(x, py, w, fill);
                if let Some(b) = border {
                    self.set_px(x, py, b);
                    self.set_px(x + w - 1, py, b);
                }
            } else {
                // Find horizontal inset for circle of radius r
                let mut inset = r;
                for dx in 0..=r {
                    if dx * dx + dy * dy <= r2 {
                        inset = r - dx;
                    }
                }
                let lx = x + inset;
                let rx = x + w - 1 - inset;
                if lx <= rx {
                    self.hline(lx, py, rx - lx + 1, fill);
                    if let Some(b) = border {
                        if py == y || py == y + h - 1 {
                            self.hline(lx, py, rx - lx + 1, b);
                        } else {
                            // Border pixels on left/right arcs
                            for px in lx..=lx + r {
                                let dx = (x + r) - px;
                                if dx >= 0 && dx * dx + dy * dy > r_in2 {
                                    self.set_px(px, py, b);
                                }
                            }
                            for px in (rx - r).max(lx)..=rx {
                                let dx = px - (x + w - 1 - r);
                                if dx >= 0 && dx * dx + dy * dy > r_in2 {
                                    self.set_px(px, py, b);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, color: u16) {
        let r2 = r * r;
        let y0 = (cy - r).max(self.y0);
        let y1 = (cy + r + 1).min(self.y0 + self.h);
        for py in y0..y1 {
            let dy = py - cy;
            for px in (cx - r)..=(cx + r) {
                let dx = px - cx;
                if dx * dx + dy * dy <= r2 {
                    self.set_px(px, py, color);
                }
            }
        }
    }

    /// 2px thick line segment via Bresenham.
    fn line_thick(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u16) {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.set_px(x0, y0, color);
            self.set_px(x0, y0 + 1, color);
            if dx < -dy {
                self.set_px(x0 + 1, y0, color);
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    fn text_width(s: &str, font: &Font) -> i32 {
        let mut w = 0i32;
        for ch in s.chars() {
            if let Some(g) = font.glyph(ch).or_else(|| font.glyph('?')) {
                w += g.adv as i32;
            }
        }
        w
    }

    fn text(&mut self, mut x: i32, y: i32, s: &str, font: &Font, color: u16) -> i32 {
        for ch in s.chars() {
            let Some(g) = font.glyph(ch).or_else(|| font.glyph('?')) else {
                continue;
            };
            let gx0 = x + g.x_off as i32;
            let gy0 = y + g.y_off as i32;
            let gw = g.w as i32;
            let gh = g.h as i32;
            if gw > 0 && gh > 0 && gy0 < self.y0 + self.h && gy0 + gh > self.y0 {
                let row_start = (self.y0 - gy0).max(0);
                let row_end = (self.y0 + self.h - gy0).min(gh);
                let base = g.off as usize;
                for row in row_start..row_end {
                    let py = gy0 + row;
                    for col in 0..gw {
                        let px_idx = (row * gw + col) as usize;
                        let byte = font.data[base + (px_idx >> 1)];
                        let alpha = if px_idx & 1 == 0 {
                            byte >> 4
                        } else {
                            byte & 0x0F
                        };
                        if alpha > 0 {
                            self.blend_px(gx0 + col, py, color, alpha);
                        }
                    }
                }
            }
            x += g.adv as i32;
        }
        x
    }

    fn text_right(&mut self, x_right: i32, y: i32, s: &str, font: &Font, color: u16) {
        let w = Self::text_width(s, font);
        self.text(x_right - w, y, s, font, color);
    }

    /// Truncates `s` with `..` so it fits within `max_w` pixels.
    fn text_fit(&mut self, x: i32, y: i32, s: &str, max_w: i32, font: &Font, color: u16) {
        if Self::text_width(s, font) <= max_w {
            self.text(x, y, s, font, color);
            return;
        }
        let dots_w = Self::text_width("..", font);
        let mut cur_w = 0i32;
        let mut end = 0usize;
        for (i, ch) in s.char_indices() {
            let adv = font
                .glyph(ch)
                .or_else(|| font.glyph('?'))
                .map_or(0, |g| g.adv as i32);
            if cur_w + adv + dots_w > max_w {
                break;
            }
            cur_w += adv;
            end = i + ch.len_utf8();
        }
        let mut b = Buf::<48>::new();
        let _ = write!(b, "{}..", &s[..end]);
        self.text(x, y, b.as_str(), font, color);
    }

    fn battery_icon(&mut self, x: i32, y: i32, pct: f32, charging: bool) {
        let w = 20;
        let h = 10;
        self.rounded_rect(x, y, w, h, 2, CARD_BG, Some(TEXT_DIM));
        self.fill_rect(x + w, y + 3, 2, h - 6, TEXT_DIM);
        if pct.is_nan() {
            return;
        }
        let clamped = pct.clamp(0.0, 100.0);
        let fill_w = (((w - 4) as f32 * clamped / 100.0) as i32).max(1);
        let col = if charging {
            BLUE
        } else if clamped < LOW_BATTERY_PCT {
            RED
        } else if clamped < 25.0 {
            GOLD
        } else {
            GREEN
        };
        self.fill_rect(x + 2, y + 2, fill_w, h - 4, col);
    }

    fn rssi_bars(&mut self, x: i32, y: i32, rssi: i32) {
        let bars = if rssi >= -65 {
            4
        } else if rssi >= -75 {
            3
        } else if rssi >= -85 {
            2
        } else {
            1
        };
        for i in 0..4 {
            let bh = 3 + i * 2;
            let bx = x + i * 4;
            let by = y + 10 - bh;
            let col = if i < bars { TEXT_MUTED } else { BAR_DIM };
            self.fill_rect(bx, by, 2, bh, col);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sparkline(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        vals: &[f32],
        line_col: u16,
        fill_col: u16,
    ) {
        // Subtle horizontal mid-line
        self.hline(x, y + h / 2, w, GRID_LINE);
        if vals.len() < 2 {
            if vals.len() == 1 {
                self.fill_circle(x + w - 3, y + h / 2, 2, line_col);
            }
            return;
        }
        let mut vmin = f32::INFINITY;
        let mut vmax = f32::NEG_INFINITY;
        for &v in vals {
            if v < vmin {
                vmin = v;
            }
            if v > vmax {
                vmax = v;
            }
        }
        let span = (vmax - vmin).max(0.5);
        let pad = span * 0.15;
        self.sparkline_in_range(x, y, w, h, vals, vmin - pad, vmax + pad, line_col, fill_col);
    }

    #[allow(clippy::too_many_arguments)]
    fn sparkline_in_range(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        vals: &[f32],
        lo: f32,
        hi: f32,
        line_col: u16,
        fill_col: u16,
    ) {
        if vals.len() < 2 {
            return;
        }
        let denom = (hi - lo).max(0.1);
        let n = vals.len();
        let bottom = y + h;

        let map_pt = |i: usize| -> (i32, i32) {
            let px = x + ((w - 1) * i as i32) / (n - 1) as i32;
            let frac = ((vals[i] - lo) / denom).clamp(0.0, 1.0);
            let py = bottom - (frac * h as f32) as i32;
            (px, py)
        };

        // Area fill under segments
        for i in 0..n - 1 {
            let (x0, y0) = map_pt(i);
            let (x1, y1) = map_pt(i + 1);
            let dx = (x1 - x0).max(1);
            for px in x0..=x1 {
                let py = y0 + (y1 - y0) * (px - x0) / dx;
                if py < bottom {
                    self.vline(px, py, bottom - py, fill_col);
                }
            }
        }

        // Crisp 2px line on top
        let mut last = map_pt(0);
        for i in 1..n {
            let cur = map_pt(i);
            self.line_thick(last.0, last.1, cur.0, cur.1, line_col);
            last = cur;
        }
        self.fill_circle(last.0, last.1, 3, line_col);
    }
}

type NodeRow = ([u8; 6], Option<Seen>);

/// Nodes in display order: named alphabetically, then unnamed by ID (same as web UI).
fn collect_rows(s: &Settings, nodes: &Nodes) -> ([NodeRow; 2 * MAX_NODES], usize) {
    let mut out = [([0u8; 6], None); 2 * MAX_NODES];
    let mut n = 0;
    for x in nodes.0.iter().flatten() {
        out[n] = (x.id, Some(*x));
        n += 1;
    }
    for (id, _) in &out[..n] {
        let _ = id;
    }
    // Also include named-but-not-yet-heard nodes using known_ids
    let (known, k) = crate::web::known_ids(s, nodes);
    for id in &known[..k] {
        if !out[..n].iter().any(|(eid, _)| eid == id) {
            out[n] = (*id, None);
            n += 1;
        }
    }
    out[..n].sort_unstable_by(|a, b| {
        let (na, nb) = (s.name(&a.0), s.name(&b.0));
        (na.is_none(), na.unwrap_or(id_str(&a.0))).cmp(&(nb.is_none(), nb.unwrap_or(id_str(&b.0))))
    });
    (out, n)
}

fn id_str(id: &[u8; 6]) -> &str {
    core::str::from_utf8(id).unwrap_or("??????")
}

fn fw_str(fw: &[u8; 12]) -> &str {
    let n = fw.iter().position(|&b| b == 0).unwrap_or(fw.len());
    core::str::from_utf8(&fw[..n]).unwrap_or("?")
}

fn fmt_age(w: &mut impl Write, s: u64) {
    let _ = match s {
        0..60 => write!(w, "{s}s"),
        60..3600 => write!(w, "{}m", s / 60),
        3600..86400 => write!(w, "{}h", s / 3600),
        _ => write!(w, "{}d", s / 86400),
    };
}

fn to_unit(temp_c: f32, fahrenheit: bool) -> f32 {
    if fahrenheit {
        temp_c * 9.0 / 5.0 + 32.0
    } else {
        temp_c
    }
}

/// Floors `v` to the nearest 0.5° without needing `std`.
fn floor_half(v: f32) -> f32 {
    let s = v * 2.0;
    let i = s as i32;
    let f = if (i as f32) > s { i - 1 } else { i };
    f as f32 * 0.5
}

/// Ceils `v` to the nearest 0.5° without needing `std`.
fn ceil_half(v: f32) -> f32 {
    let s = v * 2.0;
    let i = s as i32;
    let c = if (i as f32) < s { i + 1 } else { i };
    c as f32 * 0.5
}

/// Renders one horizontal band (`canvas.y0 .. canvas.y0 + canvas.h`) of the current view.
pub fn render_band(
    c: &mut Canvas<'_>,
    settings: &Settings,
    nodes: &Nodes,
    history: &History,
    bar: &StatusBar,
    view: &ViewState,
) {
    c.fill(BG);
    let (rows, n) = collect_rows(settings, nodes);

    // House average temperature across fresh, valid readings
    let mut sum_t = 0.0f32;
    let mut cnt_t = 0u32;
    for (_, seen) in &rows[..n] {
        if let Some(x) = seen
            && !x.temp_c.is_nan()
        {
            sum_t += to_unit(x.temp_c, settings.fahrenheit);
            cnt_t += 1;
        }
    }
    let avg_t = (cnt_t > 0).then(|| sum_t / cnt_t as f32);

    if let Some(target_id) = view.detail
        && let Some(row) = rows[..n].iter().find(|(id, _)| *id == target_id)
    {
        render_detail(c, settings, row, avg_t, history, bar);
        return;
    }

    render_top_bar(c, bar, "12H TREND");

    let pages = page_count(n);
    let page = view.page.min(pages - 1);
    let start = page * ROWS_PER_PAGE;
    let end = (start + ROWS_PER_PAGE).min(n);

    if n == 0 {
        c.rounded_rect(10, 46, WIDTH - 20, 236, 10, CARD_BG, Some(CARD_BORDER));
        let msg = "Waiting for room sensors...";
        let mw = Canvas::text_width(msg, &FONT_TITLE);
        c.text((WIDTH - mw) / 2, 146, msg, &FONT_TITLE, TEXT_MUTED);
        let sub = "Nodes report over ESP-NOW every wake";
        let sw = Canvas::text_width(sub, &FONT_BODY);
        c.text((WIDTH - sw) / 2, 172, sub, &FONT_BODY, TEXT_DIM);
    } else {
        let stale_s = STALE_WAKES * settings.wake_s as u64;
        for (slot, (id, seen)) in rows[start..end].iter().enumerate() {
            let ry = 40 + slot as i32 * 86;
            render_room_card(
                c, ry, id, *seen, settings, avg_t, stale_s, history, bar.up_s,
            );
        }
    }

    render_footer(c, settings, bar, page, pages);
}

fn render_top_bar(c: &mut Canvas<'_>, bar: &StatusBar, subtitle: &str) {
    c.fill_rect(0, 0, WIDTH, 32, TOPBAR_BG);
    c.hline(0, 32, WIDTH, TOPBAR_LINE);

    c.text(14, 7, "THERMO FEATHERS", &FONT_TITLE, TEXT_PRIMARY);
    c.text(168, 9, subtitle, &FONT_BODY, BLUE);

    // QuestDB indicator dot + label
    let (dot_col, qlabel) = if bar.last_error != 0 && bar.waiting > 0 {
        (RED, "QDB err")
    } else if bar.waiting > 0 {
        (GOLD, "Syncing")
    } else {
        (GREEN, "QuestDB")
    };
    c.fill_circle(356, 16, 3, dot_col);
    c.text(366, 9, qlabel, &FONT_BODY, TEXT_MUTED);

    // Clock (or uptime if unsynced)
    let mut clk = Buf::<12>::new();
    if let Some((h, m)) = bar.clock_hm {
        let _ = write!(clk, "{h:02}:{m:02}");
    } else {
        let _ = write!(clk, "--:--");
    }
    c.text_right(WIDTH - 14, 10, clk.as_str(), &FONT_MONO, TEXT_CLOCK);
}

#[allow(clippy::too_many_arguments)]
fn render_room_card(
    c: &mut Canvas<'_>,
    ry: i32,
    id: &[u8; 6],
    seen: Option<Seen>,
    settings: &Settings,
    avg_t: Option<f32>,
    stale_s: u64,
    history: &History,
    up_s: u64,
) {
    let rh = 78;
    let age = seen.map(|x| up_s.saturating_sub(x.at_s));
    let stale = age.is_none_or(|a| a > stale_s);
    let sensor_fail = seen.is_some_and(|x| x.sensor_fail);
    let temp = seen
        .filter(|x| !x.temp_c.is_nan())
        .map(|x| to_unit(x.temp_c, settings.fahrenheit));
    let delta = match (temp, avg_t) {
        (Some(t), Some(a)) => Some(t - a),
        _ => None,
    };

    // Dynamic left accent & sparkline tint based on state / relative temperature
    let (accent, fill_col) = if stale || sensor_fail {
        (RED, FILL_RED)
    } else if let Some(d) = delta {
        let thresh = if settings.fahrenheit { 0.8 } else { 0.45 };
        if d >= thresh {
            (ORANGE, FILL_ORANGE)
        } else if d <= -thresh {
            (BLUE, FILL_BLUE)
        } else {
            (GOLD, FILL_GOLD)
        }
    } else {
        (BLUE, FILL_BLUE)
    };

    c.rounded_rect(10, ry, WIDTH - 20, rh, 10, CARD_BG, Some(CARD_BORDER));
    c.rounded_rect(10, ry + 10, 4, rh - 20, 2, accent, None);

    // Left column: room name, id + age, battery + RSSI
    let name = settings.name(id).unwrap_or(id_str(id));
    c.text_fit(24, ry + 10, name, 126, &FONT_TITLE, TEXT_PRIMARY);

    let mut meta = Buf::<28>::new();
    let _ = write!(meta, "{} · ", id_str(id));
    match age {
        Some(a) => {
            fmt_age(&mut meta, a);
            let _ = write!(meta, " ago");
        }
        None => {
            let _ = write!(meta, "offline");
        }
    }
    c.text(
        24,
        ry + 32,
        meta.as_str(),
        &FONT_MONO,
        if stale { RED } else { TEXT_DIM },
    );

    if let Some(x) = seen {
        c.battery_icon(24, ry + 53, x.battery_pct, x.charging);
        let mut btxt = Buf::<12>::new();
        if x.charging {
            let _ = write!(btxt, "CHG");
        } else if !x.battery_pct.is_nan() {
            let _ = write!(btxt, "{:.0}%", x.battery_pct.clamp(0.0, 100.0));
        } else {
            let _ = write!(btxt, "--");
        }
        let bcol = if !x.charging && !x.battery_pct.is_nan() && x.battery_pct < LOW_BATTERY_PCT {
            RED
        } else {
            TEXT_MUTED
        };
        c.text(50, ry + 52, btxt.as_str(), &FONT_MONO, bcol);
        c.rssi_bars(94, ry + 53, x.rssi);
    }

    // Middle column: 12h sparkline + L / H labels
    let sx = 158;
    let sy = ry + 14;
    let sw = 166;
    let sh = 44;
    let mut pts = [0.0f32; SPARK_BUCKETS];
    let n_pts = history.series(id, settings.fahrenheit, &mut pts);
    if n_pts >= 2 {
        c.sparkline(sx, sy, sw, sh, &pts[..n_pts], accent, fill_col);
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &v in &pts[..n_pts] {
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        let mut lo_s = Buf::<12>::new();
        let mut hi_s = Buf::<12>::new();
        let _ = write!(lo_s, "L {lo:.1}°");
        let _ = write!(hi_s, "H {hi:.1}°");
        c.text(sx, ry + 61, lo_s.as_str(), &FONT_MONO, TEXT_DIM);
        c.text_right(sx + sw, ry + 61, hi_s.as_str(), &FONT_MONO, TEXT_DIM);
    } else {
        c.hline(sx, sy + sh / 2, sw, GRID_LINE);
        if n_pts == 1 {
            c.fill_circle(sx + sw - 4, sy + sh / 2, 3, accent);
        }
        let wait = "collecting trend...";
        let ww = Canvas::text_width(wait, &FONT_MONO);
        c.text(sx + (sw - ww) / 2, ry + 61, wait, &FONT_MONO, TEXT_DIM);
    }

    // Right column: hero temp + RH & delta subtitle
    let mut tbuf = Buf::<12>::new();
    match temp {
        Some(t) => {
            let _ = write!(tbuf, "{t:.1}°");
        }
        None => {
            let _ = write!(tbuf, "–");
        }
    }
    let tcol = if stale { TEXT_MUTED } else { TEXT_HERO };
    c.text_right(WIDTH - 22, ry + 6, tbuf.as_str(), &FONT_TEMP, tcol);

    let mut sub = Buf::<32>::new();
    let mut sub_col = TEXT_MUTED;
    if sensor_fail {
        let _ = write!(sub, "sensor err");
        sub_col = RED;
    } else if let Some(x) = seen {
        if !x.rh_pct.is_nan() {
            let _ = write!(sub, "{:.0}% RH", x.rh_pct);
        }
        if let Some(d) = delta {
            if !sub.as_str().is_empty() {
                let _ = write!(sub, " · ");
            }
            let _ = write!(sub, "{d:+.1}° avg");
        }
    } else {
        let _ = write!(sub, "not heard yet");
    }
    c.text_right(WIDTH - 22, ry + 53, sub.as_str(), &FONT_BODY, sub_col);
}

fn render_footer(
    c: &mut Canvas<'_>,
    settings: &Settings,
    bar: &StatusBar,
    page: usize,
    pages: usize,
) {
    let mut left = Buf::<64>::new();
    let left_col = if bar.channel == 0 {
        let _ = write!(
            left,
            "WiFi down · {} queued · wake {}s",
            bar.waiting, settings.wake_s
        );
        RED
    } else {
        let _ = write!(
            left,
            "WiFi ch {} · {} queued · wake {}s",
            bar.channel, bar.waiting, settings.wake_s
        );
        TEXT_DIM
    };
    c.text(14, 300, left.as_str(), &FONT_MONO, left_col);

    if pages > 1 {
        // Explicit touchable prev / page / next buttons aligned flush with the right card edge (470)
        c.rounded_rect(358, 294, 30, 22, 5, PILL_BG, Some(PILL_BORDER));
        c.text(369, 299, "◀", &FONT_MONO, TEXT_PRIMARY);

        let mut pg = Buf::<10>::new();
        let _ = write!(pg, "{}/{}", page + 1, pages);
        let pw = Canvas::text_width(pg.as_str(), &FONT_MONO);
        c.text(
            392 + (44 - pw) / 2,
            299,
            pg.as_str(),
            &FONT_MONO,
            TEXT_CLOCK,
        );

        c.rounded_rect(440, 294, 30, 22, 5, PILL_BG, Some(PILL_BORDER));
        c.text(452, 299, "▶", &FONT_MONO, TEXT_PRIMARY);
    } else {
        let mut right = Buf::<32>::new();
        if bar.ip != [0, 0, 0, 0] {
            let _ = write!(
                right,
                "{}.{}.{}.{} · 1/1",
                bar.ip[0], bar.ip[1], bar.ip[2], bar.ip[3]
            );
        } else {
            let _ = write!(right, "1/1");
        }
        c.text_right(WIDTH - 14, 300, right.as_str(), &FONT_MONO, TEXT_DIM);
    }
}

/// Zoomed full-screen view when the user taps a room row.
fn render_detail(
    c: &mut Canvas<'_>,
    settings: &Settings,
    row: &NodeRow,
    avg_t: Option<f32>,
    history: &History,
    bar: &StatusBar,
) {
    let (id, seen) = row;
    let name = settings.name(id).unwrap_or(id_str(id));
    render_top_bar(c, bar, "ROOM DETAIL");

    c.rounded_rect(10, 42, WIDTH - 20, 246, 10, CARD_BG, Some(CARD_BORDER));
    c.rounded_rect(10, 54, 4, 222, 2, BLUE, None);

    // Header inside card
    c.text_fit(26, 54, name, 250, &FONT_TITLE, TEXT_PRIMARY);
    let mut id_fw = Buf::<40>::new();
    if let Some(x) = seen {
        let _ = write!(
            id_fw,
            "{} · fw {} · {} dBm",
            id_str(id),
            fw_str(&x.fw),
            x.rssi
        );
    } else {
        let _ = write!(id_fw, "{} · offline", id_str(id));
    }
    c.text(26, 76, id_fw.as_str(), &FONT_MONO, TEXT_DIM);

    // Big temp + RH on top-right
    let unit = if settings.fahrenheit { "F" } else { "C" };
    let temp = seen
        .filter(|x| !x.temp_c.is_nan())
        .map(|x| to_unit(x.temp_c, settings.fahrenheit));
    let mut tbuf = Buf::<16>::new();
    match temp {
        Some(t) => {
            let _ = write!(tbuf, "{t:.1}°{unit}");
        }
        None => {
            let _ = write!(tbuf, "–");
        }
    }
    c.text_right(WIDTH - 24, 48, tbuf.as_str(), &FONT_TEMP, TEXT_HERO);

    let mut sub = Buf::<40>::new();
    if let Some(x) = seen {
        if !x.rh_pct.is_nan() {
            let _ = write!(sub, "{:.1}% RH", x.rh_pct);
        }
        if let (Some(t), Some(a)) = (temp, avg_t) {
            let _ = write!(sub, " · {:+.1}° avg", t - a);
        }
        if !x.battery_pct.is_nan() {
            let _ = write!(sub, " · batt {:.0}%", x.battery_pct.clamp(0.0, 100.0));
        }
    }
    c.text_right(WIDTH - 24, 94, sub.as_str(), &FONT_BODY, TEXT_MUTED);

    // Big 12h chart with labeled Y-axis (clean 0.5° ticks + gridlines)
    let axis_x = 74;
    let sx = axis_x + 2;
    let sy = 122;
    let sw = 454 - sx;
    let sh = 124;
    let mut pts = [0.0f32; SPARK_BUCKETS];
    let n_pts = history.series(id, settings.fahrenheit, &mut pts);
    if n_pts >= 2 {
        let mut vmin = f32::INFINITY;
        let mut vmax = f32::NEG_INFINITY;
        for &v in &pts[..n_pts] {
            if v < vmin {
                vmin = v;
            }
            if v > vmax {
                vmax = v;
            }
        }
        // Snap Y-axis outward to clean 0.5° ticks (at least 1.0° span so mid is crisp too)
        let mut y_lo = floor_half(vmin);
        let mut y_hi = ceil_half(vmax);
        if y_hi - y_lo < 1.0 {
            y_lo -= 0.5;
            y_hi += 0.5;
        }
        let y_mid = (y_lo + y_hi) * 0.5;

        // Horizontal gridlines behind the curve (top, mid, bottom)
        c.hline(axis_x, sy, 454 - axis_x, GRID_LINE);
        c.hline(axis_x, sy + sh / 2, 454 - axis_x, GRID_LINE);

        // Plot shaded sparkline using exact Y-axis range
        c.sparkline_in_range(sx, sy, sw, sh, &pts[..n_pts], y_lo, y_hi, BLUE, FILL_BLUE);

        // Crisp Y-axis and X-axis spines + tick marks
        c.vline(axis_x, sy, sh + 1, CARD_BORDER);
        c.hline(axis_x, sy + sh, 454 - axis_x, CARD_BORDER);
        for &ty in &[sy, sy + sh / 2, sy + sh] {
            c.hline(axis_x - 3, ty, 3, TEXT_DIM);
        }

        // Y-axis tick labels (right-aligned in left gutter)
        for &(val, ty) in &[
            (y_hi, sy - 6),
            (y_mid, sy + sh / 2 - 6),
            (y_lo, sy + sh - 7),
        ] {
            let mut lbl = Buf::<10>::new();
            let _ = write!(lbl, "{val:.1}°");
            c.text_right(axis_x - 6, ty, lbl.as_str(), &FONT_MONO, TEXT_MUTED);
        }

        // Bottom X-axis span + exact min/max summary
        let span_m = (n_pts.saturating_sub(1) * 15) as u32;
        let mut left_x = Buf::<10>::new();
        if span_m >= 60 {
            let _ = write!(left_x, "-{}h", span_m.div_ceil(60));
        } else {
            let _ = write!(left_x, "-{span_m}m");
        }
        c.text(axis_x, 258, left_x.as_str(), &FONT_MONO, TEXT_DIM);

        let mut range = Buf::<40>::new();
        let _ = write!(range, "L {vmin:.1}° · H {vmax:.1}°{unit}");
        let rw = Canvas::text_width(range.as_str(), &FONT_MONO);
        c.text(
            axis_x + (454 - axis_x - rw) / 2,
            258,
            range.as_str(),
            &FONT_MONO,
            TEXT_DIM,
        );
        c.text_right(454, 258, "now", &FONT_MONO, TEXT_DIM);
    } else {
        c.hline(sx, sy + sh / 2, sw, GRID_LINE);
        let msg = "Collecting 12h trend...";
        let mw = Canvas::text_width(msg, &FONT_BODY);
        c.text(
            sx + (sw - mw) / 2,
            sy + sh / 2 - 18,
            msg,
            &FONT_BODY,
            TEXT_DIM,
        );
    }

    c.text(14, 300, "◀ Tap anywhere to return", &FONT_MONO, BLUE);
    if let Some(x) = seen {
        let mut seen_s = Buf::<24>::new();
        let _ = write!(seen_s, "seen ");
        fmt_age(&mut seen_s, bar.up_s.saturating_sub(x.at_s));
        let _ = write!(seen_s, " ago");
        c.text_right(WIDTH - 14, 300, seen_s.as_str(), &FONT_MONO, TEXT_DIM);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sample;

    fn sample_nodes(count: usize) -> (Settings, Nodes, History) {
        let mut s = Settings::DEFAULT;
        let mut nodes = Nodes::EMPTY;
        let mut hist = History::EMPTY;
        let specs = [
            (*b"610338", "My Office A", 24.72, 54.5, 65.0, -68),
            (*b"6103ac", "My Office B", 24.61, 52.6, 68.0, -68),
            (*b"4a4d9c", "Jenna Office", 22.55, 58.2, 65.0, -82),
            (*b"a1b2c3", "Living Room", 21.80, 49.0, 82.0, -72),
            (*b"d4e5f6", "Kitchen", 23.10, 51.0, 91.0, -64),
        ];
        for (i, &(id, name, tc, rh, batt, rssi)) in specs.iter().take(count).enumerate() {
            s.rename(id, name);
            nodes.heard(
                Seen {
                    id,
                    at_s: 3600 - (i as u64 * 7 + 10),
                    temp_c: f32::NAN,
                    rh_pct: f32::NAN,
                    charging: false,
                    sensor_fail: false,
                    battery_pct: batt,
                    fw: *b"0.4.0-0e8757",
                    rssi,
                },
                &[Sample::new(1_800_000_000, tc, rh, 0)],
            );
            for b in 0..24u64 {
                let wave = ((b as f32 - 12.0) * 0.08) + if b > 20 { 0.4 } else { 0.0 };
                hist.record(id, b * BUCKET_S, tc - 0.6 + wave);
            }
        }
        (s, nodes, hist)
    }

    #[test]
    fn band_rendering_matches_full_frame() {
        let (s, nodes, hist) = sample_nodes(5);
        let bar = StatusBar {
            up_s: 3600,
            channel: 6,
            waiting: 0,
            last_error: 0,
            ip: [192, 168, 7, 42],
            clock_hm: Some((11, 25)),
        };
        let view = ViewState {
            page: 0,
            detail: None,
        };

        let mut full = std::vec![0u8; (WIDTH * HEIGHT * 2) as usize];
        let mut fc = Canvas::new(0, HEIGHT, &mut full);
        render_band(&mut fc, &s, &nodes, &hist, &bar, &view);

        let mut stitched = std::vec![0u8; (WIDTH * HEIGHT * 2) as usize];
        let mut band = std::vec![0u8; BAND_BYTES];
        for bi in 0..(HEIGHT / BAND_H) {
            let y0 = bi * BAND_H;
            let mut bc = Canvas::new(y0, BAND_H, &mut band);
            render_band(&mut bc, &s, &nodes, &hist, &bar, &view);
            let off = (y0 * WIDTH * 2) as usize;
            stitched[off..off + BAND_BYTES].copy_from_slice(&band);
        }
        assert_eq!(full, stitched);
    }

    #[test]
    fn touch_scrolls_pages_and_opens_detail() {
        let (s, nodes, _) = sample_nodes(5);
        let mut view = ViewState::default();
        let mut touch = TouchTracker::new();

        // Swipe up -> page 1 (2/2)
        touch.update(Some((240, 220)), &mut view, &s, &nodes);
        touch.update(Some((240, 140)), &mut view, &s, &nodes);
        assert_eq!(touch.update(None, &mut view, &s, &nodes), Action::Changed);
        assert_eq!(view.page, 1);

        // Tap prev button -> page 0 (1/2)
        touch.update(Some((372, 304)), &mut view, &s, &nodes);
        assert_eq!(touch.update(None, &mut view, &s, &nodes), Action::Changed);
        assert_eq!(view.page, 0);

        // Tap next button -> page 1 (2/2)
        touch.update(Some((454, 304)), &mut view, &s, &nodes);
        assert_eq!(touch.update(None, &mut view, &s, &nodes), Action::Changed);
        assert_eq!(view.page, 1);

        // Tap first row on page 1 -> opens detail
        touch.update(Some((200, 80)), &mut view, &s, &nodes);
        assert_eq!(touch.update(None, &mut view, &s, &nodes), Action::Changed);
        assert!(view.detail.is_some());

        // Tap anywhere -> exits detail
        touch.update(Some((200, 160)), &mut view, &s, &nodes);
        assert_eq!(touch.update(None, &mut view, &s, &nodes), Action::Changed);
        assert!(view.detail.is_none());
    }

    #[test]
    fn history_ring_caps_at_48_buckets() {
        let mut h = History::EMPTY;
        for b in 0..60u64 {
            h.record(*b"610338", b * BUCKET_S, 20.0 + b as f32 * 0.1);
        }
        let mut out = [0.0f32; SPARK_BUCKETS];
        let n = h.series(b"610338", false, &mut out);
        assert_eq!(n, SPARK_BUCKETS);
        assert!((out[0] - 21.2).abs() < 0.05);
        assert!((out[n - 1] - 25.9).abs() < 0.05);
    }

    #[test]
    fn history_seeds_from_questdb_csv_and_keeps_newer_live_points() {
        let mut live = History::EMPTY;
        live.record_bucket(*b"610338", 1997732, 25.0);

        let mut seeded = History::EMPTY;
        let csv = "\"b\",\"device\",\"t\"\n\
                   1997730,\"610338\",23.32\n\
                   1997730,\"6103ac\",23.150000000000002\n\
                   1997731,\"610338\",24.58\n\
                   1997731,\"4a4d9c\",21.92\n";
        let mut count = 0;
        for line in csv.lines() {
            if seeded.record_csv_line(line) {
                count += 1;
            }
        }
        assert_eq!(count, 4);
        live.merge_seeded(seeded);

        let mut out = [0.0f32; SPARK_BUCKETS];
        let n = live.series(b"610338", false, &mut out);
        assert_eq!(n, 3);
        assert!((out[0] - 23.32).abs() < 0.02);
        assert!((out[1] - 24.58).abs() < 0.02);
        assert!((out[2] - 25.00).abs() < 0.02);
    }
}
