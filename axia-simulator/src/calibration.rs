//! Optional calibration for the simulator's mouse, not a hardware driver.
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use axia_hal::touch::{AffineTouchMapper, CalibrationPoint};
use axia_render::Rect;

const MAX_BYTES: u64 = 8_192;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub fn load(path: &Path, output: Rect) -> io::Result<AffineTouchMapper> {
    let mut text = String::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_BYTES as usize {
        return Err(invalid("arquivo de calibração excede 8192 bytes"));
    }
    parse(&text, output)
}

pub(crate) fn parse(text: &str, output: Rect) -> io::Result<AffineTouchMapper> {
    let mut header = false;
    let mut calibration = Vec::new();
    let mut checks = Vec::new();
    let mut tolerance = None;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if !header {
            if line != "axia-touch-v1" {
                return Err(invalid("cabeçalho de calibração inválido"));
            }
            header = true;
            continue;
        }
        let parts: Vec<_> = line.split_whitespace().collect();
        match parts.as_slice() {
            ["point" | "check", x, y, px, py] => {
                let parse_i32 = |value: &str| {
                    value
                        .parse::<i32>()
                        .map_err(|_| invalid(format!("coordenada inválida na linha {}", index + 1)))
                };
                let point = CalibrationPoint {
                    raw: (parse_i32(x)?, parse_i32(y)?),
                    pixel: (parse_i32(px)?, parse_i32(py)?),
                };
                if parts[0] == "point" {
                    calibration.push(point);
                } else {
                    checks.push(point);
                }
            }
            ["tolerance", value] if tolerance.is_none() => {
                tolerance =
                    Some(value.parse::<u32>().map_err(|_| {
                        invalid(format!("tolerância inválida na linha {}", index + 1))
                    })?);
            }
            _ => {
                return Err(invalid(format!(
                    "linha de calibração inválida: {}",
                    index + 1
                )))
            }
        }
    }
    if !header {
        return Err(invalid("cabeçalho de calibração ausente"));
    }
    let points: [CalibrationPoint; 3] = calibration
        .try_into()
        .map_err(|_| invalid("são necessários exatamente três pontos de calibração"))?;
    let mapper = AffineTouchMapper::new(points, output)
        .ok_or_else(|| invalid("pontos de calibração inválidos ou degenerados"))?;
    let limit = tolerance.ok_or_else(|| invalid("tolerância de calibração ausente"))?;
    mapper
        .verify(&checks, limit)
        .map_err(|error| invalid(format!("verificação de calibração falhou: {error:?}")))?;
    Ok(mapper)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "axia-touch-v1\npoint 100 200 0 0\npoint 1100 300 479 0\npoint 200 2200 0 271\ncheck 650 1250 240 136\ntolerance 0\n";
    fn viewport() -> Rect {
        Rect::new(0, 0, 480, 272)
    }

    #[test]
    fn accepts_verified_calibration_and_rejects_bad_checkpoints() {
        let mapper = parse(VALID, viewport()).unwrap();
        assert_eq!(mapper.map(650, 1250), Some((240, 136)));
        assert_eq!(mapper.map(1200, 2300), Some((479, 271)));
        let inaccurate = VALID.replace("check 650 1250 240 136", "check 650 1250 230 136");
        assert!(parse(&inaccurate, viewport())
            .err()
            .unwrap()
            .to_string()
            .contains("ExcessiveError"));
        let missing = VALID.replace("check 650 1250 240 136\n", "");
        assert!(parse(&missing, viewport())
            .err()
            .unwrap()
            .to_string()
            .contains("NoPoints"));
        let out_of_range = VALID.replace("check 650 1250 240 136", "check 99 200 0 0");
        assert!(parse(&out_of_range, viewport())
            .err()
            .unwrap()
            .to_string()
            .contains("Unmapped"));
    }

    #[test]
    fn rejects_unknown_versions_degenerate_points_and_ambiguous_config() {
        for invalid_text in [
            VALID.replace("axia-touch-v1", "axia-touch-v2"),
            VALID.replace("point 200 2200 0 271", "point 600 250 0 271"),
            VALID.replace("tolerance 0", "tolerance 0\ntolerance 1"),
            VALID.replace("tolerance 0", "tolerance -1"),
            VALID.replace("point 100 200 0 0", "point 100 200 480 0"),
        ] {
            assert!(parse(&invalid_text, viewport()).is_err());
        }
    }

    #[test]
    fn loads_verified_file_without_modifying_it() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "axia-calibration-{}-{}.txt",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, VALID).unwrap();
        let mapper = load(&path, viewport()).unwrap();
        assert_eq!(mapper.map(650, 1250), Some((240, 136)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), VALID);
        std::fs::remove_file(path).unwrap();
    }
}
