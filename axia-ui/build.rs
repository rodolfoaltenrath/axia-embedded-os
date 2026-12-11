use std::{env, fmt::Write, fs, path::PathBuf};

fn main() {
    let path = "../assets/fonts/IBMPlexSans.ttf";
    println!("cargo:rerun-if-changed={path}");
    let font = fontdue::Font::from_bytes(fs::read(path).unwrap(), fontdue::FontSettings::default())
        .unwrap();
    let mut bitmaps = Vec::new();
    let mut code = String::from("static GLYPHS: &[Glyph] = &[\n");
    // Large glyphs are only used for dynamic numeric values; the smallest
    // size retains the complete UI alphabet and punctuation. Keep fallback
    // sizes in sync with `fitted_size` and the units drawn by the dashboard.
    for size in [10, 12, 14, 20, 30, 32, 72] {
        let chars: Vec<u32> = if size == 10 {
            (32u32..=126)
                .chain([0x00b0, 0x00c2, 0x00c3, 0x00c7, 0x00c9, 0x00cd, 0x00d3])
                .collect()
        } else {
            let mut chars: Vec<u32> = "0123456789-.:?".chars().map(u32::from).collect();
            if size == 12 {
                chars.extend("km/hV".chars().map(u32::from));
            }
            if size == 20 {
                chars.push(u32::from('°'));
                chars.extend("MODE RUPCA".chars().map(u32::from));
            }
            chars
        };
        for cp in chars {
            let (m, pixels) = font.rasterize(char::from_u32(cp).unwrap(), size as f32);
            let offset = bitmaps.len();
            bitmaps.extend(pixels);
            writeln!(code, "Glyph {{ size: {size}, code: {cp}, x: {}, y: {}, width: {}, height: {}, advance: {}, offset: {offset} }},", m.xmin, m.ymin, m.width, m.height, (m.advance_width * 64.0).round() as i32).unwrap();
        }
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("glyphs.rs"), code).unwrap();
    fs::write(out.join("glyphs.bin"), bitmaps).unwrap();
}
