#![no_std]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }
    pub fn intersect(self, other: Self) -> Self {
        let x = i64::from(self.x).max(i64::from(other.x));
        let y = i64::from(self.y).max(i64::from(other.y));
        let r =
            (i64::from(self.x) + i64::from(self.w)).min(i64::from(other.x) + i64::from(other.w));
        let b =
            (i64::from(self.y) + i64::from(self.h)).min(i64::from(other.y) + i64::from(other.h));
        Self::new(
            x as i32,
            y as i32,
            (r - x).max(0) as u32,
            (b - y).max(0) as u32,
        )
    }
    /// Bounding rectangle; dimensions saturate when the exact span cannot fit
    /// in u32. Framebuffer-visible coordinates remain covered on that axis.
    pub fn union(self, other: Self) -> Self {
        if self.w == 0 || self.h == 0 {
            return other;
        }
        if other.w == 0 || other.h == 0 {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let r =
            (i64::from(self.x) + i64::from(self.w)).max(i64::from(other.x) + i64::from(other.w));
        let b =
            (i64::from(self.y) + i64::from(self.h)).max(i64::from(other.y) + i64::from(other.h));
        Self::new(
            x,
            y,
            u32::try_from(r - i64::from(x)).unwrap_or(u32::MAX),
            u32::try_from(b - i64::from(y)).unwrap_or(u32::MAX),
        )
    }
}
#[derive(Clone, Copy)]
pub enum PixelFormat {
    Rgb565,
    Xrgb8888,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Color(pub u8, pub u8, pub u8);

pub struct Framebuffer<'a> {
    data: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    format: PixelFormat,
    clip: Rect,
}
impl<'a> Framebuffer<'a> {
    pub fn new(
        data: &'a mut [u8],
        width: u32,
        height: u32,
        stride: usize,
        format: PixelFormat,
    ) -> Option<Self> {
        let bpp = match format {
            PixelFormat::Rgb565 => 2,
            PixelFormat::Xrgb8888 => 4,
        };
        if width > i32::MAX as u32
            || height > i32::MAX as u32
            || (width as usize).checked_mul(bpp)? > stride
            || stride.checked_mul(height as usize)? > data.len()
        {
            return None;
        }
        Some(Self {
            data,
            width,
            height,
            stride,
            format,
            clip: Rect::new(0, 0, width, height),
        })
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
    pub fn clip(&self) -> Rect {
        self.clip
    }
    pub fn set_clip(&mut self, clip: Rect) {
        self.clip = self.bounds().intersect(clip);
    }
    pub fn pixel(&mut self, x: i32, y: i32, c: Color) {
        if x < self.clip.x
            || y < self.clip.y
            || i64::from(x) >= i64::from(self.clip.x) + i64::from(self.clip.w)
            || i64::from(y) >= i64::from(self.clip.y) + i64::from(self.clip.h)
        {
            return;
        }
        let bpp = match self.format {
            PixelFormat::Rgb565 => 2,
            PixelFormat::Xrgb8888 => 4,
        };
        let i = y as usize * self.stride + x as usize * bpp;
        match self.format {
            PixelFormat::Rgb565 => {
                let v = ((c.0 as u16 >> 3) << 11) | ((c.1 as u16 >> 2) << 5) | (c.2 as u16 >> 3);
                self.data[i..i + 2].copy_from_slice(&v.to_le_bytes());
            }
            PixelFormat::Xrgb8888 => self.data[i..i + 4].copy_from_slice(&[c.2, c.1, c.0, 0]),
        }
    }
    /// Composite an RGB color over the existing pixel using straight alpha.
    /// Alpha 0 leaves the pixel unchanged; alpha 255 replaces it. For RGB565,
    /// the destination is expanded to RGB888 before compositing and quantized back.
    pub fn blend_pixel(&mut self, x: i32, y: i32, c: Color, alpha: u8) {
        if alpha == 0
            || x < self.clip.x
            || y < self.clip.y
            || i64::from(x) >= i64::from(self.clip.x) + i64::from(self.clip.w)
            || i64::from(y) >= i64::from(self.clip.y) + i64::from(self.clip.h)
        {
            return;
        }
        if alpha == 255 {
            self.pixel(x, y, c);
            return;
        }
        let bpp = match self.format {
            PixelFormat::Rgb565 => 2,
            PixelFormat::Xrgb8888 => 4,
        };
        let i = y as usize * self.stride + x as usize * bpp;
        let background = match self.format {
            PixelFormat::Rgb565 => {
                let value = u16::from_le_bytes([self.data[i], self.data[i + 1]]);
                let r = ((value >> 11) & 31) as u8;
                let g = ((value >> 5) & 63) as u8;
                let b = (value & 31) as u8;
                Color(
                    (r << 3) | (r >> 2),
                    (g << 2) | (g >> 4),
                    (b << 3) | (b >> 2),
                )
            }
            PixelFormat::Xrgb8888 => Color(self.data[i + 2], self.data[i + 1], self.data[i]),
        };
        let blend = |fg: u8, bg: u8| -> u8 {
            ((u32::from(fg) * u32::from(alpha) + u32::from(bg) * (255 - u32::from(alpha)) + 127)
                / 255) as u8
        };
        self.pixel(
            x,
            y,
            Color(
                blend(c.0, background.0),
                blend(c.1, background.1),
                blend(c.2, background.2),
            ),
        );
    }
    /// Composite a rectangle, restricted by the active clipping region.
    pub fn blend_fill(&mut self, rect: Rect, c: Color, alpha: u8) {
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            self.fill(rect, c);
            return;
        }
        let r = self.clip.intersect(rect);
        for y in r.y..r.y + r.h as i32 {
            for x in r.x..r.x + r.w as i32 {
                self.blend_pixel(x, y, c, alpha);
            }
        }
    }
    pub fn fill(&mut self, rect: Rect, c: Color) {
        let r = self.clip.intersect(rect);
        for y in r.y..r.y + r.h as i32 {
            for x in r.x..r.x + r.w as i32 {
                self.pixel(x, y, c);
            }
        }
    }
    /// Draw a clipped Bresenham line. Work is bounded by the clip's extent,
    /// even when endpoints are far outside the framebuffer.
    pub fn line(&mut self, x: i32, y: i32, x1: i32, y1: i32, c: Color) {
        if self.clip.w == 0 || self.clip.h == 0 {
            return;
        }
        let dx = (i64::from(x1) - i64::from(x)).unsigned_abs();
        let dy = (i64::from(y1) - i64::from(y)).unsigned_abs();
        if dx == 0 && dy == 0 {
            self.pixel(x, y, c);
            return;
        }
        let sx = if x < x1 { 1i64 } else { -1 };
        let sy = if y < y1 { 1i64 } else { -1 };
        // Restrict the major-axis step range before evaluating any pixels.
        let (start, end, major, minor, horizontal) = if dx >= dy {
            (i64::from(x), i64::from(self.clip.x), dx, dy, true)
        } else {
            (i64::from(y), i64::from(self.clip.y), dy, dx, false)
        };
        let direction = if horizontal { sx } else { sy };
        let length = if horizontal { self.clip.w } else { self.clip.h };
        let last = end + i64::from(length) - 1;
        let (first_step, last_step) = if direction > 0 {
            (end - start, last - start)
        } else {
            (start - last, start - end)
        };
        let first_step = first_step.max(0) as u64;
        let last_step = last_step.min(major as i64);
        if last_step < 0 || first_step > last_step as u64 {
            return;
        }
        for step in first_step..=last_step as u64 {
            // Values are at most u32::MAX, so this product and rounding fit u64.
            let offset = (minor * step + major / 2) / major;
            let (px, py) = if horizontal {
                (
                    i64::from(x) + sx * step as i64,
                    i64::from(y) + sy * offset as i64,
                )
            } else {
                (
                    i64::from(x) + sx * offset as i64,
                    i64::from(y) + sy * step as i64,
                )
            };
            // Both coordinates lie between i32 endpoints.
            self.pixel(px as i32, py as i32, c);
        }
    }
    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        if r < 0 || self.clip.w == 0 || self.clip.h == 0 {
            return;
        }
        let radius = i64::from(r);
        let left = (i64::from(cx) - radius).max(i64::from(self.clip.x));
        let top = (i64::from(cy) - radius).max(i64::from(self.clip.y));
        let right =
            (i64::from(cx) + radius).min(i64::from(self.clip.x) + i64::from(self.clip.w) - 1);
        let bottom =
            (i64::from(cy) + radius).min(i64::from(self.clip.y) + i64::from(self.clip.h) - 1);
        let square = i128::from(radius) * i128::from(radius);
        for y in top..=bottom {
            for x in left..=right {
                let dx = i128::from(x - i64::from(cx));
                let dy = i128::from(y - i64::from(cy));
                if dx * dx + dy * dy <= square {
                    self.pixel(x as i32, y as i32, c)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipping_and_stride() {
        let mut bytes = [0xaa; 32];
        {
            let mut fb = Framebuffer::new(&mut bytes, 3, 2, 16, PixelFormat::Xrgb8888).unwrap();
            fb.set_clip(Rect::new(1, 0, 1, 2));
            fb.fill(Rect::new(-10, -10, 30, 30), Color(1, 2, 3));
        }
        assert_eq!(&bytes[4..8], &[3, 2, 1, 0]);
        assert_eq!(&bytes[20..24], &[3, 2, 1, 0]);
        assert_eq!(bytes[0], 0xaa);
        assert_eq!(bytes[12], 0xaa);
    }
    #[test]
    fn rgb565() {
        let mut b = [0; 2];
        let mut f = Framebuffer::new(&mut b, 1, 1, 2, PixelFormat::Rgb565).unwrap();
        f.pixel(0, 0, Color(255, 0, 0));
        assert_eq!(b, [0, 248]);
    }
    #[test]
    fn alpha_blends_over_existing_pixels_and_honors_clipping() {
        let mut bytes = [0x77; 16];
        {
            let mut fb = Framebuffer::new(&mut bytes, 2, 1, 16, PixelFormat::Xrgb8888).unwrap();
            fb.pixel(0, 0, Color(0, 0, 255));
            fb.pixel(1, 0, Color(5, 6, 7));
            fb.set_clip(Rect::new(0, 0, 1, 1));
            fb.blend_fill(Rect::new(-1, 0, 4, 1), Color(255, 0, 0), 128);
            fb.blend_pixel(0, 0, Color(0, 255, 0), 0);
            fb.blend_pixel(-1, 0, Color(255, 255, 255), 128);
        }
        assert_eq!(&bytes[..4], &[127, 0, 128, 0]);
        assert_eq!(&bytes[4..8], &[7, 6, 5, 0]);
        assert_eq!(&bytes[8..], &[0x77; 8]);
    }
    #[test]
    fn alpha_blends_rgb565_and_opaque_replaces() {
        let mut bytes = [0; 2];
        let mut fb = Framebuffer::new(&mut bytes, 1, 1, 2, PixelFormat::Rgb565).unwrap();
        fb.pixel(0, 0, Color(0, 0, 255));
        fb.blend_pixel(0, 0, Color(255, 0, 0), 128);
        assert_eq!(fb.data, &[0x0f, 0x80]);
        fb.blend_pixel(0, 0, Color(0, 255, 0), 255);
        assert_eq!(fb.data, &[0xe0, 0x07]);
    }

    #[test]
    fn clipped_lines_match_reference_bresenham_in_all_directions() {
        for x0 in -2i32..=6 {
            for y0 in -2i32..=6 {
                for x1 in -2i32..=6 {
                    for y1 in -2i32..=6 {
                        let mut actual = [0u8; 5 * 5 * 2];
                        let mut expected = [0u8; 5 * 5 * 2];
                        let color = Color(255, 255, 255);
                        let mut fb =
                            Framebuffer::new(&mut actual, 5, 5, 10, PixelFormat::Rgb565).unwrap();
                        fb.set_clip(Rect::new(1, 1, 3, 3));
                        fb.line(x0, y0, x1, y1, color);
                        let mut reference =
                            Framebuffer::new(&mut expected, 5, 5, 10, PixelFormat::Rgb565).unwrap();
                        reference.set_clip(Rect::new(1, 1, 3, 3));
                        let (mut x, mut y) = (x0, y0);
                        let dx = (x1 - x).abs();
                        let dy = -(y1 - y).abs();
                        let sx = if x < x1 { 1 } else { -1 };
                        let sy = if y < y1 { 1 } else { -1 };
                        let mut error = dx + dy;
                        loop {
                            reference.pixel(x, y, color);
                            if x == x1 && y == y1 {
                                break;
                            }
                            let doubled = 2 * error;
                            if doubled >= dy {
                                error += dy;
                                x += sx;
                            }
                            if doubled <= dx {
                                error += dx;
                                y += sy;
                            }
                        }
                        assert_eq!(actual, expected, "({x0},{y0}) to ({x1},{y1})");
                    }
                }
            }
        }
    }

    #[test]
    fn extreme_primitives_remain_clipped_and_do_not_overflow() {
        let mut bytes = [0u8; 4 * 4 * 2];
        let mut fb = Framebuffer::new(&mut bytes, 4, 4, 8, PixelFormat::Rgb565).unwrap();
        fb.set_clip(Rect::new(1, 1, 2, 2));
        fb.line(i32::MIN, i32::MIN, i32::MAX, i32::MAX, Color(255, 255, 255));
        assert_eq!(&fb.data[10..12], &[255, 255]);
        assert_eq!(&fb.data[20..22], &[255, 255]);
        fb.circle(i32::MAX, 1, i32::MAX, Color(255, 0, 0));
        assert_eq!(&fb.data[10..12], &[0, 248]);
        assert_eq!(&fb.data[0..2], &[0, 0]);
        fb.line(i32::MIN, i32::MAX, i32::MIN, i32::MIN, Color(255, 255, 255));
        fb.circle(i32::MIN, i32::MIN, i32::MAX, Color(255, 255, 255));
    }

    #[test]
    fn clipped_circles_match_geometric_reference() {
        for cy in -3..=7 {
            for cx in -3..=7 {
                for radius in 0..=6 {
                    let mut actual = [0u8; 5 * 5 * 2];
                    let mut fb =
                        Framebuffer::new(&mut actual, 5, 5, 10, PixelFormat::Rgb565).unwrap();
                    fb.set_clip(Rect::new(1, 1, 3, 3));
                    fb.circle(cx, cy, radius, Color(255, 255, 255));
                    for y in 0..5i32 {
                        for x in 0..5i32 {
                            let inside = (1..4).contains(&x)
                                && (1..4).contains(&y)
                                && (x - cx).pow(2) + (y - cy).pow(2) <= radius.pow(2);
                            let offset = (y as usize * 5 + x as usize) * 2;
                            assert_eq!(
                                actual[offset] == 255,
                                inside,
                                "center ({cx},{cy}), radius {radius}, pixel ({x},{y})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn enormous_rectangle_union_saturates_instead_of_wrapping() {
        let a = Rect::new(i32::MIN, i32::MIN, 1, 1);
        let b = Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX);
        assert_eq!(
            a.union(b),
            Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX)
        );
    }
}
