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
        Self::new(x, y, (r - i64::from(x)) as u32, (b - i64::from(y)) as u32)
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
    pub fn line(&mut self, mut x: i32, mut y: i32, x1: i32, y1: i32, c: Color) {
        let dx = (x1 - x).abs();
        let dy = -(y1 - y).abs();
        let sx = if x < x1 { 1 } else { -1 };
        let sy = if y < y1 { 1 } else { -1 };
        let mut e = dx + dy;
        loop {
            self.pixel(x, y, c);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * e;
            if e2 >= dy {
                e += dy;
                x += sx
            }
            if e2 <= dx {
                e += dx;
                y += sy
            }
        }
    }
    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        if r < 0 {
            return;
        }
        for y in -r..=r {
            for x in -r..=r {
                if x * x + y * y <= r * r {
                    self.pixel(cx + x, cy + y, c)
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
}
