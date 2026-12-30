//! Inspect the fixed-size RGB565 frames captured by the experimental probe.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

const WIDTH: usize = 480;
const HEIGHT: usize = 272;
const CAPTURE_BYTES: usize = WIDTH * HEIGHT * 2;
const BMP_ROW: usize = WIDTH * 3;
const BMP_HEADER: usize = 54;

fn read_capture(path: &Path) -> io::Result<Vec<u8>> {
    let mut data = Vec::with_capacity(CAPTURE_BYTES + 1);
    File::open(path)?
        .take((CAPTURE_BYTES + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() != CAPTURE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "captura deve conter exatamente 261120 bytes RGB565",
        ));
    }
    Ok(data)
}

fn bmp(data: &[u8]) -> Vec<u8> {
    debug_assert_eq!(data.len(), CAPTURE_BYTES);
    let pixel_bytes = BMP_ROW * HEIGHT;
    let mut out = Vec::with_capacity(BMP_HEADER + pixel_bytes);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((BMP_HEADER + pixel_bytes) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(BMP_HEADER as u32).to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(WIDTH as i32).to_le_bytes());
    out.extend_from_slice(&(HEIGHT as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for row in data.as_chunks::<{ WIDTH * 2 }>().0.iter().rev() {
        for pixel in row.as_chunks::<2>().0 {
            let value = u16::from_le_bytes([pixel[0], pixel[1]]);
            let red = ((value >> 11) & 31) as u8;
            let green = ((value >> 5) & 63) as u8;
            let blue = (value & 31) as u8;
            out.extend_from_slice(&[
                (blue << 3) | (blue >> 2),
                (green << 2) | (green >> 4),
                (red << 3) | (red >> 2),
            ]);
        }
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
struct Difference {
    pixels: usize,
    first: (usize, usize),
    min: (usize, usize),
    max: (usize, usize),
}
fn compare(a: &[u8], b: &[u8]) -> Option<Difference> {
    debug_assert_eq!(a.len(), CAPTURE_BYTES);
    debug_assert_eq!(b.len(), CAPTURE_BYTES);
    let mut result: Option<Difference> = None;
    for (index, (left, right)) in a
        .as_chunks::<2>()
        .0
        .iter()
        .zip(b.as_chunks::<2>().0)
        .enumerate()
    {
        if left == right {
            continue;
        }
        let position = (index % WIDTH, index / WIDTH);
        match &mut result {
            None => {
                result = Some(Difference {
                    pixels: 1,
                    first: position,
                    min: position,
                    max: position,
                })
            }
            Some(diff) => {
                diff.pixels += 1;
                diff.min.0 = diff.min.0.min(position.0);
                diff.min.1 = diff.min.1.min(position.1);
                diff.max.0 = diff.max.0.max(position.0);
                diff.max.1 = diff.max.1.max(position.1);
            }
        }
    }
    result
}

fn run(args: &[std::ffi::OsString]) -> Result<bool, Box<dyn std::error::Error>> {
    if args.len() != 3 {
        return Err("uso: axia-capture bmp ENTRADA SAIDA | compare PRIMEIRA SEGUNDA".into());
    }
    if args[0] == "bmp" {
        let input = read_capture(Path::new(&args[1]))?;
        let image = bmp(&input);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(Path::new(&args[2]))?;
        output.write_all(&image)?;
        println!("BMP gerado: 480 x 272");
        Ok(true)
    } else if args[0] == "compare" {
        let first = read_capture(Path::new(&args[1]))?;
        let second = read_capture(Path::new(&args[2]))?;
        match compare(&first, &second) {
            None => {
                println!("Capturas identicas: {CAPTURE_BYTES} bytes");
                Ok(true)
            }
            Some(diff) => {
                println!("Pixels diferentes: {} de {}", diff.pixels, WIDTH * HEIGHT);
                println!("Primeiro: ({}, {})", diff.first.0, diff.first.1);
                println!(
                    "Area: ({}, {}) a ({}, {}) inclusive",
                    diff.min.0, diff.min.1, diff.max.0, diff.max.1
                );
                Ok(false)
            }
        }
    } else {
        Err("uso: axia-capture bmp ENTRADA SAIDA | compare PRIMEIRA SEGUNDA".into())
    }
}
fn main() -> ExitCode {
    match run(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("Axia: {error}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn write_pixel(image: &mut [u8], x: usize, y: usize, color: u16) {
        let at = (y * WIDTH + x) * 2;
        image[at..at + 2].copy_from_slice(&color.to_le_bytes());
    }
    #[test]
    fn bmp_encodes_corners_as_bgr_in_bottom_up_rows() {
        let mut image = vec![0; CAPTURE_BYTES];
        write_pixel(&mut image, 0, 0, 0xf800);
        write_pixel(&mut image, WIDTH - 1, 0, 0x07e0);
        write_pixel(&mut image, 0, HEIGHT - 1, 0x001f);
        write_pixel(&mut image, WIDTH - 1, HEIGHT - 1, 0xffff);
        let data = bmp(&image);
        assert_eq!(data.len(), BMP_HEADER + WIDTH * HEIGHT * 3);
        assert_eq!(&data[..2], b"BM");
        assert_eq!(
            u32::from_le_bytes(data[2..6].try_into().unwrap()) as usize,
            data.len()
        );
        assert_eq!(&data[18..22], &(WIDTH as u32).to_le_bytes());
        assert_eq!(&data[22..26], &(HEIGHT as u32).to_le_bytes());
        assert_eq!(&data[54..57], &[255, 0, 0]);
        assert_eq!(
            &data[54 + (WIDTH - 1) * 3..54 + WIDTH * 3],
            &[255, 255, 255]
        );
        let top = 54 + (HEIGHT - 1) * BMP_ROW;
        assert_eq!(&data[top..top + 3], &[0, 0, 255]);
        assert_eq!(&data[top + (WIDTH - 1) * 3..top + WIDTH * 3], &[0, 255, 0]);
    }
    #[test]
    fn compare_counts_pixels_and_bounds_not_changed_bytes() {
        let first = vec![0; CAPTURE_BYTES];
        let mut second = first.clone();
        assert_eq!(compare(&first, &second), None);
        write_pixel(&mut second, 479, 0, 0xffff);
        write_pixel(&mut second, 2, 271, 0x0100);
        write_pixel(&mut second, 3, 10, 0x0001);
        assert_eq!(
            compare(&first, &second),
            Some(Difference {
                pixels: 3,
                first: (479, 0),
                min: (2, 0),
                max: (479, 271)
            })
        );
    }
}
