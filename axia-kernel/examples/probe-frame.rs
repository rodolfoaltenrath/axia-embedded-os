//! Host reference for the experimental ARM kernel probe, in RGB565 LE.
use std::convert::Infallible;
use std::fs::OpenOptions;
use std::io::{self, Write};

use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::Sample;

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
const ROW: usize = WIDTH * 2;

struct ReferencePlatform {
    pixels: Vec<u8>,
    presented: bool,
}

impl Platform for ReferencePlatform {
    type PresentError = Infallible;

    fn poll_input(&mut self) -> Option<Input> {
        None
    }

    fn take_telemetry(&mut self) -> Option<Sample> {
        None
    }

    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(0)
    }

    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(
            &mut self.pixels,
            WIDTH as u32,
            HEIGHT as u32,
            ROW,
            PixelFormat::Rgb565,
        )
        .expect("valid fixed framebuffer")
    }

    fn present(&mut self) -> Result<(), Infallible> {
        self.presented = true;
        Ok(())
    }
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os();
    let _program = args.next();
    let path = args
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected one output path"))?;
    if args.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one output path",
        ));
    }
    let mut platform = ReferencePlatform {
        pixels: vec![0; ROW * HEIGHT],
        presented: false,
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32));
    let iteration = kernel.run_once(&mut platform).unwrap();
    if !iteration.rendered || !iteration.presented || !platform.presented {
        return Err(io::Error::other("initial frame was not presented"));
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(&platform.pixels)
}
