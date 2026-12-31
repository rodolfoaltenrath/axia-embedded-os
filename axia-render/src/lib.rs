#![no_std]

pub mod pitched;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskError {
    InvalidStride,
    DimensionsOverflow,
    BufferTooSmall,
}

/// Invalid source layout for a framebuffer image copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlitError {
    InvalidStride,
    DimensionsOverflow,
    BufferTooSmall,
}

// Pixel-center coverage of a rectangle whose quarter-circle corners have the
// same radius. Coordinates and extents use i64 to accommodate extreme inputs.
#[cfg(test)]
fn rounded_contains(x: i64, y: i64, bounds: (i64, i64, i64, i64), radius: u32) -> bool {
    let (left, top, right, bottom) = bounds;
    if x < left || x >= right || y < top || y >= bottom {
        return false;
    }
    if radius == 0 {
        return true;
    }
    let r = i64::from(radius);
    let px = x * 2 + 1;
    let py = y * 2 + 1;
    let dx = if px < (left + r) * 2 {
        (left + r) * 2 - px
    } else if px > (right - r) * 2 {
        px - (right - r) * 2
    } else {
        0
    } as u64;
    let dy = if py < (top + r) * 2 {
        (top + r) * 2 - py
    } else if py > (bottom - r) * 2 {
        py - (bottom - r) * 2
    } else {
        0
    } as u64;
    let diameter = u64::from(radius) * 2;
    // Each square fits u64; subtracting avoids overflow in the sum.
    dy <= diameter && dx <= diameter && dx * dx <= diameter * diameter - dy * dy
}

// Horizontal interval [left, right) covered on this pixel-center row.
// The radius is already clamped to half of both dimensions.
fn rounded_span(bounds: (i64, i64, i64, i64), radius: u32, y: i64) -> Option<(i64, i64)> {
    let (left, top, right, bottom) = bounds;
    if y < top || y >= bottom {
        return None;
    }
    let r = i64::from(radius);
    let py = y * 2 + 1;
    let dy = if py < (top + r) * 2 {
        (top + r) * 2 - py
    } else if py > (bottom - r) * 2 {
        py - (bottom - r) * 2
    } else {
        0
    } as u64;
    let diameter = u64::from(radius) * 2;
    let half_width = (diameter * diameter - dy * dy).isqrt();
    // ceil((diameter - half_width - 1) / 2) for integer centers.
    let inset = ((diameter - half_width) / 2) as i64;
    Some((left + inset, right - inset))
}

pub struct Framebuffer<'a> {
    data: &'a mut [u8],
    width: u32,
    height: u32,
    stride: usize,
    format: PixelFormat,
    clip: Rect,
}
impl<'a> Framebuffer<'a> {
    /// Construct a retained surface with byte stride. Only bytes through the
    /// final visible pixel are required; padding after the last row is optional.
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
        if width > i32::MAX as u32 || height > i32::MAX as u32 {
            return None;
        }
        let row_bytes = (width as usize).checked_mul(bpp)?;
        if row_bytes > stride {
            return None;
        }
        let required = if width == 0 || height == 0 {
            0
        } else {
            (height as usize - 1)
                .checked_mul(stride)?
                .checked_add(row_bytes)?
        };
        if required > data.len() {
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
        if r.w == 0 || r.h == 0 {
            return;
        }
        let a = u32::from(alpha);
        let inverse = 255 - a;
        let foreground = [u32::from(c.0) * a, u32::from(c.1) * a, u32::from(c.2) * a];
        let blend = |fg: u32, bg: u8| ((fg + u32::from(bg) * inverse + 127) / 255) as u8;
        match self.format {
            PixelFormat::Rgb565 => {
                for y in r.y as usize..r.y as usize + r.h as usize {
                    let start = y * self.stride + r.x as usize * 2;
                    for pixel in self.data[start..start + r.w as usize * 2]
                        .as_chunks_mut::<2>()
                        .0
                    {
                        let value = u16::from_le_bytes(*pixel);
                        let red = ((value >> 11) & 31) as u8;
                        let green = ((value >> 5) & 63) as u8;
                        let blue = (value & 31) as u8;
                        let red = blend(foreground[0], (red << 3) | (red >> 2));
                        let green = blend(foreground[1], (green << 2) | (green >> 4));
                        let blue = blend(foreground[2], (blue << 3) | (blue >> 2));
                        let encoded = ((u16::from(red) >> 3) << 11)
                            | ((u16::from(green) >> 2) << 5)
                            | (u16::from(blue) >> 3);
                        *pixel = encoded.to_le_bytes();
                    }
                }
            }
            PixelFormat::Xrgb8888 => {
                for y in r.y as usize..r.y as usize + r.h as usize {
                    let start = y * self.stride + r.x as usize * 4;
                    for pixel in self.data[start..start + r.w as usize * 4]
                        .as_chunks_mut::<4>()
                        .0
                    {
                        *pixel = [
                            blend(foreground[2], pixel[0]),
                            blend(foreground[1], pixel[1]),
                            blend(foreground[0], pixel[2]),
                            0,
                        ];
                    }
                }
            }
        }
    }
    pub fn fill(&mut self, rect: Rect, c: Color) {
        let r = self.clip.intersect(rect);
        if r.w == 0 || r.h == 0 {
            return;
        }
        // The nonempty intersection is inside the validated framebuffer.
        // Encode the color once and preserve any padding at the end of a row.
        match self.format {
            PixelFormat::Rgb565 => {
                let value =
                    ((c.0 as u16 >> 3) << 11) | ((c.1 as u16 >> 2) << 5) | (c.2 as u16 >> 3);
                let encoded = value.to_le_bytes();
                for y in r.y as usize..r.y as usize + r.h as usize {
                    let start = y * self.stride + r.x as usize * 2;
                    for pixel in self.data[start..start + r.w as usize * 2]
                        .as_chunks_mut::<2>()
                        .0
                    {
                        pixel.copy_from_slice(&encoded);
                    }
                }
            }
            PixelFormat::Xrgb8888 => {
                let encoded = [c.2, c.1, c.0, 0];
                for y in r.y as usize..r.y as usize + r.h as usize {
                    let start = y * self.stride + r.x as usize * 4;
                    for pixel in self.data[start..start + r.w as usize * 4]
                        .as_chunks_mut::<4>()
                        .0
                    {
                        pixel.copy_from_slice(&encoded);
                    }
                }
            }
        }
    }
    /// Fill a rectangle with circular corners. Radius is clamped to half the
    /// width and height. Pixel centers define the corner coverage.
    pub fn fill_rounded(&mut self, rect: Rect, radius: u32, color: Color) {
        self.rounded(rect, radius, None, color);
    }

    /// Draw the inside border of a rounded rectangle. A thickness of zero is
    /// a no-op; a thickness covering the interior fills the entire shape.
    pub fn stroke_rounded(&mut self, rect: Rect, radius: u32, thickness: u32, color: Color) {
        if thickness != 0 {
            self.rounded(rect, radius, Some(thickness), color);
        }
    }

    fn rounded(&mut self, rect: Rect, radius: u32, thickness: Option<u32>, color: Color) {
        let clipped = self.clip.intersect(rect);
        if clipped.w == 0 || clipped.h == 0 {
            return;
        }
        let left = i64::from(rect.x);
        let top = i64::from(rect.y);
        let right = left + i64::from(rect.w);
        let bottom = top + i64::from(rect.h);
        let outer = (left, top, right, bottom);
        let radius = radius.min(rect.w / 2).min(rect.h / 2);
        let inner = thickness.and_then(|thickness| {
            let inset = i64::from(thickness);
            let inner = (left + inset, top + inset, right - inset, bottom - inset);
            if inner.0 >= inner.2 || inner.1 >= inner.3 {
                None
            } else {
                Some((inner, radius.saturating_sub(thickness)))
            }
        });
        let end_y = i64::from(clipped.y) + i64::from(clipped.h);
        let clip_left = i64::from(clipped.x);
        let clip_right = clip_left + i64::from(clipped.w);
        for y in i64::from(clipped.y)..end_y {
            let (row_left, row_right) = rounded_span(outer, radius, y).expect("clipped row");
            let start = row_left.max(clip_left);
            let end = row_right.min(clip_right);
            if start >= end {
                continue;
            }
            let cut = inner.and_then(|(bounds, radius)| rounded_span(bounds, radius, y));
            let (cut_start, cut_end) = cut.map_or((end, end), |(left, right)| {
                (left.clamp(start, end), right.clamp(start, end))
            });
            for (left, right) in [(start, cut_start), (cut_end, end)] {
                if left < right {
                    self.fill(
                        Rect::new(left as i32, y as i32, (right - left) as u32, 1),
                        color,
                    );
                }
            }
        }
    }

    /// Copy an opaque image at `(x, y)`, converting RGB565 and XRGB8888 as
    /// needed. Rows may contain padding; the unused X byte is ignored on input
    /// and set to zero on output. The entire source layout is validated before
    /// writing, even when the destination is clipped away. Empty images are
    /// accepted without reading the source or checking its stride.
    pub fn blit_image(
        &mut self,
        x: i32,
        y: i32,
        size: (u32, u32),
        stride: usize,
        source_format: PixelFormat,
        source: &[u8],
    ) -> Result<(), BlitError> {
        let (width, height) = size;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let source_bpp = match source_format {
            PixelFormat::Rgb565 => 2,
            PixelFormat::Xrgb8888 => 4,
        };
        let row_bytes = usize::try_from(width)
            .ok()
            .and_then(|width| width.checked_mul(source_bpp))
            .ok_or(BlitError::DimensionsOverflow)?;
        if stride < row_bytes {
            return Err(BlitError::InvalidStride);
        }
        let rows = usize::try_from(height - 1).map_err(|_| BlitError::DimensionsOverflow)?;
        let needed = rows
            .checked_mul(stride)
            .and_then(|bytes| bytes.checked_add(row_bytes))
            .ok_or(BlitError::DimensionsOverflow)?;
        if source.len() < needed {
            return Err(BlitError::BufferTooSmall);
        }
        let region = self.clip.intersect(Rect::new(x, y, width, height));
        if region.w == 0 || region.h == 0 {
            return Ok(());
        }
        let source_x = (i64::from(region.x) - i64::from(x)) as usize;
        let source_y = (i64::from(region.y) - i64::from(y)) as usize;
        let target_bpp = match self.format {
            PixelFormat::Rgb565 => 2,
            PixelFormat::Xrgb8888 => 4,
        };
        let count = region.w as usize;
        for row in 0..region.h as usize {
            let src = (source_y + row) * stride + source_x * source_bpp;
            let dst = (region.y as usize + row) * self.stride + region.x as usize * target_bpp;
            let source_row = &source[src..src + count * source_bpp];
            let target_row = &mut self.data[dst..dst + count * target_bpp];
            match (source_format, self.format) {
                (PixelFormat::Rgb565, PixelFormat::Rgb565) => {
                    target_row.copy_from_slice(source_row);
                }
                (PixelFormat::Xrgb8888, PixelFormat::Xrgb8888) => {
                    for (source, target) in source_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(target_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        target.copy_from_slice(&[source[0], source[1], source[2], 0]);
                    }
                }
                (PixelFormat::Rgb565, PixelFormat::Xrgb8888) => {
                    for (source, target) in source_row
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .zip(target_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        let value = u16::from_le_bytes([source[0], source[1]]);
                        let r = ((value >> 11) & 31) as u8;
                        let g = ((value >> 5) & 63) as u8;
                        let b = (value & 31) as u8;
                        target.copy_from_slice(&[
                            (b << 3) | (b >> 2),
                            (g << 2) | (g >> 4),
                            (r << 3) | (r >> 2),
                            0,
                        ]);
                    }
                }
                (PixelFormat::Xrgb8888, PixelFormat::Rgb565) => {
                    for (source, target) in source_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(target_row.as_chunks_mut::<2>().0.iter_mut())
                    {
                        let value = ((u16::from(source[2]) >> 3) << 11)
                            | ((u16::from(source[1]) >> 2) << 5)
                            | (u16::from(source[0]) >> 3);
                        target.copy_from_slice(&value.to_le_bytes());
                    }
                }
            }
        }
        Ok(())
    }

    /// Composite straight-alpha RGBA8888 bytes over the framebuffer. Source
    /// pixels are in R, G, B, A byte order and `stride` is measured in bytes.
    /// The complete source layout is validated before any destination write,
    /// including when the image lies outside the clip. An empty image is a
    /// no-op. File decoding and premultiplied-alpha input are not supported.
    pub fn blit_rgba(
        &mut self,
        x: i32,
        y: i32,
        size: (u32, u32),
        stride: usize,
        source: &[u8],
    ) -> Result<(), BlitError> {
        let (width, height) = size;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let row_bytes = usize::try_from(width)
            .ok()
            .and_then(|width| width.checked_mul(4))
            .ok_or(BlitError::DimensionsOverflow)?;
        if stride < row_bytes {
            return Err(BlitError::InvalidStride);
        }
        let rows = usize::try_from(height - 1).map_err(|_| BlitError::DimensionsOverflow)?;
        let needed = rows
            .checked_mul(stride)
            .and_then(|bytes| bytes.checked_add(row_bytes))
            .ok_or(BlitError::DimensionsOverflow)?;
        if source.len() < needed {
            return Err(BlitError::BufferTooSmall);
        }
        let region = self.clip.intersect(Rect::new(x, y, width, height));
        if region.w == 0 || region.h == 0 {
            return Ok(());
        }
        let source_x = (i64::from(region.x) - i64::from(x)) as usize;
        let source_y = (i64::from(region.y) - i64::from(y)) as usize;
        for row in 0..region.h as usize {
            let start = (source_y + row) * stride + source_x * 4;
            let pixels = &source[start..start + region.w as usize * 4];
            for (column, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                self.blend_pixel(
                    region.x + column as i32,
                    region.y + row as i32,
                    Color(pixel[0], pixel[1], pixel[2]),
                    pixel[3],
                );
            }
        }
        Ok(())
    }

    /// Composite an 8-bit alpha mask (for example, an icon) at `(x, y)`.
    /// `stride` is measured in bytes. Validates the entire mask before any
    /// pixel is changed, including when the destination is clipped away.
    pub fn blit_mask(
        &mut self,
        x: i32,
        y: i32,
        size: (u32, u32),
        stride: usize,
        mask: &[u8],
        color: Color,
    ) -> Result<(), MaskError> {
        let (width, height) = size;
        let width_usize = usize::try_from(width).map_err(|_| MaskError::DimensionsOverflow)?;
        if width == 0 || height == 0 {
            return Ok(());
        }
        if stride < width_usize {
            return Err(MaskError::InvalidStride);
        }
        let rows = usize::try_from(height - 1).map_err(|_| MaskError::DimensionsOverflow)?;
        let needed = rows
            .checked_mul(stride)
            .and_then(|n| n.checked_add(width_usize))
            .ok_or(MaskError::DimensionsOverflow)?;
        if mask.len() < needed {
            return Err(MaskError::BufferTooSmall);
        }
        let region = self.clip.intersect(Rect::new(x, y, width, height));
        if region.w == 0 || region.h == 0 {
            return Ok(());
        }
        let source_x = (i64::from(region.x) - i64::from(x)) as usize;
        let source_y = (i64::from(region.y) - i64::from(y)) as usize;
        let width = region.w as usize;
        let blend = |fg: u8, bg: u8, alpha: u8| -> u8 {
            let a = u32::from(alpha);
            ((u32::from(fg) * a + u32::from(bg) * (255 - a) + 127) / 255) as u8
        };
        match self.format {
            PixelFormat::Rgb565 => {
                let encoded = (((u16::from(color.0) >> 3) << 11)
                    | ((u16::from(color.1) >> 2) << 5)
                    | (u16::from(color.2) >> 3))
                    .to_le_bytes();
                for row in 0..region.h as usize {
                    let source = (source_y + row) * stride + source_x;
                    let target = (region.y as usize + row) * self.stride + region.x as usize * 2;
                    let pixels = self.data[target..target + width * 2].as_chunks_mut::<2>().0;
                    for (pixel, &alpha) in pixels.iter_mut().zip(&mask[source..source + width]) {
                        match alpha {
                            0 => continue,
                            255 => *pixel = encoded,
                            _ => {
                                let value = u16::from_le_bytes(*pixel);
                                let red = ((value >> 11) & 31) as u8;
                                let green = ((value >> 5) & 63) as u8;
                                let blue = (value & 31) as u8;
                                let red = blend(color.0, (red << 3) | (red >> 2), alpha);
                                let green = blend(color.1, (green << 2) | (green >> 4), alpha);
                                let blue = blend(color.2, (blue << 3) | (blue >> 2), alpha);
                                *pixel = (((u16::from(red) >> 3) << 11)
                                    | ((u16::from(green) >> 2) << 5)
                                    | (u16::from(blue) >> 3))
                                    .to_le_bytes();
                            }
                        }
                    }
                }
            }
            PixelFormat::Xrgb8888 => {
                for row in 0..region.h as usize {
                    let source = (source_y + row) * stride + source_x;
                    let target = (region.y as usize + row) * self.stride + region.x as usize * 4;
                    let pixels = self.data[target..target + width * 4].as_chunks_mut::<4>().0;
                    for (pixel, &alpha) in pixels.iter_mut().zip(&mask[source..source + width]) {
                        match alpha {
                            0 => continue,
                            255 => *pixel = [color.2, color.1, color.0, 0],
                            _ => {
                                *pixel = [
                                    blend(color.2, pixel[0], alpha),
                                    blend(color.1, pixel[1], alpha),
                                    blend(color.0, pixel[2], alpha),
                                    0,
                                ]
                            }
                        }
                    }
                }
            }
        }
        Ok(())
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
    /// Fill a circle using integer pixel centers. Each visible row is clipped
    /// before filling; even extreme off-screen centers do not cause a scan
    /// outside the framebuffer's clip.
    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        if r < 0 || self.clip.w == 0 || self.clip.h == 0 {
            return;
        }
        let radius = i64::from(r);
        let top = (i64::from(cy) - radius).max(i64::from(self.clip.y));
        let bottom =
            (i64::from(cy) + radius).min(i64::from(self.clip.y) + i64::from(self.clip.h) - 1);
        let clip_left = i64::from(self.clip.x);
        let clip_right = clip_left + i64::from(self.clip.w) - 1;
        if i64::from(cx) + radius < clip_left || i64::from(cx) - radius > clip_right || top > bottom
        {
            return;
        }
        let square = (radius as u64) * (radius as u64);
        for y in top..=bottom {
            let dy = (y - i64::from(cy)).unsigned_abs();
            let half_width = (square - dy * dy).isqrt() as i64;
            let left = (i64::from(cx) - half_width).max(clip_left);
            let right = (i64::from(cx) + half_width).min(clip_right);
            if left <= right {
                self.fill(
                    Rect::new(left as i32, y as i32, (right - left + 1) as u32, 1),
                    c,
                );
            }
        }
    }

    /// Draw an inside circular border using integer pixel centers. Coverage is
    /// the filled circle of radius `r` minus the circle of radius
    /// `r - thickness`. Zero thickness or a negative radius draws nothing;
    /// thickness greater than the radius fills the circle. Work is bounded by
    /// the visible rows, including for extreme coordinates and radii.
    pub fn stroke_circle(&mut self, cx: i32, cy: i32, r: i32, thickness: u32, color: Color) {
        if r < 0 || thickness == 0 || self.clip.w == 0 || self.clip.h == 0 {
            return;
        }
        let radius = i64::from(r);
        let top = (i64::from(cy) - radius).max(i64::from(self.clip.y));
        let bottom =
            (i64::from(cy) + radius).min(i64::from(self.clip.y) + i64::from(self.clip.h) - 1);
        let clip_left = i64::from(self.clip.x);
        let clip_right = clip_left + i64::from(self.clip.w) - 1;
        if i64::from(cx) + radius < clip_left || i64::from(cx) - radius > clip_right || top > bottom
        {
            return;
        }
        let outer_square = (radius as u64).pow(2);
        let inner_radius = radius - i64::from(thickness);
        for y in top..=bottom {
            let dy = (y - i64::from(cy)).unsigned_abs();
            let half = (outer_square - dy * dy).isqrt() as i64;
            let left = (i64::from(cx) - half).max(clip_left);
            let right = (i64::from(cx) + half).min(clip_right);
            if left > right {
                continue;
            }
            let inner = if inner_radius >= 0 && dy <= inner_radius as u64 {
                let half = ((inner_radius as u64).pow(2) - dy * dy).isqrt() as i64;
                Some((i64::from(cx) - half, i64::from(cx) + half))
            } else {
                None
            };
            let (cut_left, cut_right) = inner.unwrap_or((right + 1, right));
            for (start, end) in [
                (left, right.min(cut_left - 1)),
                (left.max(cut_right + 1), right),
            ] {
                if start <= end {
                    self.fill(
                        Rect::new(start as i32, y as i32, (end - start + 1) as u32, 1),
                        color,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_image_composites_all_alpha_values_with_clipping_and_padding() {
        extern crate std;
        const WIDTH: usize = 256;
        const HEIGHT: usize = 3;
        const SOURCE_STRIDE: usize = WIDTH * 4 + 7;
        let mut source = [0x93; SOURCE_STRIDE * (HEIGHT - 1) + WIDTH * 4];
        for row in 0..HEIGHT {
            for column in 0..WIDTH {
                let offset = row * SOURCE_STRIDE + column * 4;
                source[offset..offset + 4].copy_from_slice(&[
                    column as u8,
                    (row as u8).wrapping_mul(87),
                    255 - column as u8,
                    column as u8,
                ]);
            }
        }
        for format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
            let bpp = match format {
                PixelFormat::Rgb565 => 2,
                PixelFormat::Xrgb8888 => 4,
            };
            let stride = WIDTH * bpp + 9;
            for (x, y, clip) in [
                (0, 0, Rect::new(0, 0, WIDTH as u32, HEIGHT as u32)),
                (-10, -1, Rect::new(3, 0, 220, 2)),
                (30, 1, Rect::new(20, 1, 190, 2)),
                (
                    i32::MAX,
                    i32::MIN,
                    Rect::new(0, 0, WIDTH as u32, HEIGHT as u32),
                ),
            ] {
                let mut actual = std::vec![0xa5; stride * HEIGHT];
                let mut reference = actual.clone();
                {
                    let mut fb =
                        Framebuffer::new(&mut actual, WIDTH as u32, HEIGHT as u32, stride, format)
                            .unwrap();
                    fb.set_clip(clip);
                    fb.blit_rgba(x, y, (WIDTH as u32, HEIGHT as u32), SOURCE_STRIDE, &source)
                        .unwrap();
                }
                {
                    let mut fb = Framebuffer::new(
                        &mut reference,
                        WIDTH as u32,
                        HEIGHT as u32,
                        stride,
                        format,
                    )
                    .unwrap();
                    fb.set_clip(clip);
                    for row in 0..HEIGHT {
                        for column in 0..WIDTH {
                            let px = i64::from(x) + column as i64;
                            let py = i64::from(y) + row as i64;
                            if let (Ok(px), Ok(py)) = (i32::try_from(px), i32::try_from(py)) {
                                let offset = row * SOURCE_STRIDE + column * 4;
                                fb.blend_pixel(
                                    px,
                                    py,
                                    Color(source[offset], source[offset + 1], source[offset + 2]),
                                    source[offset + 3],
                                );
                            }
                        }
                    }
                }
                assert_eq!(actual, reference);
            }
        }
    }

    #[test]
    fn rgba_image_blends_known_colors_in_both_formats() {
        let source = [255, 0, 0, 128, 70, 60, 50, 0, 3, 5, 7, 255];
        for format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
            let bpp = match format {
                PixelFormat::Rgb565 => 2,
                PixelFormat::Xrgb8888 => 4,
            };
            let mut data = [0u8; 12];
            let mut fb = Framebuffer::new(&mut data, 3, 1, 3 * bpp, format).unwrap();
            fb.fill(Rect::new(0, 0, 3, 1), Color(0, 0, 255));
            fb.blit_rgba(0, 0, (3, 1), 12, &source).unwrap();
            match format {
                PixelFormat::Rgb565 => {
                    assert_eq!(&data[..6], &[0x0f, 0x80, 0x1f, 0x00, 0x20, 0x00])
                }
                PixelFormat::Xrgb8888 => {
                    assert_eq!(&data, &[127, 0, 128, 0, 255, 0, 0, 0, 7, 5, 3, 0])
                }
            }
        }
    }

    #[test]
    fn rgba_image_rejects_invalid_layout_without_drawing() {
        let mut data = [0x79; 24];
        let before = data;
        let mut fb = Framebuffer::new(&mut data, 3, 2, 12, PixelFormat::Xrgb8888).unwrap();
        assert_eq!(
            fb.blit_rgba(0, 0, (2, 2), 7, &[0; 16]),
            Err(BlitError::InvalidStride)
        );
        assert_eq!(
            fb.blit_rgba(0, 0, (2, 2), 8, &[0; 15]),
            Err(BlitError::BufferTooSmall)
        );
        assert_eq!(
            fb.blit_rgba(i32::MAX, i32::MAX, (1, 2), usize::MAX, &[0; 4]),
            Err(BlitError::DimensionsOverflow)
        );
        assert_eq!(fb.blit_rgba(0, 0, (0, u32::MAX), 0, &[]), Ok(()));
        assert_eq!(data, before);
    }

    #[test]
    fn circle_stroke_matches_geometry_and_preserves_padding() {
        let centers = [i32::MIN, -3, 0, 4, 8, i32::MAX];
        let radii = [-1, 0, 1, 4, 9, i32::MAX];
        let thicknesses = [0, 1, 3, 9, u32::MAX];
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 9 * bpp + 3;
            for &cx in &centers {
                for &cy in &centers {
                    for &r in &radii {
                        for &thickness in &thicknesses {
                            for clip in [
                                Rect::new(0, 0, 9, 7),
                                Rect::new(2, 1, 4, 5),
                                Rect::new(20, 20, 1, 1),
                            ] {
                                let mut actual = [0xa5; (9 * 4 + 3) * 7];
                                let mut expected = actual;
                                let color = Color(217, 81, 23);
                                let mut fb =
                                    Framebuffer::new(&mut actual, 9, 7, stride, format).unwrap();
                                fb.set_clip(clip);
                                fb.stroke_circle(cx, cy, r, thickness, color);
                                let mut reference =
                                    Framebuffer::new(&mut expected, 9, 7, stride, format).unwrap();
                                reference.set_clip(clip);
                                for y in 0..7i32 {
                                    for x in 0..9i32 {
                                        let dx = i128::from(x) - i128::from(cx);
                                        let dy = i128::from(y) - i128::from(cy);
                                        let distance = dx * dx + dy * dy;
                                        let inner = i128::from(r) - i128::from(thickness);
                                        if r >= 0
                                            && thickness > 0
                                            && distance <= i128::from(r).pow(2)
                                            && (inner < 0 || distance > inner * inner)
                                        {
                                            reference.pixel(x, y, color);
                                        }
                                    }
                                }
                                assert_eq!(actual, expected, "center ({cx},{cy}), radius {r}, thickness {thickness}, clip {clip:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn image_blit_converts_formats_and_preserves_clipping_and_padding() {
        for source_format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
            for target_format in [PixelFormat::Rgb565, PixelFormat::Xrgb8888] {
                let source_bpp = match source_format {
                    PixelFormat::Rgb565 => 2,
                    PixelFormat::Xrgb8888 => 4,
                };
                let target_bpp = match target_format {
                    PixelFormat::Rgb565 => 2,
                    PixelFormat::Xrgb8888 => 4,
                };
                let source_stride = 4 * source_bpp + 3;
                let target_stride = 5 * target_bpp + 3;
                let mut source = [0x9b; 3 * 19];
                let mut actual = [0x71; 4 * 23];
                let mut expected = actual;
                for y in 0..3 {
                    for x in 0..4 {
                        let color = Color(
                            (x * 49 + y * 3) as u8,
                            (x * 13 + y * 71) as u8,
                            (x * 33 + y * 21) as u8,
                        );
                        let index = y * source_stride + x * source_bpp;
                        match source_format {
                            PixelFormat::Rgb565 => {
                                let value = ((u16::from(color.0) >> 3) << 11)
                                    | ((u16::from(color.1) >> 2) << 5)
                                    | (u16::from(color.2) >> 3);
                                source[index..index + 2].copy_from_slice(&value.to_le_bytes());
                            }
                            PixelFormat::Xrgb8888 => source[index..index + 4]
                                .copy_from_slice(&[color.2, color.1, color.0, 0xed]),
                        }
                    }
                }
                let mut framebuffer =
                    Framebuffer::new(&mut actual, 5, 4, target_stride, target_format).unwrap();
                framebuffer.set_clip(Rect::new(1, 1, 3, 2));
                framebuffer
                    .blit_image(-1, 1, (4, 3), source_stride, source_format, &source)
                    .unwrap();

                let mut reference =
                    Framebuffer::new(&mut expected, 5, 4, target_stride, target_format).unwrap();
                reference.set_clip(Rect::new(1, 1, 3, 2));
                for y in 0..3 {
                    for x in 0..4 {
                        let index = y * source_stride + x * source_bpp;
                        let color = match source_format {
                            PixelFormat::Rgb565 => {
                                let value = u16::from_le_bytes([source[index], source[index + 1]]);
                                let r = ((value >> 11) & 31) as u8;
                                let g = ((value >> 5) & 63) as u8;
                                let b = (value & 31) as u8;
                                Color(
                                    (r << 3) | (r >> 2),
                                    (g << 2) | (g >> 4),
                                    (b << 3) | (b >> 2),
                                )
                            }
                            PixelFormat::Xrgb8888 => {
                                Color(source[index + 2], source[index + 1], source[index])
                            }
                        };
                        reference.pixel(x as i32 - 1, y as i32 + 1, color);
                    }
                }
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn image_blit_rejects_invalid_layout_before_modifying_pixels() {
        let mut data = [0x7a; 16];
        let original = data;
        let mut framebuffer = Framebuffer::new(&mut data, 2, 2, 8, PixelFormat::Xrgb8888).unwrap();
        assert_eq!(
            framebuffer.blit_image(0, 0, (2, 1), 7, PixelFormat::Xrgb8888, &[0; 8]),
            Err(BlitError::InvalidStride)
        );
        assert_eq!(
            framebuffer.blit_image(
                i32::MAX,
                i32::MAX,
                (1, 2),
                4,
                PixelFormat::Xrgb8888,
                &[0; 7]
            ),
            Err(BlitError::BufferTooSmall)
        );
        assert_eq!(
            framebuffer.blit_image(0, 0, (1, 3), usize::MAX, PixelFormat::Rgb565, &[]),
            Err(BlitError::DimensionsOverflow)
        );
        assert_eq!(
            framebuffer.blit_image(0, 0, (0, u32::MAX), 0, PixelFormat::Rgb565, &[]),
            Ok(())
        );
        assert_eq!(
            framebuffer.blit_image(i32::MIN, i32::MIN, (1, 1), 2, PixelFormat::Rgb565, &[0; 2]),
            Ok(())
        );
        assert_eq!(data, original);
    }

    #[test]
    fn empty_framebuffer_clips_large_shapes_without_scanning_rows() {
        let mut bytes = [];
        let mut fb =
            Framebuffer::new(&mut bytes, 0, i32::MAX as u32, 0, PixelFormat::Rgb565).unwrap();
        let rect = Rect::new(0, 0, 1, i32::MAX as u32);
        fb.blend_fill(rect, Color(1, 2, 3), 128);
        fb.fill_rounded(rect, 1, Color(1, 2, 3));
        fb.stroke_rounded(rect, 1, 1, Color(1, 2, 3));
        assert_eq!(
            fb.blit_mask(0, 0, (1, 1), 1, &[128], Color(1, 2, 3)),
            Ok(())
        );
        assert_eq!(
            fb.blit_mask(0, 0, (1, 1), 1, &[], Color(1, 2, 3)),
            Err(MaskError::BufferTooSmall)
        );
    }

    #[test]
    fn fill_matches_pixel_reference_with_clipping_and_padding() {
        let clips = [
            Rect::new(0, 0, 7, 5),
            Rect::new(2, 1, 3, 3),
            Rect::new(-3, -2, 5, 4),
            Rect::new(i32::MAX, 0, 10, 5),
            Rect::new(0, i32::MAX, 7, 10),
        ];
        let rects = [
            Rect::new(0, 0, 7, 5),
            Rect::new(-2, 2, 5, 4),
            Rect::new(6, 4, 4, 4),
            Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
            Rect::new(i32::MAX, 1, u32::MAX, 2),
            Rect::new(0, 0, 0, 5),
        ];
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 7 * bpp + 3;
            for clip in clips {
                for rect in rects {
                    let mut actual = [0xa5; 155];
                    let mut expected = actual;
                    let mut a = Framebuffer::new(&mut actual, 7, 5, stride, format).unwrap();
                    let mut b = Framebuffer::new(&mut expected, 7, 5, stride, format).unwrap();
                    a.set_clip(clip);
                    b.set_clip(clip);
                    let color = Color(219, 83, 147);
                    a.fill(rect, color);
                    for y in 0..5 {
                        for x in 0..7 {
                            if i64::from(x) >= i64::from(rect.x)
                                && i64::from(x) < i64::from(rect.x) + i64::from(rect.w)
                                && i64::from(y) >= i64::from(rect.y)
                                && i64::from(y) < i64::from(rect.y) + i64::from(rect.h)
                            {
                                b.pixel(x, y, color);
                            }
                        }
                    }
                    assert_eq!(actual, expected, "clip={clip:?} rect={rect:?}");
                }
            }
        }
    }

    #[test]
    fn blend_fill_matches_pixel_reference_for_all_alpha_values() {
        let clips = [
            Rect::new(0, 0, 9, 7),
            Rect::new(2, 1, 4, 5),
            Rect::new(-3, 3, 6, 4),
            Rect::new(i32::MAX, 0, 4, 7),
        ];
        let rectangles = [
            Rect::new(0, 0, 9, 7),
            Rect::new(-2, 2, 7, 4),
            Rect::new(i32::MIN, -3, u32::MAX, 7),
            Rect::new(3, 2, 0, 5),
        ];
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 9 * bpp + 3;
            for alpha in 0..=255 {
                for &clip in &clips {
                    for &rect in &rectangles {
                        let mut actual = [0u8; (9 * 4 + 3) * 7];
                        for (i, byte) in actual.iter_mut().enumerate() {
                            *byte = i.wrapping_mul(37).wrapping_add(alpha as usize) as u8;
                        }
                        let mut expected = actual;
                        let color = Color(217, 81, 23);
                        let mut fb = Framebuffer::new(&mut actual, 9, 7, stride, format).unwrap();
                        fb.set_clip(clip);
                        fb.blend_fill(rect, color, alpha);
                        let mut reference =
                            Framebuffer::new(&mut expected, 9, 7, stride, format).unwrap();
                        reference.set_clip(clip);
                        for y in 0..7i32 {
                            for x in 0..9i32 {
                                let x64 = i64::from(x);
                                let y64 = i64::from(y);
                                if x64 >= i64::from(rect.x)
                                    && x64 < i64::from(rect.x) + i64::from(rect.w)
                                    && y64 >= i64::from(rect.y)
                                    && y64 < i64::from(rect.y) + i64::from(rect.h)
                                {
                                    reference.blend_pixel(x, y, color, alpha);
                                }
                            }
                        }
                        assert_eq!(
                            actual, expected,
                            "alpha {alpha}, rect {rect:?}, clip {clip:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn rounded_fill_and_border_match_reference_pixels() {
        let mut filled = [0u8; 6 * 6 * 2];
        let mut border = [0u8; 6 * 6 * 2];
        Framebuffer::new(&mut filled, 6, 6, 12, PixelFormat::Rgb565)
            .unwrap()
            .fill_rounded(Rect::new(0, 0, 6, 6), 2, Color(255, 255, 255));
        Framebuffer::new(&mut border, 6, 6, 12, PixelFormat::Rgb565)
            .unwrap()
            .stroke_rounded(Rect::new(0, 0, 6, 6), 2, 1, Color(255, 255, 255));
        let expected_fill = [".####.", "######", "######", "######", "######", ".####."];
        let expected_border = [".####.", "#....#", "#....#", "#....#", "#....#", ".####."];
        for y in 0..6 {
            for x in 0..6 {
                let index = (y * 6 + x) * 2;
                assert_eq!(filled[index] == 255, expected_fill[y].as_bytes()[x] == b'#');
                assert_eq!(
                    border[index] == 255,
                    expected_border[y].as_bytes()[x] == b'#'
                );
            }
        }
    }

    #[test]
    fn rounded_row_spans_match_pixel_geometry_with_extremes_and_padding() {
        extern crate std;
        let mut rectangles = std::vec::Vec::new();
        for x in [-3, 0, 4] {
            for y in [-2, 0, 3] {
                for w in [1, 3, 6, 10] {
                    for h in [1, 4, 8] {
                        rectangles.push(Rect::new(x, y, w, h));
                    }
                }
            }
        }
        rectangles.extend([
            Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
            Rect::new(i32::MIN, -2, u32::MAX, 8),
            Rect::new(-2, i32::MIN, 8, u32::MAX),
            Rect::new(i32::MAX, 0, u32::MAX, 8),
            Rect::new(0, 0, 0, 8),
        ]);
        let clips = [Rect::new(0, 0, 9, 7), Rect::new(2, 1, 4, 5)];
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 9 * bpp + 3;
            for &rect in &rectangles {
                for &radius in &[0, 1, 3, 9, u32::MAX] {
                    for thickness in [None, Some(0), Some(1), Some(3), Some(u32::MAX)] {
                        for &clip in &clips {
                            let mut actual = [0xa5; (9 * 4 + 3) * 7];
                            let mut expected = actual;
                            let color = Color(217, 81, 23);
                            let mut fb =
                                Framebuffer::new(&mut actual, 9, 7, stride, format).unwrap();
                            fb.set_clip(clip);
                            match thickness {
                                Some(t) => fb.stroke_rounded(rect, radius, t, color),
                                None => fb.fill_rounded(rect, radius, color),
                            }
                            let mut reference =
                                Framebuffer::new(&mut expected, 9, 7, stride, format).unwrap();
                            reference.set_clip(clip);
                            let outer = (
                                i64::from(rect.x),
                                i64::from(rect.y),
                                i64::from(rect.x) + i64::from(rect.w),
                                i64::from(rect.y) + i64::from(rect.h),
                            );
                            let r = radius.min(rect.w / 2).min(rect.h / 2);
                            let inner = thickness.filter(|&t| t != 0).and_then(|t| {
                                let inset = i64::from(t);
                                let bounds = (
                                    outer.0 + inset,
                                    outer.1 + inset,
                                    outer.2 - inset,
                                    outer.3 - inset,
                                );
                                (bounds.0 < bounds.2 && bounds.1 < bounds.3)
                                    .then_some((bounds, r.saturating_sub(t)))
                            });
                            for y in 0..7i32 {
                                for x in 0..9i32 {
                                    let x64 = i64::from(x);
                                    let y64 = i64::from(y);
                                    if thickness != Some(0)
                                        && rounded_contains(x64, y64, outer, r)
                                        && !inner.is_some_and(|(bounds, r)| {
                                            rounded_contains(x64, y64, bounds, r)
                                        })
                                    {
                                        reference.pixel(x, y, color);
                                    }
                                }
                            }
                            assert_eq!(
                                actual, expected,
                                "{rect:?} radius {radius}, thickness {thickness:?}, clip {clip:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn rounded_shapes_clip_and_handle_degenerate_and_extreme_sizes() {
        let mut bytes = [0u8; 5 * 5 * 2];
        let mut fb = Framebuffer::new(&mut bytes, 5, 5, 10, PixelFormat::Rgb565).unwrap();
        fb.set_clip(Rect::new(1, 1, 3, 3));
        fb.fill_rounded(Rect::new(0, 0, 5, 5), u32::MAX, Color(255, 0, 0));
        fb.stroke_rounded(
            Rect::new(i32::MIN, i32::MIN, u32::MAX, u32::MAX),
            u32::MAX,
            u32::MAX,
            Color(255, 255, 255),
        );
        fb.stroke_rounded(Rect::new(0, 0, 5, 5), 2, 0, Color(255, 255, 255));
        fb.fill_rounded(
            Rect::new(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
            u32::MAX,
            Color(255, 255, 255),
        );
        assert_eq!(&bytes[..2], &[0, 0]);
        assert_eq!(&bytes[(2 * 5 + 2) * 2..(2 * 5 + 2) * 2 + 2], &[255, 255]);
    }

    #[test]
    fn clipped_rounded_shapes_match_unclipped_rasters() {
        let color = Color(255, 255, 255);
        for width in 1..=7 {
            for height in 1..=7 {
                for radius in 0..=5 {
                    for thickness in [0, 1, 3, 10] {
                        let mut full = [0u8; 7 * 7 * 2];
                        let mut clipped = full;
                        let rect = Rect::new(-1, 1, width, height);
                        let mut a =
                            Framebuffer::new(&mut full, 7, 7, 14, PixelFormat::Rgb565).unwrap();
                        let mut b =
                            Framebuffer::new(&mut clipped, 7, 7, 14, PixelFormat::Rgb565).unwrap();
                        b.set_clip(Rect::new(2, 2, 3, 3));
                        if thickness == 0 {
                            a.fill_rounded(rect, radius, color);
                            b.fill_rounded(rect, radius, color);
                        } else {
                            a.stroke_rounded(rect, radius, thickness, color);
                            b.stroke_rounded(rect, radius, thickness, color);
                        }
                        for y in 0..7 {
                            for x in 0..7 {
                                let index = (y * 7 + x) * 2;
                                let expected = if (2..5).contains(&x) && (2..5).contains(&y) {
                                    full[index]
                                } else {
                                    0
                                };
                                assert_eq!(
                                    clipped[index], expected,
                                    "{width}x{height} r={radius} t={thickness} ({x},{y})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn alpha_mask_clips_blends_and_rejects_invalid_sources_before_drawing() {
        let mut bytes = [0u8; 3 * 2 * 4];
        let mut fb = Framebuffer::new(&mut bytes, 3, 2, 12, PixelFormat::Xrgb8888).unwrap();
        fb.fill(Rect::new(0, 0, 3, 2), Color(0, 0, 255));
        fb.set_clip(Rect::new(0, 0, 2, 2));
        let mask = [0, 128, 255, 9, 9, 255, 0, 128];
        fb.blit_mask(-1, 0, (3, 2), 5, &mask, Color(255, 0, 0))
            .unwrap();
        assert_eq!(&fb.data[0..4], &[127, 0, 128, 0]);
        assert_eq!(&fb.data[4..8], &[0, 0, 255, 0]);
        assert_eq!(&fb.data[8..12], &[255, 0, 0, 0]);
        assert_eq!(&fb.data[12..16], &[255, 0, 0, 0]);
        assert_eq!(&fb.data[16..20], &[127, 0, 128, 0]);
        let before = fb.data.to_vec();
        assert_eq!(
            fb.blit_mask(0, 0, (3, 2), 2, &mask, Color(1, 2, 3)),
            Err(MaskError::InvalidStride)
        );
        assert_eq!(
            fb.blit_mask(100, 100, (3, 2), 5, &mask[..7], Color(1, 2, 3)),
            Err(MaskError::BufferTooSmall)
        );
        assert_eq!(
            fb.blit_mask(0, 0, (1, 2), usize::MAX, &mask, Color(1, 2, 3)),
            Err(MaskError::DimensionsOverflow)
        );
        assert_eq!(fb.blit_mask(0, 0, (3, 0), 0, &[], Color(1, 2, 3)), Ok(()));
        assert_eq!(fb.data, before);
    }

    #[test]
    fn alpha_mask_rows_match_pixel_composition_for_all_alpha_values() {
        let positions = [(-3, -2), (1, 2), (6, 5), (i32::MIN, 0), (i32::MAX, 0)];
        let clips = [Rect::new(0, 0, 9, 7), Rect::new(2, 1, 4, 5)];
        let color = Color(217, 81, 23);
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 9 * bpp + 3;
            for phase in 0..=255usize {
                let mut mask = [0u8; 7 * 4];
                for (i, alpha) in mask.iter_mut().enumerate() {
                    *alpha = i.wrapping_mul(37).wrapping_add(phase) as u8;
                }
                for &(x, y) in &positions {
                    for &clip in &clips {
                        let mut actual = [0u8; (9 * 4 + 3) * 7];
                        for (i, byte) in actual.iter_mut().enumerate() {
                            *byte = i.wrapping_mul(41).wrapping_add(phase) as u8;
                        }
                        let mut expected = actual;
                        let mut fb = Framebuffer::new(&mut actual, 9, 7, stride, format).unwrap();
                        fb.set_clip(clip);
                        fb.blit_mask(x, y, (5, 4), 7, &mask, color).unwrap();
                        let mut reference =
                            Framebuffer::new(&mut expected, 9, 7, stride, format).unwrap();
                        reference.set_clip(clip);
                        for row in 0..4 {
                            for column in 0..5 {
                                let px = i64::from(x) + column as i64;
                                let py = i64::from(y) + row as i64;
                                if let (Ok(px), Ok(py)) = (i32::try_from(px), i32::try_from(py)) {
                                    reference.blend_pixel(px, py, color, mask[row * 7 + column]);
                                }
                            }
                        }
                        assert_eq!(
                            actual, expected,
                            "phase {phase}, position ({x}, {y}), clip {clip:?}"
                        );
                    }
                }
            }
        }
    }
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
    fn surface_needs_no_padding_after_last_visible_row() {
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 5 * bpp + 7;
            let required = 2 * stride + 5 * bpp;
            let mut short = [0xa5; 128];
            let mut full = [0xa5; 128];
            assert!(Framebuffer::new(&mut short[..required - 1], 5, 3, stride, format).is_none());
            let draw = |data: &mut [u8]| {
                let mut fb = Framebuffer::new(data, 5, 3, stride, format).unwrap();
                fb.fill(Rect::new(0, 0, 5, 3), Color(10, 20, 30));
                fb.blend_fill(Rect::new(1, 1, 4, 2), Color(100, 70, 40), 127);
                fb.pixel(4, 2, Color(255, 0, 128));
                fb.blend_pixel(3, 2, Color(50, 80, 220), 180);
                fb.blit_image(3, 2, (2, 1), 4, PixelFormat::Rgb565, &[0, 248, 0xe0, 7])
                    .unwrap();
                fb.blit_mask(4, 2, (1, 1), 1, &[128], Color(100, 200, 10))
                    .unwrap();
            };
            draw(&mut short[..required]);
            draw(&mut full[..3 * stride]);
            assert_eq!(&short[..required], &full[..required]);
            assert!(short[required..].iter().all(|&b| b == 0xa5));
            assert!(full[required..].iter().all(|&b| b == 0xa5));
        }
    }

    #[test]
    fn empty_surface_does_not_require_storage_or_multiply_stride() {
        let mut data = [];
        let mut fb = Framebuffer::new(&mut data, 0, 5, usize::MAX, PixelFormat::Rgb565).unwrap();
        fb.fill(Rect::new(0, 0, 5, 5), Color(1, 2, 3));
        assert!(Framebuffer::new(&mut data, 1, 2, usize::MAX, PixelFormat::Rgb565).is_none());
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
    fn circle_rows_match_pixel_reference_with_padding_and_extreme_centers() {
        let centers = [i32::MIN, -100, -2, 0, 4, 8, 12, i32::MAX];
        let radii = [-1, 0, 1, 3, 8, 100, i32::MAX];
        let clips = [
            Rect::new(0, 0, 9, 7),
            Rect::new(2, 1, 4, 5),
            Rect::new(-4, 3, 7, 3),
            Rect::new(20, 20, 3, 3),
        ];
        for (format, bpp) in [(PixelFormat::Rgb565, 2), (PixelFormat::Xrgb8888, 4)] {
            let stride = 9 * bpp + 3;
            for &cx in &centers {
                for &cy in &centers {
                    for &radius in &radii {
                        for &clip in &clips {
                            let mut actual = [0xa5; (9 * 4 + 3) * 7];
                            let mut expected = actual;
                            let color = Color(217, 81, 23);
                            let mut fb =
                                Framebuffer::new(&mut actual, 9, 7, stride, format).unwrap();
                            fb.set_clip(clip);
                            fb.circle(cx, cy, radius, color);
                            let mut reference =
                                Framebuffer::new(&mut expected, 9, 7, stride, format).unwrap();
                            reference.set_clip(clip);
                            for y in 0..7i32 {
                                for x in 0..9i32 {
                                    let dx = i128::from(x) - i128::from(cx);
                                    let dy = i128::from(y) - i128::from(cy);
                                    if radius >= 0 && dx * dx + dy * dy <= i128::from(radius).pow(2)
                                    {
                                        reference.pixel(x, y, color);
                                    }
                                }
                            }
                            assert_eq!(
                                actual, expected,
                                "center ({cx},{cy}), radius {radius}, clip {clip:?}"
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
