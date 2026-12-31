#![no_std]

pub mod appearance_store;

use axia_render::{Color, Framebuffer, Rect};
use axia_telemetry::{Quality, Reading, Status, Telemetry};
use core::fmt::{self, Write};

const BACKGROUND: Color = Color(24, 26, 28);

struct Glyph {
    size: u32,
    code: u32,
    x: i32,
    y: i32,
    width: usize,
    height: usize,
    advance: i32,
    offset: usize,
}
include!(concat!(env!("OUT_DIR"), "/glyphs.rs"));
static GLYPH_PIXELS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glyphs.bin"));
fn glyph(ch: char, size: u32) -> Option<&'static Glyph> {
    let found = GLYPHS
        .iter()
        .find(|g| g.size == size && g.code == ch as u32);
    // Exercise missing-glyph failures in tests instead of silently snapshotting
    // the replacement character when new interface text is introduced.
    #[cfg(test)]
    assert!(found.is_some(), "missing glyph {ch:?} at size {size}");
    found.or_else(|| {
        GLYPHS
            .iter()
            .find(|g| g.size == size && g.code == '?' as u32)
    })
}
fn text_width(text: &str, size: u32) -> i32 {
    text.chars()
        .filter_map(|ch| glyph(ch, size))
        .map(|g| g.advance)
        .sum::<i32>()
        / 64
}
fn fitted_size(text: &str, max_size: u32, width: u32) -> Option<u32> {
    [72, 32, 30, 20, 14, 12, 10]
        .into_iter()
        .filter(|&size| size <= max_size)
        .find(|&size| i64::from(text_width(text, size)) <= i64::from(width.saturating_sub(2)))
}

/// Transform private, bounded layout coordinates before narrowing to pixels.
#[derive(Clone, Copy)]
struct Layout {
    viewport: Rect,
    ox: i64,
    oy: i64,
    scale: i64,
}
impl Layout {
    fn new(viewport: Rect) -> Self {
        let scale =
            (u64::from(viewport.w) * 1024 / 480).min(u64::from(viewport.h) * 1024 / 190) as i64;
        let ox = i64::from(viewport.x) + (i64::from(viewport.w) - 480 * scale / 1024) / 2;
        let oy = i64::from(viewport.y) + (i64::from(viewport.h) - 190 * scale / 1024) / 2;
        Self {
            viewport,
            ox,
            oy,
            scale,
        }
    }
    fn map(self, rect: Rect) -> Rect {
        let min_coord = i64::from(i32::MIN);
        let max_coord = i64::from(i32::MAX) + 1;
        let left = (self.ox + i64::from(rect.x) * self.scale / 1024)
            .max(i64::from(self.viewport.x))
            .max(min_coord);
        let top = (self.oy + i64::from(rect.y) * self.scale / 1024)
            .max(i64::from(self.viewport.y))
            .max(min_coord);
        let right = (self.ox + (i64::from(rect.x) + i64::from(rect.w)) * self.scale / 1024)
            .min(i64::from(self.viewport.x) + i64::from(self.viewport.w))
            .min(max_coord);
        let bottom = (self.oy + (i64::from(rect.y) + i64::from(rect.h)) * self.scale / 1024)
            .min(i64::from(self.viewport.y) + i64::from(self.viewport.h))
            .min(max_coord);
        if left >= right || top >= bottom {
            return Rect::new(0, 0, 0, 0);
        }
        Rect::new(
            left as i32,
            top as i32,
            u32::try_from(right - left).unwrap_or(u32::MAX),
            u32::try_from(bottom - top).unwrap_or(u32::MAX),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Engine,
    Trip,
}
#[derive(Clone, Copy)]
pub enum Event {
    Next,
    Previous,
    Select(Screen),
    Home,
    ToggleTheme,
    ToggleContrast,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Day,
    Night,
}

/// User-selected palette, independent of the current screen and telemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance {
    pub theme: Theme,
    pub high_contrast: bool,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::Day,
            high_contrast: false,
        }
    }
}

/// Render a minimal recovery view using the same viewport and palette as the
/// dashboard. Input and the conditions for retry belong to the platform.
pub fn render_recovery(fb: &mut Framebuffer<'_>, viewport: Rect, retry_available: bool) {
    let previous = fb.clip();
    fb.set_clip(previous.intersect(viewport));
    fb.fill(viewport, BACKGROUND);
    let mut p = Painter::new(fb, viewport, Theme::Day, false);
    p.text(14, 10, "QUIKSILVER", 10, p.gray);
    p.rect(14, 36, 452, 2, p.red);
    p.text(18, 54, "MODO RECUPERACAO", 20, p.white);
    p.text(18, 91, "INICIALIZACAO INTERROMPIDA", 10, p.gray);
    p.text(
        18,
        111,
        if retry_available {
            "AGUARDANDO NOVA TENTATIVA"
        } else {
            "HISTORICO INDISPONIVEL"
        },
        10,
        p.gray,
    );
    p.rect(14, 158, 452, 1, p.dim);
    p.rounded_rect(16, 171, 6, 6, 2, p.red);
    p.text(30, 170, "SISTEMA EM ALERTA", 10, p.gray);
    fb.set_clip(previous);
}
/// Recognizes a horizontal swipe in framebuffer coordinates, independent of input hardware.
#[derive(Default)]
pub struct Swipe {
    start: Option<(Rect, i32, i32)>,
}
impl Swipe {
    fn contains(viewport: Rect, x: i32, y: i32) -> bool {
        i64::from(x) >= i64::from(viewport.x)
            && i64::from(y) >= i64::from(viewport.y)
            && i64::from(x) < i64::from(viewport.x) + i64::from(viewport.w)
            && i64::from(y) < i64::from(viewport.y) + i64::from(viewport.h)
    }
    pub fn begin(&mut self, viewport: Rect, x: i32, y: i32) {
        self.start = Self::contains(viewport, x, y).then_some((viewport, x, y));
    }
    pub fn cancel(&mut self) {
        self.start = None;
    }
    pub fn end(&mut self, viewport: Rect, x: i32, y: i32) -> Option<Event> {
        let (start_viewport, start_x, start_y) = self.start.take()?;
        if viewport != start_viewport || !Self::contains(viewport, x, y) {
            return None;
        }
        let dx = i64::from(x) - i64::from(start_x);
        let dy = i64::from(y) - i64::from(start_y);
        let threshold = (viewport.w / 10).max(12);
        if dx.unsigned_abs() < u64::from(threshold) || dx.unsigned_abs() <= dy.unsigned_abs() {
            return None;
        }
        Some(if dx < 0 { Event::Next } else { Event::Previous })
    }
}

/// Converts a stream of pointer samples into swipes. Startup, a lost pointer,
/// focus, or viewport change require a release before a gesture can start.
pub struct PointerGesture {
    swipe: Swipe,
    down: bool,
    cancelled: bool,
    viewport: Option<Rect>,
    last_position: Option<(i32, i32)>,
}
impl Default for PointerGesture {
    fn default() -> Self {
        Self {
            swipe: Swipe::default(),
            down: true,
            cancelled: true,
            viewport: None,
            last_position: None,
        }
    }
}
impl PointerGesture {
    /// Cancel the current gesture after lost input or another interruption.
    /// A subsequent release is required before a new press can start one.
    pub fn cancel(&mut self) {
        self.swipe.cancel();
        self.cancelled = true;
        self.down = true;
        self.viewport = None;
        self.last_position = None;
    }

    /// Finish a confirmed release using the most recent valid pressed sample.
    /// Use only when the input source explicitly reports release but has no
    /// release coordinate. A missing sample or lost contact is not a release:
    /// call `cancel` instead. No event is produced after cancellation, viewport
    /// change, an out-of-bounds sample or startup with a press already active.
    pub fn release_at_last_position(&mut self, viewport: Rect) -> Option<Event> {
        self.sample(viewport, true, false, self.last_position)
    }

    /// `position` is None if the pointer is unavailable or outside the surface.
    /// `active` must be false while input focus is unavailable.
    pub fn sample(
        &mut self,
        viewport: Rect,
        active: bool,
        pressed: bool,
        position: Option<(i32, i32)>,
    ) -> Option<Event> {
        if !active {
            self.cancel();
            return None;
        }
        if !pressed {
            let result = if self.down && !self.cancelled && self.viewport == Some(viewport) {
                position.and_then(|(x, y)| self.swipe.end(viewport, x, y))
            } else {
                None
            };
            self.swipe.cancel();
            self.down = false;
            self.cancelled = false;
            self.viewport = None;
            self.last_position = None;
            return result;
        }
        if !self.down {
            self.down = true;
            self.viewport = Some(viewport);
            if let Some((x, y)) = position.filter(|&(x, y)| Swipe::contains(viewport, x, y)) {
                self.swipe.begin(viewport, x, y);
                self.last_position = Some((x, y));
            } else {
                self.cancelled = true;
                self.last_position = None;
            }
        } else if self.viewport != Some(viewport)
            || !position.is_some_and(|(x, y)| Swipe::contains(viewport, x, y))
        {
            self.swipe.cancel();
            self.cancelled = true;
            self.last_position = None;
        } else if !self.cancelled {
            self.last_position = position;
        }
        None
    }
}
pub struct Dashboard {
    screen: Screen,
    theme: Theme,
    high_contrast: bool,
    viewport: Rect,
    data: Telemetry,
    dirty: Option<Rect>,
    initialized: bool,
}
impl Dashboard {
    pub fn new(viewport: Rect) -> Self {
        Self {
            screen: Screen::Home,
            theme: Theme::Day,
            high_contrast: false,
            viewport,
            data: Telemetry::default(),
            dirty: Some(viewport),
            initialized: false,
        }
    }
    pub fn screen(&self) -> Screen {
        self.screen
    }
    /// Last telemetry applied to the dashboard, including its quality flags.
    /// This is UI state and does not prove the framebuffer was presented.
    pub fn telemetry(&self) -> Telemetry {
        self.data
    }
    pub fn appearance(&self) -> Appearance {
        Appearance {
            theme: self.theme,
            high_contrast: self.high_contrast,
        }
    }
    /// Apply a complete preference atomically. Reapplying the current value
    /// does not request a redraw; a change preserves other dashboard state.
    pub fn set_appearance(&mut self, appearance: Appearance) {
        if self.appearance() == appearance {
            return;
        }
        self.theme = appearance.theme;
        self.high_contrast = appearance.high_contrast;
        self.dirty = Some(
            self.dirty
                .unwrap_or(Rect::new(0, 0, 0, 0))
                .union(self.viewport),
        );
    }
    /// The backing framebuffer's contents are no longer reliable. Retain the
    /// UI state and clear/redraw the entire next framebuffer, including margins.
    pub fn invalidate_framebuffer(&mut self) {
        self.initialized = false;
        self.dirty = Some(
            self.dirty
                .map_or(self.viewport, |dirty| dirty.union(self.viewport)),
        );
    }
    pub fn set_viewport(&mut self, viewport: Rect) {
        self.dirty = Some(
            self.dirty
                .unwrap_or(Rect::new(0, 0, 0, 0))
                .union(self.viewport)
                .union(viewport),
        );
        self.viewport = viewport;
    }
    pub fn event(&mut self, event: Event) {
        let old = self.screen;
        match event {
            Event::Next => {
                self.screen = match self.screen {
                    Screen::Home => Screen::Engine,
                    Screen::Engine => Screen::Trip,
                    Screen::Trip => Screen::Home,
                }
            }
            Event::Previous => {
                self.screen = match self.screen {
                    Screen::Home => Screen::Trip,
                    Screen::Engine => Screen::Home,
                    Screen::Trip => Screen::Engine,
                }
            }
            Event::Select(s) => self.screen = s,
            Event::Home => self.screen = Screen::Home,
            Event::ToggleTheme => {
                let theme = if self.theme == Theme::Day {
                    Theme::Night
                } else {
                    Theme::Day
                };
                self.set_appearance(Appearance {
                    theme,
                    high_contrast: self.high_contrast,
                });
            }
            Event::ToggleContrast => {
                self.set_appearance(Appearance {
                    theme: self.theme,
                    high_contrast: !self.high_contrast,
                });
            }
        }
        if old != self.screen {
            self.dirty = Some(
                self.dirty
                    .unwrap_or(Rect::new(0, 0, 0, 0))
                    .union(self.viewport),
            )
        }
    }
    fn invalidate_logical(&mut self, rect: Rect) {
        let physical = Layout::new(self.viewport).map(rect);
        self.dirty = Some(self.dirty.unwrap_or(Rect::new(0, 0, 0, 0)).union(physical));
    }
    pub fn update(&mut self, data: Telemetry) {
        let old = self.data;
        if (
            old.day,
            old.month,
            old.year,
            old.hour,
            old.minute,
            old.clock_quality,
        ) != (
            data.day,
            data.month,
            data.year,
            data.hour,
            data.minute,
            data.clock_quality,
        ) {
            self.invalidate_logical(Rect::new(190, 0, 280, 30));
        }
        if old.status != data.status {
            self.invalidate_logical(Rect::new(14, 163, 250, 24));
        }
        match self.screen {
            Screen::Home => {
                if old.speed != data.speed {
                    self.invalidate_logical(Rect::new(14, 58, 178, 85));
                }
                if old.engine_temp != data.engine_temp || old.outside_temp != data.outside_temp {
                    self.invalidate_logical(Rect::new(210, 58, 120, 85));
                }
                if old.voltage_tenths != data.voltage_tenths
                    || old.distance_tenths != data.distance_tenths
                {
                    self.invalidate_logical(Rect::new(345, 58, 120, 85));
                }
            }
            Screen::Engine => {
                if old.rpm != data.rpm {
                    self.invalidate_logical(Rect::new(18, 70, 125, 76));
                }
                if old.engine_temp != data.engine_temp {
                    self.invalidate_logical(Rect::new(178, 70, 125, 76));
                }
                if old.voltage_tenths != data.voltage_tenths {
                    self.invalidate_logical(Rect::new(338, 70, 125, 76));
                }
            }
            Screen::Trip => {
                if old.distance_tenths != data.distance_tenths {
                    self.invalidate_logical(Rect::new(18, 70, 125, 65));
                }
                if old.elapsed_seconds != data.elapsed_seconds {
                    self.invalidate_logical(Rect::new(178, 70, 125, 65));
                }
                if old.average_tenths != data.average_tenths {
                    self.invalidate_logical(Rect::new(338, 70, 125, 65));
                }
            }
        }
        self.data = data;
    }
    pub fn render(&mut self, fb: &mut Framebuffer<'_>) -> bool {
        self.render_damage(fb).is_some()
    }

    /// Render pending changes and return the affected framebuffer region.
    /// Initialization clears the whole framebuffer, including viewport margins.
    /// Rendering uses its own damage clip and restores the caller's clip before
    /// returning; the caller's clip does not restrict dashboard rendering.
    pub fn render_damage(&mut self, fb: &mut Framebuffer<'_>) -> Option<Rect> {
        let dirty = self.dirty.take()?;
        let previous_clip = fb.clip();
        let mut damage = dirty.intersect(fb.bounds());
        if !self.initialized {
            fb.set_clip(fb.bounds());
            fb.fill(fb.bounds(), Color(0, 0, 0));
            self.initialized = true;
            damage = fb.bounds();
        }
        fb.set_clip(dirty);
        fb.fill(dirty, Color(0, 0, 0));
        fb.fill(self.viewport, BACKGROUND);
        let mut p = Painter::new(fb, self.viewport, self.theme, self.high_contrast);
        p.draw(self.screen, &self.data);
        fb.set_clip(previous_clip);
        Some(damage)
    }
}
struct Buf {
    bytes: [u8; 64],
    len: usize,
}
impl Buf {
    fn new() -> Self {
        Self {
            bytes: [0; 64],
            len: 0,
        }
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}
impl Write for Buf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.len + s.len() > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}
struct Palette {
    white: Color,
    gray: Color,
    red: Color,
    green: Color,
    dim: Color,
}
impl Palette {
    fn new(theme: Theme, high_contrast: bool) -> Self {
        let (white, gray, red, green, dim) = if high_contrast {
            (
                Color(255, 255, 255),
                Color(225, 225, 225),
                Color(255, 96, 96),
                Color(120, 255, 160),
                Color(110, 110, 110),
            )
        } else if theme == Theme::Day {
            (
                Color(238, 238, 238),
                Color(153, 153, 153),
                Color(220, 48, 56),
                Color(103, 189, 146),
                Color(57, 59, 61),
            )
        } else {
            // Dimmed to limit glare, while secondary labels stay readable.
            (
                Color(150, 150, 150),
                Color(115, 115, 115),
                Color(130, 25, 30),
                Color(60, 110, 80),
                Color(46, 48, 50),
            )
        };
        Self {
            white,
            gray,
            red,
            green,
            dim,
        }
    }
}
struct Painter<'a, 'b> {
    fb: &'a mut Framebuffer<'b>,
    layout: Layout,
    white: Color,
    gray: Color,
    red: Color,
    green: Color,
    dim: Color,
}
impl<'a, 'b> Painter<'a, 'b> {
    fn new(fb: &'a mut Framebuffer<'b>, v: Rect, theme: Theme, high_contrast: bool) -> Self {
        let Palette {
            white,
            gray,
            red,
            green,
            dim,
        } = Palette::new(theme, high_contrast);
        Self {
            fb,
            layout: Layout::new(v),
            white,
            gray,
            red,
            green,
            dim,
        }
    }
    fn mapped_rect(&self, x: i32, y: i32, w: u32, h: u32) -> Rect {
        self.layout.map(Rect::new(x, y, w, h))
    }
    fn rect(&mut self, x: i32, y: i32, w: u32, h: u32, c: Color) {
        self.fb.fill(self.mapped_rect(x, y, w, h), c);
    }
    fn rounded_rect(&mut self, x: i32, y: i32, w: u32, h: u32, radius: u32, c: Color) {
        let bounds = self.mapped_rect(x, y, w, h);
        let scaled_radius =
            (u64::from(radius) * self.layout.scale as u64 / 1024).min(u64::from(u32::MAX)) as u32;
        self.fb.fill_rounded(bounds, scaled_radius, c);
    }
    fn text(&mut self, x: i32, y: i32, text: &str, size: u32, c: Color) {
        self.tracked(x, y, text, size, c, 0)
    }
    /// Text with `spacing` extra layout pixels after each character.
    fn tracked(&mut self, x: i32, y: i32, text: &str, size: u32, c: Color, spacing: i32) {
        let mut pen = x * 64;
        let baseline = y + (size as i32 * 85 / 100);
        for ch in text.chars() {
            if let Some(g) = glyph(ch, size) {
                let left = pen / 64 + g.x;
                let top = baseline - g.height as i32 - g.y;
                let position = (
                    i32::try_from(self.layout.ox + i64::from(left)),
                    i32::try_from(self.layout.oy + i64::from(top)),
                );
                if let (1024, (Ok(glyph_x), Ok(glyph_y)), Ok(width), Ok(height)) = (
                    self.layout.scale,
                    position,
                    u32::try_from(g.width),
                    u32::try_from(g.height),
                ) {
                    let previous = self.fb.clip();
                    self.fb.set_clip(previous.intersect(self.layout.viewport));
                    let mask = &GLYPH_PIXELS[g.offset..g.offset + g.width * g.height];
                    // The embedded font generator produces tightly packed masks.
                    self.fb
                        .blit_mask(glyph_x, glyph_y, (width, height), g.width, mask, c)
                        .expect("valid embedded glyph mask");
                    self.fb.set_clip(previous);
                } else {
                    for row in 0..g.height {
                        for col in 0..g.width {
                            let alpha = GLYPH_PIXELS[g.offset + row * g.width + col];
                            if alpha != 0 {
                                let rect =
                                    self.mapped_rect(left + col as i32, top + row as i32, 1, 1);
                                self.fb.blend_fill(rect, c, alpha);
                            }
                        }
                    }
                }
                pen += g.advance + spacing * 64;
            }
        }
    }
    fn right(&mut self, x: i32, y: i32, text: &str, size: u32, c: Color) {
        self.text(x - text_width(text, size), y, text, size, c)
    }
    /// Draw a value within `width`, returning the advance actually used so a
    /// unit can be placed after it.
    fn bounded_text(&mut self, x: i32, y: i32, text: &str, size: u32, width: u32) -> i32 {
        let (text, fitted) = match fitted_size(text, size, width) {
            Some(fitted) => (text, fitted),
            None => ("--", fitted_size("--", size, width).unwrap_or(size)),
        };
        let previous = self.fb.clip();
        let area = self.mapped_rect(x, y - 3, width, size + 6);
        self.fb.set_clip(previous.intersect(area));
        self.text(x, y, text, fitted, self.white);
        self.fb.set_clip(previous);
        text_width(text, fitted)
    }
    fn value<T: Copy + fmt::Display>(
        &mut self,
        x: i32,
        y: i32,
        r: Reading<T>,
        size: u32,
        width: u32,
    ) -> i32 {
        let mut b = Buf::new();
        if r.quality == Quality::Valid {
            let _ = write!(b, "{}", r.value);
        } else {
            let _ = write!(b, "--");
        }
        self.bounded_text(x, y, b.as_str(), size, width)
    }
    fn decimal<T: Copy + Into<u32>>(
        &mut self,
        x: i32,
        y: i32,
        r: Reading<T>,
        size: u32,
        width: u32,
    ) -> i32 {
        let mut b = Buf::new();
        if r.quality == Quality::Valid {
            let n = r.value.into();
            let _ = write!(b, "{}.{}", n / 10, n % 10);
        } else {
            let _ = write!(b, "--");
        }
        self.bounded_text(x, y, b.as_str(), size, width)
    }
    /// Engine speed with a thousands separator, as in the visual references.
    fn revolutions(&mut self, x: i32, y: i32, r: Reading<u16>, size: u32, width: u32) {
        let mut b = Buf::new();
        if r.quality != Quality::Valid {
            let _ = write!(b, "--");
        } else if r.value >= 1000 {
            let _ = write!(b, "{}.{:03}", r.value / 1000, r.value % 1000);
        } else {
            let _ = write!(b, "{}", r.value);
        }
        self.bounded_text(x, y, b.as_str(), size, width);
    }
    fn bar(&mut self, x: i32, y: i32, w: u32, n: u32, max: u32, valid: bool) {
        self.rounded_rect(x, y, w, 4, 2, self.dim);
        if valid {
            let filled = w.saturating_mul(n.min(max)) / max;
            self.rounded_rect(x, y, filled, 4, 2, self.red)
        }
    }
    fn draw(&mut self, s: Screen, d: &Telemetry) {
        self.tracked(14, 10, "QUIKSILVER", 10, self.gray, 3);
        let months = [
            "JAN", "FEV", "MAR", "ABR", "MAI", "JUN", "JUL", "AGO", "SET", "OUT", "NOV", "DEZ",
        ];
        let mut b = Buf::new();
        if d.clock_quality == Quality::Valid && (1..=12).contains(&d.month) {
            let _ = write!(
                b,
                "{:02} {} {}",
                d.day,
                months[(d.month - 1) as usize],
                d.year
            );
        } else {
            let _ = write!(b, "-- --- ----");
        }
        self.text(
            240 - text_width(b.as_str(), 10) / 2,
            10,
            b.as_str(),
            10,
            self.gray,
        );
        let mut t = Buf::new();
        if d.clock_quality == Quality::Valid {
            let _ = write!(t, "{:02}:{:02}", d.hour, d.minute);
        } else {
            let _ = write!(t, "--:--");
        }
        self.right(466, 7, t.as_str(), 14, self.white);
        self.rect(14, 30, 452, 2, self.red);
        match s {
            Screen::Home => {
                self.tracked(18, 46, "VELOCIDADE", 10, self.gray, 1);
                // The unit keeps its place up to two digits and moves aside
                // for wider values instead of being drawn over them.
                let speed = self.value(14, 61, d.speed, 72, 142);
                self.text((14 + speed + 8).max(130), 115, "km/h", 12, self.gray);
                self.rect(195, 45, 1, 100, self.dim);
                self.text(213, 46, "MOTOR", 10, self.gray);
                let temp = self.value(213, 61, d.engine_temp, 32, 75);
                self.text(213 + temp + 1, 61, "°", 20, self.white);
                self.bar(
                    213,
                    104,
                    104,
                    d.engine_temp.value.max(0) as u32,
                    140,
                    d.engine_temp.quality == Quality::Valid,
                );
                self.text(348, 46, "BATERIA", 10, self.gray);
                self.decimal(348, 61, d.voltage_tenths, 30, 85);
                self.text(446, 79, "V", 12, self.gray);
                self.text(213, 128, "EXTERNA", 10, self.gray);
                let outside = self.value(268, 128, d.outside_temp, 10, 30);
                self.text(268 + outside + 1, 128, "°C", 10, self.gray);
                self.text(348, 128, "TRIP", 10, self.gray);
                let trip = self.decimal(377, 128, d.distance_tenths, 10, 45);
                self.text(377 + trip + 4, 128, "KM", 10, self.gray);
            }
            Screen::Engine => {
                self.text(18, 52, "ROTAÇÃO", 10, self.gray);
                self.revolutions(18, 75, d.rpm, 32, 125);
                self.text(18, 119, "rpm", 10, self.gray);
                self.bar(
                    18,
                    140,
                    120,
                    d.rpm.value as u32,
                    7000,
                    d.rpm.quality == Quality::Valid,
                );
                self.text(178, 52, "TEMPERATURA", 10, self.gray);
                self.value(178, 75, d.engine_temp, 32, 125);
                self.text(178, 119, "°C", 10, self.gray);
                self.bar(
                    178,
                    140,
                    120,
                    d.engine_temp.value.max(0) as u32,
                    140,
                    d.engine_temp.quality == Quality::Valid,
                );
                self.text(338, 52, "TENSÃO", 10, self.gray);
                self.decimal(338, 75, d.voltage_tenths, 32, 125);
                self.text(338, 119, "V", 10, self.gray);
                self.bar(
                    338,
                    140,
                    120,
                    d.voltage_tenths.value as u32,
                    160,
                    d.voltage_tenths.quality == Quality::Valid,
                );
            }
            Screen::Trip => {
                self.text(18, 52, "DISTÂNCIA", 10, self.gray);
                self.decimal(18, 77, d.distance_tenths, 32, 125);
                self.text(18, 123, "km", 10, self.gray);
                self.text(178, 52, "TEMPO", 10, self.gray);
                let mut v = Buf::new();
                if d.elapsed_seconds.quality == Quality::Valid {
                    let _ = write!(
                        v,
                        "{:02}:{:02}",
                        d.elapsed_seconds.value / 3600,
                        d.elapsed_seconds.value / 60 % 60
                    );
                } else {
                    let _ = write!(v, "--:--");
                }
                self.bounded_text(178, 77, v.as_str(), 32, 125);
                self.text(178, 123, "h", 10, self.gray);
                self.text(338, 52, "MÉDIA", 10, self.gray);
                self.decimal(338, 77, d.average_tenths, 32, 125);
                self.text(338, 123, "km/h", 10, self.gray);
            }
        }
        self.rect(14, 158, 452, 1, self.dim);
        self.rounded_rect(
            16,
            171,
            6,
            6,
            3,
            if d.status == Status::Normal {
                self.green
            } else {
                self.red
            },
        );
        self.text(
            30,
            170,
            match d.status {
                Status::Normal => "SISTEMA NORMAL",
                Status::Warning => "SISTEMA EM ALERTA",
                Status::Unavailable => "SISTEMA INDISPONÍVEL",
            },
            10,
            self.gray,
        );
        let brand = "PEUGEOT 206";
        let spacing = 2;
        let width = text_width(brand, 10) + spacing * (brand.chars().count() as i32 - 1);
        self.tracked(466 - width, 170, brand, 10, self.gray, spacing);
    }
}
#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn high_contrast_preserves_screen_and_underlying_theme() {
        for format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
            let bpp = match format {
                PixelFormat::Rgb565 => 2,
                PixelFormat::Xrgb8888 => 4,
            };
            for screen in [Screen::Home, Screen::Engine, Screen::Trip] {
                let viewport = Rect::new(0, 0, 480, 272);
                let data = Telemetry {
                    speed: Reading::valid(60),
                    rpm: Reading::valid(2_000),
                    distance_tenths: Reading::valid(42),
                    status: Status::Normal,
                    ..Telemetry::default()
                };
                let mut pixels = std::vec![0; 480 * 272 * bpp];
                let mut dashboard = Dashboard::new(viewport);
                dashboard.event(Event::Select(screen));
                dashboard.event(Event::ToggleTheme);
                dashboard.update(data);
                let draw = |ui: &mut Dashboard, bytes: &mut [u8]| {
                    let mut fb = Framebuffer::new(bytes, 480, 272, 480 * bpp, format).unwrap();
                    assert_eq!(ui.render_damage(&mut fb), Some(viewport));
                };
                draw(&mut dashboard, &mut pixels);
                let night = pixels.clone();
                dashboard.event(Event::ToggleContrast);
                draw(&mut dashboard, &mut pixels);
                let high = pixels.clone();
                assert_ne!(night, high);
                dashboard.event(Event::ToggleTheme);
                draw(&mut dashboard, &mut pixels);
                assert_eq!(pixels, high);
                dashboard.event(Event::ToggleContrast);
                draw(&mut dashboard, &mut pixels);
                let mut expected = std::vec![0; pixels.len()];
                let mut fresh = Dashboard::new(viewport);
                fresh.event(Event::Select(screen));
                fresh.update(data);
                draw(&mut fresh, &mut expected);
                assert_eq!(pixels, expected);
                assert_eq!(dashboard.screen(), screen);
            }
        }
    }

    #[test]
    fn dashboard_restores_caller_clip_after_full_partial_and_idle_rendering() {
        let mut pixels = [0; 80 * 50 * 4];
        let mut fb = Framebuffer::new(&mut pixels, 80, 50, 80 * 4, PixelFormat::Xrgb8888).unwrap();
        let caller_clip = Rect::new(70, 40, 10, 10);
        fb.set_clip(caller_clip);
        let mut ui = Dashboard::new(Rect::new(0, 0, 80, 50));
        assert_eq!(ui.render_damage(&mut fb), Some(Rect::new(0, 0, 80, 50)));
        assert_eq!(fb.clip(), caller_clip);

        ui.update(Telemetry {
            speed: Reading::valid(75),
            ..Telemetry::default()
        });
        let damage = ui.render_damage(&mut fb).unwrap();
        assert!(damage.intersect(caller_clip).w == 0);
        assert_eq!(fb.clip(), caller_clip);
        assert_eq!(ui.render_damage(&mut fb), None);
        assert_eq!(fb.clip(), caller_clip);
        fb.pixel(75, 45, Color(17, 34, 51));
        let offset = (45 * 80 + 75) * 4;
        assert_eq!(&pixels[offset..offset + 4], &[51, 34, 17, 0]);
    }

    #[test]
    fn invalidation_rebuilds_new_size_and_format_with_existing_ui_state() {
        let viewport = Rect::new(5, 5, 90, 55);
        let data = Telemetry {
            distance_tenths: Reading::valid(428),
            elapsed_seconds: Reading::valid(2_280),
            average_tenths: Reading::valid(676),
            status: Status::Warning,
            ..Telemetry::default()
        };
        let mut ui = Dashboard::new(viewport);
        ui.event(Event::Select(Screen::Trip));
        ui.event(Event::ToggleTheme);
        ui.update(data);
        let mut previous = [0u8; 120 * 80 * 2];
        assert!(ui.render(
            &mut Framebuffer::new(&mut previous, 120, 80, 240, PixelFormat::Rgb565).unwrap()
        ));

        let mut actual = [0xa5; 100 * 70 * 4];
        ui.invalidate_framebuffer();
        let mut fb = Framebuffer::new(&mut actual, 100, 70, 400, PixelFormat::Xrgb8888).unwrap();
        assert_eq!(ui.render_damage(&mut fb), Some(Rect::new(0, 0, 100, 70)));
        assert_eq!(ui.render_damage(&mut fb), None);

        let mut expected = [0x5a; 100 * 70 * 4];
        let mut clean = Dashboard::new(viewport);
        clean.event(Event::Select(Screen::Trip));
        clean.event(Event::ToggleTheme);
        clean.update(data);
        clean.render(
            &mut Framebuffer::new(&mut expected, 100, 70, 400, PixelFormat::Xrgb8888).unwrap(),
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn interrupted_pointer_gestures_require_release_before_rearming() {
        let viewport = Rect::new(0, 0, 480, 272);
        let mut pointer = PointerGesture::default();
        let start = Some((300, 100));
        let end = Some((100, 100));

        assert!(pointer.sample(viewport, true, false, start).is_none());

        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(pointer.sample(viewport, true, true, None).is_none());
        assert!(pointer.sample(viewport, true, true, end).is_none());
        assert!(pointer.sample(viewport, true, false, end).is_none());

        pointer.sample(viewport, true, true, start);
        pointer.sample(viewport, false, true, None);
        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(pointer.sample(viewport, true, false, end).is_none());

        pointer.sample(viewport, true, true, start);
        pointer.sample(Rect::new(1, 0, 479, 272), true, true, end);
        assert!(pointer.sample(viewport, true, false, end).is_none());

        pointer.sample(viewport, true, true, start);
        pointer.sample(viewport, true, true, Some((481, 100)));
        assert!(pointer.sample(viewport, true, false, end).is_none());

        pointer.sample(viewport, true, true, start);
        assert!(matches!(
            pointer.sample(viewport, true, false, end),
            Some(Event::Next)
        ));
        assert!(pointer.sample(viewport, true, false, end).is_none());
    }

    #[test]
    fn explicit_release_can_use_last_pressed_coordinate_without_masking_loss() {
        let viewport = Rect::new(0, 0, 480, 272);
        let changed = Rect::new(0, 0, 400, 272);
        let mut pointer = PointerGesture::default();
        // A press already in progress at startup cannot create a swipe.
        pointer.sample(viewport, true, true, Some((400, 100)));
        pointer.sample(viewport, true, true, Some((100, 100)));
        assert!(pointer.release_at_last_position(viewport).is_none());

        pointer.sample(viewport, true, true, Some((400, 100)));
        pointer.sample(viewport, true, true, Some((100, 105)));
        assert!(matches!(
            pointer.release_at_last_position(viewport),
            Some(Event::Next)
        ));
        assert!(pointer.release_at_last_position(viewport).is_none());

        pointer.sample(viewport, true, true, Some((100, 100)));
        pointer.sample(viewport, true, true, Some((400, 100)));
        pointer.cancel();
        assert!(pointer.release_at_last_position(viewport).is_none());
        pointer.sample(viewport, true, true, Some((100, 100)));
        pointer.sample(viewport, true, true, None);
        pointer.sample(viewport, true, true, Some((400, 100)));
        assert!(pointer.release_at_last_position(viewport).is_none());

        pointer.sample(viewport, true, true, Some((100, 100)));
        pointer.sample(viewport, true, true, Some((300, 100)));
        assert!(pointer.release_at_last_position(changed).is_none());
        pointer.sample(viewport, true, true, Some((100, 100)));
        pointer.sample(viewport, true, true, Some((300, 100)));
        assert!(matches!(
            pointer.release_at_last_position(viewport),
            Some(Event::Previous)
        ));
    }

    #[test]
    fn pointer_already_pressed_at_start_requires_a_new_gesture() {
        let viewport = Rect::new(0, 0, 480, 272);
        let mut pointer = PointerGesture::default();
        let start = Some((300, 100));
        let end = Some((100, 100));
        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(pointer.sample(viewport, true, true, end).is_none());
        assert!(pointer.sample(viewport, true, false, end).is_none());
        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(matches!(
            pointer.sample(viewport, true, false, end),
            Some(Event::Next)
        ));

        let mut pointer = PointerGesture::default();
        // A release while focus is unavailable is not a trustworthy release.
        assert!(pointer.sample(viewport, false, false, start).is_none());
        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(pointer.sample(viewport, true, false, end).is_none());
    }

    #[test]
    fn explicit_pointer_cancellation_requires_release_and_new_press() {
        let viewport = Rect::new(0, 0, 480, 272);
        let mut pointer = PointerGesture::default();
        let start = Some((300, 100));
        let end = Some((100, 100));
        pointer.sample(viewport, true, false, start);
        pointer.sample(viewport, true, true, start);
        pointer.cancel();
        pointer.cancel();
        assert!(pointer.sample(viewport, true, true, end).is_none());
        assert!(pointer.sample(viewport, true, false, end).is_none());
        assert!(pointer.sample(viewport, true, true, start).is_none());
        assert!(matches!(
            pointer.sample(viewport, true, false, end),
            Some(Event::Next)
        ));
    }

    #[test]
    fn native_scale_text_matches_per_pixel_reference() {
        for format in [
            axia_render::PixelFormat::Rgb565,
            axia_render::PixelFormat::Xrgb8888,
        ] {
            let bpp = match format {
                axia_render::PixelFormat::Rgb565 => 2,
                axia_render::PixelFormat::Xrgb8888 => 4,
            };
            for viewport in [Rect::new(0, 0, 480, 190), Rect::new(-30, 4, 480, 200)] {
                for clip in [Rect::new(0, 0, 480, 200), Rect::new(5, 9, 50, 26)] {
                    let mut actual = std::vec![0x73; 480 * 200 * bpp];
                    let mut expected = actual.clone();
                    let mut a = Framebuffer::new(&mut actual, 480, 200, 480 * bpp, format).unwrap();
                    let mut b =
                        Framebuffer::new(&mut expected, 480, 200, 480 * bpp, format).unwrap();
                    a.set_clip(clip);
                    b.set_clip(clip);
                    let color = Color(210, 80, 45);
                    let mut painter = Painter::new(&mut a, viewport, Theme::Day, false);
                    assert_eq!(painter.layout.scale, 1024);
                    painter.text(10, 10, "VELOCIDADE 123", 10, color);
                    assert_eq!(painter.fb.clip(), clip);

                    let layout = Layout::new(viewport);
                    let mut pen = 10 * 64;
                    let baseline = 10 + 10 * 85 / 100;
                    for ch in "VELOCIDADE 123".chars() {
                        let g = glyph(ch, 10).unwrap();
                        let left = pen / 64 + g.x;
                        let top = baseline - g.height as i32 - g.y;
                        for row in 0..g.height {
                            for col in 0..g.width {
                                let alpha = GLYPH_PIXELS[g.offset + row * g.width + col];
                                let rect = layout.map(Rect::new(
                                    left + col as i32,
                                    top + row as i32,
                                    1,
                                    1,
                                ));
                                b.blend_fill(rect, color, alpha);
                            }
                        }
                        pen += g.advance;
                    }
                    assert_eq!(actual, expected, "viewport={viewport:?} clip={clip:?}");
                }
            }
        }
    }

    #[test]
    fn recovery_view_distinguishes_retry_and_invalid_history_and_clips() {
        let mut retry = [0x55u8; 480 * 272 * 2];
        let mut invalid = retry;
        let viewport = Rect::new(20, 20, 440, 232);
        let mut retry_fb =
            Framebuffer::new(&mut retry, 480, 272, 960, axia_render::PixelFormat::Rgb565).unwrap();
        render_recovery(&mut retry_fb, viewport, true);
        let mut invalid_fb = Framebuffer::new(
            &mut invalid,
            480,
            272,
            960,
            axia_render::PixelFormat::Rgb565,
        )
        .unwrap();
        render_recovery(&mut invalid_fb, viewport, false);
        assert_ne!(retry, invalid);
        assert_eq!(&retry[..40], &[0x55; 40]);
        assert!(retry.iter().any(|&byte| byte != 0x55));
    }
    use axia_render::PixelFormat;
    #[test]
    fn representative_screens_match_raster_baselines() {
        let data = Telemetry {
            speed: Reading::valid(123),
            rpm: Reading::valid(4567),
            engine_temp: Reading::valid(105),
            voltage_tenths: Reading::valid(139),
            outside_temp: Reading::valid(-12),
            distance_tenths: Reading::valid(428),
            elapsed_seconds: Reading::valid(360_000),
            average_tenths: Reading::valid(678),
            day: 10,
            month: 12,
            year: 2026,
            hour: 15,
            minute: 21,
            clock_quality: Quality::Valid,
            status: Status::Warning,
        };
        for (screen, expected) in [
            (Screen::Home, 0x70bf4857f695bc17),
            (Screen::Engine, 0x341be3b749a9ab7f),
            (Screen::Trip, 0x7000c9c540b6afbc),
        ] {
            let mut bytes = [0u8; 480 * 190 * 2];
            let mut dashboard = Dashboard::new(Rect::new(0, 0, 480, 190));
            dashboard.event(Event::Select(screen));
            dashboard.update(data);
            dashboard.render(
                &mut Framebuffer::new(&mut bytes, 480, 190, 960, PixelFormat::Rgb565).unwrap(),
            );
            let checksum = bytes.iter().fold(0xcbf29ce484222325u64, |s, b| {
                (s ^ u64::from(*b)).wrapping_mul(0x100000001b3)
            });
            assert_eq!(checksum, expected, "screen {screen:?}");
        }
    }
    #[test]
    fn embedded_font_contains_numeric_fallbacks_and_units() {
        for size in [10, 12, 14, 20, 30, 32, 72] {
            for ch in "0123456789-.:?".chars() {
                assert!(
                    GLYPHS.iter().any(|g| g.size == size && g.code == ch as u32),
                    "missing {ch} at {size}"
                );
            }
        }
        for ch in "km/hV".chars() {
            assert!(GLYPHS.iter().any(|g| g.size == 12 && g.code == ch as u32));
        }
        assert!(GLYPHS.iter().any(|g| g.size == 20 && g.code == '°' as u32));
        for ch in "QUIKSILVER VELOCIDADE MOTOR BATERIA EXTERNA TRIP KM ROTAÇÃO TEMPERATURA TENSÃO DISTÂNCIA TEMPO MÉDIA SISTEMA NORMAL EM ALERTA INDISPONÍVEL PEUGEOT rpm km/h °C JAN FEV MAR ABR MAI JUN JUL AGO SET OUT NOV DEZ".chars() {
            assert!(
                GLYPHS.iter().any(|g| g.size == 10 && g.code == ch as u32),
                "missing {ch} at 10"
            );
        }
    }
    /// WCAG 2 relative luminance, in floating point for the host test only.
    fn luminance(color: Color) -> f64 {
        let linear = |channel: u8| {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                std::primitive::f64::powf((c + 0.055) / 1.055, 2.4)
            }
        };
        0.2126 * linear(color.0) + 0.7152 * linear(color.1) + 0.0722 * linear(color.2)
    }

    #[test]
    fn text_colors_keep_minimum_contrast_against_the_background() {
        let ratio = |color| (luminance(color) + 0.05) / (luminance(BACKGROUND) + 0.05);
        // Day and high contrast meet the WCAG AA ratio for small text. Night
        // trades some of it for less glare; 3.5 is a project floor, to be
        // revisited on the real display.
        for (theme, high_contrast, minimum) in [
            (Theme::Day, false, 4.5),
            (Theme::Night, false, 3.5),
            (Theme::Day, true, 7.0),
            (Theme::Night, true, 7.0),
        ] {
            let palette = Palette::new(theme, high_contrast);
            for color in [palette.white, palette.gray] {
                assert!(
                    ratio(color) >= minimum,
                    "{theme:?} {high_contrast}: {:.2}",
                    ratio(color)
                );
            }
        }
    }

    /// Columns, within the given area, holding any pixel that differs from the
    /// background: the first and last of them.
    fn ink_columns(
        pixels: &[u8],
        columns: core::ops::Range<usize>,
        rows: core::ops::Range<usize>,
    ) -> Option<(usize, usize)> {
        let background = [BACKGROUND.2, BACKGROUND.1, BACKGROUND.0];
        let mut inked = columns.filter(|&x| {
            rows.clone()
                .any(|y| pixels[(y * 480 + x) * 4..][..3] != background)
        });
        let first = inked.next()?;
        Some((first, inked.next_back().unwrap_or(first)))
    }

    #[test]
    fn speed_unit_is_never_drawn_over_the_value() {
        const SIZE: usize = 480 * 190 * 4;
        let viewport = Rect::new(0, 0, 480, 190);
        let canvas = |pixels: &mut [u8], draw: &dyn Fn(&mut Painter<'_, '_>)| {
            let mut fb = Framebuffer::new(pixels, 480, 190, 1920, PixelFormat::Xrgb8888).unwrap();
            fb.fill(viewport, BACKGROUND);
            draw(&mut Painter::new(&mut fb, viewport, Theme::Day, false));
        };
        let mut pixels = std::vec![0; SIZE];
        canvas(&mut pixels, &|p| p.text(200, 115, "km/h", 12, p.gray));
        let (left, right) = ink_columns(&pixels, 195..300, 112..135).unwrap();
        let unit_width = right - left;

        for speed in [0, 88, 188, 999, u16::MAX] {
            let reading = Reading::valid(speed);
            canvas(&mut pixels, &|p| {
                p.value(14, 61, reading, 72, 142);
            });
            let (_, value_end) = ink_columns(&pixels, 0..195, 61..140).unwrap();
            let mut dashboard = Dashboard::new(viewport);
            dashboard.update(Telemetry {
                speed: reading,
                ..Telemetry::default()
            });
            dashboard.render(
                &mut Framebuffer::new(&mut pixels, 480, 190, 1920, PixelFormat::Xrgb8888).unwrap(),
            );
            let (start, end) = ink_columns(&pixels, value_end + 1..195, 112..135).unwrap();
            assert!(start > value_end + 2, "speed {speed}: unit touches value");
            assert_eq!(end - start, unit_width, "speed {speed}: unit overlapped");
        }
    }

    #[test]
    fn navigation_and_idle() {
        let mut d = Dashboard::new(Rect::new(0, 0, 480, 190));
        assert_eq!(d.screen(), Screen::Home);
        d.event(Event::Previous);
        assert_eq!(d.screen(), Screen::Trip);
        d.event(Event::Home);
        let mut b = [0; 480 * 190 * 2];
        let mut f = Framebuffer::new(&mut b, 480, 190, 960, PixelFormat::Rgb565).unwrap();
        assert!(d.render(&mut f));
        assert!(!d.render(&mut f));
    }
    #[test]
    fn viewport_keeps_margins_black() {
        let mut d = Dashboard::new(Rect::new(0, 41, 480, 190));
        let mut b = [0; 480 * 272 * 4];
        let mut f = Framebuffer::new(&mut b, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap();
        d.render(&mut f);
        assert!(b[..480 * 41 * 4].iter().all(|v| *v == 0));
        assert!(b[480 * 231 * 4..].iter().all(|v| *v == 0));
        assert_eq!(&b[(41 * 480) * 4..(41 * 480) * 4 + 4], &[28, 26, 24, 0]);
    }
    #[test]
    fn partial_update_matches_full_redraw() {
        let viewport = Rect::new(0, 41, 480, 190);
        let mut a = [0u8; 480 * 272 * 4];
        let mut b = [0u8; 480 * 272 * 4];
        let mut partial = Dashboard::new(viewport);
        let mut full = Dashboard::new(viewport);
        let mut data = Telemetry::default();
        for screen in [Screen::Home, Screen::Engine, Screen::Trip] {
            partial.event(Event::Select(screen));
            full.event(Event::Select(screen));
            partial.update(data);
            full.update(data);
            partial.render(
                &mut Framebuffer::new(&mut a, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap(),
            );
            full.render(
                &mut Framebuffer::new(&mut b, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap(),
            );
            data.speed = Reading::valid(82);
            data.rpm = Reading::valid(2450);
            data.engine_temp = Reading::valid(89);
            data.voltage_tenths = Reading::valid(142);
            data.distance_tenths = Reading::valid(428);
            data.elapsed_seconds = Reading::valid(2280);
            partial.update(data);
            full.update(data);
            full.event(Event::ToggleTheme);
            full.event(Event::ToggleTheme);
            partial.render(
                &mut Framebuffer::new(&mut a, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap(),
            );
            full.render(
                &mut Framebuffer::new(&mut b, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap(),
            );
            assert_eq!(a, b);
            data = Telemetry::default();
        }
    }
    #[test]
    fn swipe_navigates_only_for_horizontal_gestures_in_viewport() {
        let viewport = Rect::new(0, 41, 480, 190);
        let mut swipe = Swipe::default();
        let mut dashboard = Dashboard::new(viewport);
        swipe.begin(viewport, 300, 100);
        dashboard.event(swipe.end(viewport, 200, 100).unwrap());
        assert_eq!(dashboard.screen(), Screen::Engine);
        swipe.begin(viewport, 100, 100);
        dashboard.event(swipe.end(viewport, 200, 100).unwrap());
        assert_eq!(dashboard.screen(), Screen::Home);
        swipe.begin(viewport, 100, 20);
        assert!(swipe.end(viewport, 200, 100).is_none());
        swipe.begin(viewport, 100, 100);
        assert!(swipe.end(viewport, 200, 240).is_none());
        swipe.begin(viewport, 100, 100);
        assert!(swipe.end(viewport, 120, 100).is_none());
        swipe.begin(viewport, 100, 100);
        assert!(swipe.end(viewport, 155, 180).is_none());
        swipe.begin(viewport, 100, 100);
        swipe.cancel();
        assert!(swipe.end(viewport, 200, 100).is_none());
    }
    #[test]
    fn multiple_viewport_changes_and_theme_preserve_pending_dirty_area() {
        let initial = Rect::new(0, 0, 100, 100);
        let final_view = Rect::new(300, 100, 180, 100);
        let mut a = [0u8; 480 * 272 * 4];
        let mut b = [0u8; 480 * 272 * 4];
        let mut changed = Dashboard::new(initial);
        changed
            .render(&mut Framebuffer::new(&mut a, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap());
        changed.set_viewport(Rect::new(140, 0, 100, 100));
        changed.set_viewport(final_view);
        changed.event(Event::ToggleTheme);
        changed.event(Event::Select(Screen::Trip));
        changed
            .render(&mut Framebuffer::new(&mut a, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap());
        let mut expected = Dashboard::new(final_view);
        expected.event(Event::ToggleTheme);
        expected.event(Event::Select(Screen::Trip));
        expected
            .render(&mut Framebuffer::new(&mut b, 480, 272, 1920, PixelFormat::Xrgb8888).unwrap());
        assert_eq!(a, b);
    }

    #[test]
    fn changing_each_field_matches_a_clean_redraw_even_for_large_values() {
        let viewport = Rect::new(0, 0, 480, 190);
        let setters: [fn(&mut Telemetry); 10] = [
            |d| d.speed = Reading::valid(u16::MAX),
            |d| d.rpm = Reading::valid(u16::MAX),
            |d| d.engine_temp = Reading::valid(i16::MIN),
            |d| d.voltage_tenths = Reading::valid(u16::MAX),
            |d| d.outside_temp = Reading::valid(i16::MIN),
            |d| d.distance_tenths = Reading::valid(u32::MAX),
            |d| d.elapsed_seconds = Reading::valid(u32::MAX),
            |d| d.average_tenths = Reading::valid(u16::MAX),
            |d| {
                d.year = u16::MAX;
                d.day = u8::MAX;
                d.month = 12;
                d.hour = u8::MAX;
                d.minute = u8::MAX;
                d.clock_quality = Quality::Valid;
            },
            |d| d.status = Status::Warning,
        ];
        for screen in [Screen::Home, Screen::Engine, Screen::Trip] {
            for (field, set) in setters.iter().enumerate() {
                for shrink in [false, true] {
                    let mut high = Telemetry::default();
                    set(&mut high);
                    let low = Telemetry::default();
                    let (before, after) = if shrink { (high, low) } else { (low, high) };
                    let mut actual = [0u8; 480 * 190 * 2];
                    let mut expected = [0u8; 480 * 190 * 2];
                    let mut partial = Dashboard::new(viewport);
                    partial.event(Event::Select(screen));
                    partial.update(before);
                    partial.render(
                        &mut Framebuffer::new(&mut actual, 480, 190, 960, PixelFormat::Rgb565)
                            .unwrap(),
                    );
                    partial.update(after);
                    partial.render(
                        &mut Framebuffer::new(&mut actual, 480, 190, 960, PixelFormat::Rgb565)
                            .unwrap(),
                    );
                    let mut clean = Dashboard::new(viewport);
                    clean.event(Event::Select(screen));
                    clean.update(after);
                    clean.render(
                        &mut Framebuffer::new(&mut expected, 480, 190, 960, PixelFormat::Rgb565)
                            .unwrap(),
                    );
                    assert!(
                        actual == expected,
                        "screen {screen:?}, field {field}, shrink {shrink}"
                    );
                }
            }
        }
    }
    #[test]
    fn partial_damage_matches_clean_frames_across_scaled_viewports() {
        const WIDTH: usize = 480;
        const HEIGHT: usize = 272;
        let changes: [fn(&mut Telemetry); 14] = [
            |d| d.speed = Reading::valid(u16::MAX),
            |d| d.rpm = Reading::valid(6_500),
            |d| d.engine_temp = Reading::valid(115),
            |d| d.voltage_tenths = Reading::valid(137),
            |d| d.outside_temp = Reading::valid(-12),
            |d| d.distance_tenths = Reading::valid(4_289),
            |d| d.elapsed_seconds = Reading::valid(12_345),
            |d| d.average_tenths = Reading::valid(732),
            |d| {
                d.day = 13;
                d.month = 12;
                d.year = 2026;
                d.hour = 23;
                d.minute = 59;
                d.clock_quality = Quality::Valid;
            },
            |d| d.status = Status::Warning,
            |d| {
                d.speed.quality = Quality::Stale;
                d.rpm.quality = Quality::Stale;
                d.engine_temp.quality = Quality::Stale;
                d.voltage_tenths.quality = Quality::Stale;
                d.outside_temp.quality = Quality::Stale;
                d.distance_tenths.quality = Quality::Stale;
                d.elapsed_seconds.quality = Quality::Stale;
                d.average_tenths.quality = Quality::Stale;
                d.clock_quality = Quality::Stale;
            },
            |d| {
                d.speed.quality = Quality::Invalid;
                d.rpm.quality = Quality::Invalid;
                d.engine_temp.quality = Quality::Invalid;
                d.voltage_tenths.quality = Quality::Invalid;
                d.outside_temp.quality = Quality::Invalid;
                d.distance_tenths.quality = Quality::Invalid;
                d.elapsed_seconds.quality = Quality::Invalid;
                d.average_tenths.quality = Quality::Invalid;
                d.clock_quality = Quality::Invalid;
            },
            |d| *d = Telemetry::default(),
            |d| d.status = Status::Normal,
        ];
        for format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
            let bpp = match format {
                PixelFormat::Rgb565 => 2,
                PixelFormat::Xrgb8888 => 4,
            };
            let stride = WIDTH * bpp + 8;
            for viewport in [
                Rect::new(0, 0, 480, 272),
                Rect::new(48, 27, 384, 218),
                Rect::new(17, 19, 319, 143),
                Rect::new(-37, -11, 384, 218),
            ] {
                for screen in [Screen::Home, Screen::Engine, Screen::Trip] {
                    for palette in 0..3 {
                        let mut actual = std::vec![0xa5; stride * HEIGHT];
                        let mut expected = actual.clone();
                        let mut partial = Dashboard::new(viewport);
                        partial.event(Event::Select(screen));
                        if palette == 1 {
                            partial.event(Event::ToggleTheme);
                        }
                        if palette == 2 {
                            partial.event(Event::ToggleContrast);
                        }
                        partial.render(
                            &mut Framebuffer::new(
                                &mut actual,
                                WIDTH as u32,
                                HEIGHT as u32,
                                stride,
                                format,
                            )
                            .unwrap(),
                        );
                        let mut data = Telemetry::default();
                        for (step, change) in changes.iter().enumerate() {
                            let before = actual.clone();
                            change(&mut data);
                            partial.update(data);
                            let damage = partial.render_damage(
                                &mut Framebuffer::new(
                                    &mut actual,
                                    WIDTH as u32,
                                    HEIGHT as u32,
                                    stride,
                                    format,
                                )
                                .unwrap(),
                            );
                            let mut clean = Dashboard::new(viewport);
                            clean.event(Event::Select(screen));
                            if palette == 1 {
                                clean.event(Event::ToggleTheme);
                            }
                            if palette == 2 {
                                clean.event(Event::ToggleContrast);
                            }
                            clean.update(data);
                            clean.render(
                                &mut Framebuffer::new(
                                    &mut expected,
                                    WIDTH as u32,
                                    HEIGHT as u32,
                                    stride,
                                    format,
                                )
                                .unwrap(),
                            );
                            assert!(actual == expected, "viewport {viewport:?}, screen {screen:?}, palette {palette}, step {step}, bpp {bpp}");
                            for y in 0..HEIGHT {
                                for x in 0..WIDTH {
                                    let offset = y * stride + x * bpp;
                                    if before[offset..offset + bpp] != actual[offset..offset + bpp]
                                    {
                                        let rect = damage.expect("changed pixels require damage");
                                        assert!(
                                            x as i64 >= i64::from(rect.x)
                                                && (x as i64)
                                                    < i64::from(rect.x) + i64::from(rect.w)
                                                && y as i64 >= i64::from(rect.y)
                                                && (y as i64)
                                                    < i64::from(rect.y) + i64::from(rect.h),
                                            "changed pixel outside damage: ({x}, {y}), {rect:?}"
                                        );
                                    }
                                }
                                assert!(actual[y * stride + WIDTH * bpp..(y + 1) * stride]
                                    .iter()
                                    .all(|&byte| byte == 0xa5));
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn mixed_navigation_and_viewport_changes_match_fresh_frames() {
        const WIDTH: usize = 240;
        const HEIGHT: usize = 136;
        let viewports = [
            Rect::new(0, 0, 240, 136),
            Rect::new(23, 11, 193, 109),
            Rect::new(-21, -13, 180, 110),
            Rect::new(250, 10, 80, 80),
            Rect::new(5, 30, 211, 71),
        ];
        let screens = [Screen::Home, Screen::Engine, Screen::Trip];
        for format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
            let bpp = match format {
                PixelFormat::Rgb565 => 2,
                PixelFormat::Xrgb8888 => 4,
            };
            let stride = WIDTH * bpp + 5;
            let mut actual = std::vec![0xa5; stride * HEIGHT];
            let mut dashboard = Dashboard::new(viewports[0]);
            let mut data = Telemetry::default();
            let mut screen = Screen::Home;
            let mut night = false;
            let mut contrast = false;
            for step in 0..48 {
                let before = actual.clone();
                // Accumulate several changes before rendering, as the kernel
                // does when events and telemetry arrive together.
                dashboard.set_viewport(viewports[(step + 2) % viewports.len()]);
                let viewport = viewports[(step * 3 + 1) % viewports.len()];
                dashboard.set_viewport(viewport);
                if step % 2 == 0 {
                    screen = screens[(step / 2) % screens.len()];
                    dashboard.event(Event::Select(screen));
                }
                if step % 3 == 0 {
                    night = !night;
                    dashboard.event(Event::ToggleTheme);
                }
                if step % 5 == 0 {
                    contrast = !contrast;
                    dashboard.event(Event::ToggleContrast);
                }
                data.speed = Reading::valid((step * 13) as u16);
                data.rpm = Reading::valid((step * 157) as u16);
                data.distance_tenths = Reading::valid((step * 101) as u32);
                data.status = if step % 4 == 0 {
                    Status::Warning
                } else {
                    Status::Normal
                };
                dashboard.update(data);
                let damage = dashboard.render_damage(
                    &mut Framebuffer::new(&mut actual, WIDTH as u32, HEIGHT as u32, stride, format)
                        .unwrap(),
                );

                let mut expected = std::vec![0xa5; stride * HEIGHT];
                let mut clean = Dashboard::new(viewport);
                clean.event(Event::Select(screen));
                if night {
                    clean.event(Event::ToggleTheme);
                }
                if contrast {
                    clean.event(Event::ToggleContrast);
                }
                clean.update(data);
                clean.render(
                    &mut Framebuffer::new(
                        &mut expected,
                        WIDTH as u32,
                        HEIGHT as u32,
                        stride,
                        format,
                    )
                    .unwrap(),
                );
                assert_eq!(
                    actual, expected,
                    "step={step} viewport={viewport:?} bpp={bpp}"
                );
                for y in 0..HEIGHT {
                    for x in 0..WIDTH {
                        let offset = y * stride + x * bpp;
                        if before[offset..offset + bpp] != actual[offset..offset + bpp] {
                            let rect = damage.expect("changed pixels require damage");
                            assert!(
                                x as i64 >= i64::from(rect.x)
                                    && (x as i64) < i64::from(rect.x) + i64::from(rect.w)
                                    && y as i64 >= i64::from(rect.y)
                                    && (y as i64) < i64::from(rect.y) + i64::from(rect.h),
                                "step={step}, changed pixel ({x}, {y}) outside {rect:?}"
                            );
                        }
                    }
                    assert!(actual[y * stride + WIDTH * bpp..(y + 1) * stride]
                        .iter()
                        .all(|&byte| byte == 0xa5));
                }
            }
        }
    }
    #[test]
    fn numeric_values_shrink_to_fit_before_using_placeholder() {
        assert_eq!(fitted_size("90", 32, 42), Some(32));
        assert!(fitted_size("100", 32, 42).is_some());
        assert!(fitted_size("4294967295.5", 32, 125).is_some());
        assert_eq!(fitted_size("12345678901234567890", 32, 22), None);
    }

    #[test]
    fn extreme_viewports_do_not_overflow_or_write_outside_framebuffer() {
        for viewport in [
            Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
            Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
            Rect::new(-100, -100, 700, 400),
            Rect::new(200, 80, u32::MAX, 100),
            Rect::new(0, 0, 0, 0),
        ] {
            let mut storage = [0x55u8; 32 + 480 * 190 * 2 + 32];
            let data = Telemetry {
                speed: Reading::valid(150),
                ..Telemetry::default()
            };
            let mut dashboard = Dashboard::new(viewport);
            dashboard.update(data);
            let mut fb = Framebuffer::new(
                &mut storage[32..32 + 480 * 190 * 2],
                480,
                190,
                960,
                PixelFormat::Rgb565,
            )
            .unwrap();
            assert!(dashboard.render(&mut fb));
            dashboard.update(Telemetry::default());
            dashboard.render(&mut fb);
            let mut expected = [0u8; 480 * 190 * 2];
            let mut clean = Dashboard::new(viewport);
            clean.render(
                &mut Framebuffer::new(&mut expected, 480, 190, 960, PixelFormat::Rgb565).unwrap(),
            );
            assert!(
                storage[32..32 + 480 * 190 * 2] == expected,
                "viewport {viewport:?}"
            );
            assert_eq!(&storage[..32], &[0x55; 32]);
            assert_eq!(&storage[32 + 480 * 190 * 2..], &[0x55; 32]);
        }
    }
}
