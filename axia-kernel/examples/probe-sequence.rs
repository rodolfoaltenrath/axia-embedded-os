//! Host frames for the interactive QEMU handoff test.
use std::convert::Infallible;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use axia_hal::{Input, Platform};
use axia_kernel::Kernel;
use axia_render::{Framebuffer, PixelFormat, Rect};
use axia_telemetry::{Reading, Sample, Telemetry};

struct Reference {
    pixels: Vec<u8>,
    input: Option<Input>,
    sample: Option<Sample>,
    now: u64,
}

impl Platform for Reference {
    type PresentError = Infallible;
    fn poll_input(&mut self) -> Option<Input> {
        self.input.take()
    }
    fn take_telemetry(&mut self) -> Option<Sample> {
        self.sample.take()
    }
    fn monotonic_ms(&mut self) -> Option<u64> {
        Some(self.now)
    }
    fn framebuffer(&mut self) -> Framebuffer<'_> {
        Framebuffer::new(&mut self.pixels, 480, 272, 960, PixelFormat::Rgb565).unwrap()
    }
    fn present(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

fn frame(kernel: &mut Kernel, platform: &mut Reference, path: &Path) -> io::Result<()> {
    let iteration = kernel.run_once(platform).unwrap();
    if !iteration.rendered || !iteration.presented {
        return Err(io::Error::other("expected a presented frame"));
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(&platform.pixels)
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os();
    let _program = args.next();
    let directory = args.next().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "expected one output directory")
    })?;
    if args.next().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one output directory",
        ));
    }
    let directory = Path::new(&directory);
    fs::create_dir_all(directory)?;
    let mut platform = Reference {
        pixels: vec![0; 480 * 272 * 2],
        input: None,
        sample: None,
        now: 0,
    };
    let mut kernel = Kernel::new(Rect::new(0, 0, 480, 272));
    frame(&mut kernel, &mut platform, &directory.join("initial.raw"))?;
    for (input, name) in [
        (Input::Engine, "engine.raw"),
        (Input::Trip, "trip.raw"),
        (Input::Home, "home.raw"),
    ] {
        platform.input = Some(input);
        frame(&mut kernel, &mut platform, &directory.join(name))?;
    }
    let data = Telemetry {
        speed: Reading::valid(65),
        engine_temp: Reading::valid(90),
        voltage_tenths: Reading::valid(139),
        ..Telemetry::default()
    };
    platform.sample = Some(Sample::uniform(data, Some(platform.now)));
    frame(&mut kernel, &mut platform, &directory.join("telemetry.raw"))?;
    platform.now = 6001;
    frame(&mut kernel, &mut platform, &directory.join("expired.raw"))?;
    platform.input = Some(Input::Engine);
    frame(
        &mut kernel,
        &mut platform,
        &directory.join("engine-expired.raw"),
    )?;
    platform.input = Some(Input::Home);
    frame(
        &mut kernel,
        &mut platform,
        &directory.join("home-expired.raw"),
    )?;
    platform.sample = Some(Sample::uniform(data, Some(platform.now)));
    frame(&mut kernel, &mut platform, &directory.join("recovered.raw"))?;
    platform.now += 6001;
    frame(
        &mut kernel,
        &mut platform,
        &directory.join("expired-again.raw"),
    )
}
