//! Deterministic desktop render captures, independent of a window server.
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use axia_hal::Input;
use axia_kernel::Kernel;
use axia_render::Rect;
use axia_telemetry::{Quality, Reading, Sample, Status, Telemetry};

use crate::platform::{DesktopPlatform, Presenter, HEIGHT, WIDTH};

#[derive(Default)]
struct Capture {
    pixels: Vec<u32>,
}
impl Presenter for Capture {
    type Error = io::Error;
    fn present(&mut self, pixels: &[u32]) -> io::Result<()> {
        self.pixels.clear();
        self.pixels.extend_from_slice(pixels);
        Ok(())
    }
}

fn telemetry() -> Telemetry {
    Telemetry {
        speed: Reading::valid(65),
        rpm: Reading::valid(2380),
        engine_temp: Reading::valid(90),
        voltage_tenths: Reading::valid(139),
        outside_temp: Reading::valid(24),
        distance_tenths: Reading::valid(428),
        elapsed_seconds: Reading::valid(2280),
        average_tenths: Reading::valid(676),
        day: 10,
        month: 12,
        year: 2026,
        hour: 15,
        minute: 12,
        clock_quality: Quality::Valid,
        status: Status::Normal,
    }
}

/// Save 24-bit BMP without replacing an existing file. Each row is padded to
/// four bytes and written bottom-up as required by the BMP format.
fn write_bmp(path: &Path, pixels: &[u32]) -> io::Result<()> {
    if pixels.len() != WIDTH * HEIGHT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "framebuffer incompleto",
        ));
    }
    let row_bytes = (WIDTH * 3 + 3) & !3;
    let image_bytes = row_bytes * HEIGHT;
    let mut header = [0u8; 54];
    header[0..2].copy_from_slice(b"BM");
    header[2..6].copy_from_slice(&((54 + image_bytes) as u32).to_le_bytes());
    header[10..14].copy_from_slice(&54u32.to_le_bytes());
    header[14..18].copy_from_slice(&40u32.to_le_bytes());
    header[18..22].copy_from_slice(&(WIDTH as i32).to_le_bytes());
    header[22..26].copy_from_slice(&(HEIGHT as i32).to_le_bytes());
    header[26..28].copy_from_slice(&1u16.to_le_bytes());
    header[28..30].copy_from_slice(&24u16.to_le_bytes());
    header[34..38].copy_from_slice(&(image_bytes as u32).to_le_bytes());
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(&header)?;
    let mut row = [0u8; (WIDTH * 3 + 3) & !3];
    for y in (0..HEIGHT).rev() {
        for (pixel, dest) in pixels[y * WIDTH..(y + 1) * WIDTH]
            .iter()
            .zip(row.as_chunks_mut::<3>().0.iter_mut())
        {
            let bytes = pixel.to_le_bytes();
            dest.copy_from_slice(&bytes[..3]);
        }
        file.write_all(&row)?;
    }
    Ok(())
}

pub fn export(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let mut platform = DesktopPlatform::new(Capture::default());
    let mut kernel =
        Kernel::with_telemetry_timeout(Rect::new(0, 0, WIDTH as u32, HEIGHT as u32), u64::MAX);
    platform.set_telemetry(Sample::uniform(telemetry(), Some(platform.now_ms())));
    for (name, input) in [
        ("inicio.bmp", None),
        ("motor.bmp", Some(Input::Engine)),
        ("viagem.bmp", Some(Input::Trip)),
    ] {
        if let Some(input) = input {
            platform.push(input).map_err(io::Error::other)?;
        }
        let iteration = kernel.run_once(&mut platform)?;
        if !iteration.presented {
            return Err(io::Error::other("tela não apresentada"));
        }
        write_bmp(&directory.join(name), &platform.presenter.pixels)?;
    }
    Ok(())
}

/// Export each screen with the available palettes and three simulated data states.
/// Each case starts from a fresh kernel, making the captures independent.
pub fn export_visual_matrix(directory: &Path) -> io::Result<()> {
    export_matrix(
        directory,
        &[("", Rect::new(0, 0, WIDTH as u32, HEIGHT as u32))],
    )
}

/// Capture the same states at several viewport sizes within the simulated display.
pub fn export_viewport_matrix(directory: &Path) -> io::Result<()> {
    export_matrix(
        directory,
        &[
            ("inteiro-", Rect::new(0, 0, WIDTH as u32, HEIGHT as u32)),
            ("recuado-", Rect::new(40, 26, 400, 220)),
            ("estreito-", Rect::new(120, 16, 240, 240)),
        ],
    )
}

fn export_matrix(directory: &Path, viewports: &[(&str, Rect)]) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let mut warning = telemetry();
    warning.status = Status::Warning;
    warning.speed = Reading::unavailable(0);
    warning.engine_temp.quality = Quality::Invalid;
    warning.elapsed_seconds.quality = Quality::Stale;
    let unavailable = Telemetry::default();
    for &(prefix, viewport) in viewports {
        for (theme, night, high_contrast) in [
            ("dia", false, false),
            ("noite", true, false),
            ("alto", false, true),
        ] {
            for (scenario, data) in [
                ("normal", telemetry()),
                ("alerta", warning),
                ("indisponivel", unavailable),
            ] {
                for (screen, input) in [
                    ("inicio", Input::Home),
                    ("motor", Input::Engine),
                    ("viagem", Input::Trip),
                ] {
                    let mut platform = DesktopPlatform::new(Capture::default());
                    let mut kernel = Kernel::with_telemetry_timeout(viewport, u64::MAX);
                    platform.set_telemetry(Sample::uniform(data, Some(platform.now_ms())));
                    if night {
                        platform
                            .push(Input::ToggleTheme)
                            .map_err(io::Error::other)?;
                    }
                    if high_contrast {
                        platform
                            .push(Input::ToggleContrast)
                            .map_err(io::Error::other)?;
                    }
                    platform.push(input).map_err(io::Error::other)?;
                    if !kernel.run_once(&mut platform)?.presented {
                        return Err(io::Error::other("tela não apresentada"));
                    }
                    write_bmp(
                        &directory.join(format!("{prefix}{theme}-{scenario}-{screen}.bmp")),
                        &platform.presenter.pixels,
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct TestDirectory(PathBuf);
    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "axia-captures-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn viewport_matrix_covers_all_states_and_keeps_outside_pixels_untouched() {
        let directory = TestDirectory::new();
        export_viewport_matrix(&directory.0).unwrap();
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 81);
        for (prefix, viewport) in [
            ("inteiro", Rect::new(0, 0, WIDTH as u32, HEIGHT as u32)),
            ("recuado", Rect::new(40, 26, 400, 220)),
            ("estreito", Rect::new(120, 16, 240, 240)),
        ] {
            for theme in ["dia", "noite", "alto"] {
                for scenario in ["normal", "alerta", "indisponivel"] {
                    for screen in ["inicio", "motor", "viagem"] {
                        let name = format!("{prefix}-{theme}-{scenario}-{screen}.bmp");
                        let bmp = fs::read(directory.0.join(name)).unwrap();
                        assert_eq!(&bmp[..2], b"BM");
                        assert_eq!(bmp.len(), 54 + WIDTH * HEIGHT * 3);
                        // The capture begins with a zeroed framebuffer. Check
                        // every pixel outside the requested region, accounting
                        // for the BMP's bottom-up row order.
                        let mut painted_inside = 0;
                        for y in 0..HEIGHT {
                            for x in 0..WIDTH {
                                let index = 54 + ((HEIGHT - 1 - y) * WIDTH + x) * 3;
                                if x < viewport.x as usize
                                    || y < viewport.y as usize
                                    || x >= viewport.x as usize + viewport.w as usize
                                    || y >= viewport.y as usize + viewport.h as usize
                                {
                                    assert_eq!(&bmp[index..index + 3], &[0, 0, 0]);
                                } else if bmp[index..index + 3] != [0, 0, 0] {
                                    painted_inside += 1;
                                }
                            }
                        }
                        assert!(
                            painted_inside > 100,
                            "empty viewport for {prefix} {theme} {scenario} {screen}"
                        );
                    }
                }
            }
        }
        let full = fs::read(directory.0.join("inteiro-dia-normal-inicio.bmp")).unwrap();
        let inset = fs::read(directory.0.join("recuado-dia-normal-inicio.bmp")).unwrap();
        let narrow = fs::read(directory.0.join("estreito-dia-normal-inicio.bmp")).unwrap();
        assert_ne!(full, inset);
        assert_ne!(inset, narrow);
    }

    #[test]
    fn visual_matrix_covers_screens_themes_and_data_states_without_overwriting() {
        let first = TestDirectory::new();
        let second = TestDirectory::new();
        export_visual_matrix(&first.0).unwrap();
        export_visual_matrix(&second.0).unwrap();
        assert_eq!(fs::read_dir(&first.0).unwrap().count(), 27);
        for screen in ["inicio", "motor", "viagem"] {
            let mut cases = Vec::new();
            for theme in ["dia", "noite", "alto"] {
                for scenario in ["normal", "alerta", "indisponivel"] {
                    let name = format!("{theme}-{scenario}-{screen}.bmp");
                    let bytes = fs::read(first.0.join(&name)).unwrap();
                    assert_eq!(&bytes[..2], b"BM");
                    assert_eq!(bytes.len(), 54 + WIDTH * HEIGHT * 3);
                    assert_eq!(bytes, fs::read(second.0.join(name)).unwrap());
                    assert!(!cases.contains(&bytes));
                    cases.push(bytes);
                }
            }
        }
        let original = fs::read(first.0.join("dia-normal-inicio.bmp")).unwrap();
        assert_eq!(
            export_visual_matrix(&first.0).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read(first.0.join("dia-normal-inicio.bmp")).unwrap(),
            original
        );
    }

    #[test]
    fn exports_three_distinct_bmps_and_never_overwrites_existing_files() {
        let directory = TestDirectory::new();
        let second_directory = TestDirectory::new();
        export(&directory.0).unwrap();
        export(&second_directory.0).unwrap();
        let mut images = Vec::new();
        for name in ["inicio.bmp", "motor.bmp", "viagem.bmp"] {
            let bytes = fs::read(directory.0.join(name)).unwrap();
            assert_eq!(&bytes[..2], b"BM");
            assert_eq!(
                u32::from_le_bytes(bytes[2..6].try_into().unwrap()) as usize,
                bytes.len()
            );
            assert_eq!(
                i32::from_le_bytes(bytes[18..22].try_into().unwrap()),
                WIDTH as i32
            );
            assert_eq!(
                i32::from_le_bytes(bytes[22..26].try_into().unwrap()),
                HEIGHT as i32
            );
            assert_eq!(u16::from_le_bytes(bytes[28..30].try_into().unwrap()), 24);
            assert_eq!(bytes.len(), 54 + WIDTH * HEIGHT * 3);
            assert_eq!(bytes, fs::read(second_directory.0.join(name)).unwrap());
            images.push(bytes);
        }
        assert_ne!(images[0], images[1]);
        assert_ne!(images[1], images[2]);
        assert_eq!(
            export(&directory.0).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(directory.0.join("inicio.bmp")).unwrap(), images[0]);
    }
}
