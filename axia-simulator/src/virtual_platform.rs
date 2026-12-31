//! Memory-only platform for deterministic virtual-clock integration scenarios.
use std::convert::Infallible;

use axia_hal::{Input, Platform};
use axia_render::{Framebuffer, PixelFormat};
use axia_telemetry::Sample;

use crate::platform::{HEIGHT, WIDTH};

pub struct VirtualPlatform {
    pub now_ms: u64,
    pub sample: Option<Sample>,
    pub pixels: Vec<u8>,
}
impl VirtualPlatform {
    pub fn new() -> Self {
        Self {
            now_ms: 0,
            sample: None,
            pixels: vec![0; WIDTH * HEIGHT * 4],
        }
    }
}
impl Platform for VirtualPlatform {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        None
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(self.now_ms)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            &mut self.pixels,
            WIDTH as u32,
            HEIGHT as u32,
            WIDTH * 4,
            PixelFormat::Xrgb8888,
        )
        .expect("virtual framebuffer")
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
