//! QEMU-only integration test, built with rustc and requiring no Rust dependencies.
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Guest {
    process: Child,
    dir: PathBuf,
    log: PathBuf,
    allow_input_loss: bool,
}
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Guest {
    fn check(&mut self) -> Result<String> {
        let output = fs::read_to_string(&self.log)?;
        if self.process.try_wait()?.is_some()
            || output.contains("display FAILED")
            || output.contains("QEMU fatal ")
            || output.contains("supervision fault")
            || (!self.allow_input_loss && output.contains("UART input lost"))
        {
            return Err(format!("QEMU falhou: {output}").into());
        }
        Ok(output)
    }
    fn wait_marker(&mut self, marker: &str, previous: usize) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let output = self.check()?;
            if output.matches(marker).count() > previous {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("mensagem ausente: {marker}; log: {output}").into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
fn connect(path: &Path, guest: &mut Guest) -> Result<UnixStream> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match UnixStream::connect(path) {
            Ok(stream) => {
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                return Ok(stream);
            }
            Err(error) if Instant::now() >= deadline => return Err(error.into()),
            Err(_) => {
                guest.check()?;
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
fn prompt(stream: &mut UnixStream) -> Result<()> {
    let mut buffer = Vec::new();
    let mut byte = [0];
    while !buffer.ends_with(b"(qemu) ") {
        stream.read_exact(&mut byte)?;
        buffer.push(byte[0]);
        if buffer.len() > 65_536 {
            return Err("resposta excessiva do monitor".into());
        }
    }
    Ok(())
}
fn capture_frame(guest: &mut Guest, monitor: &mut UnixStream) -> Result<Vec<u8>> {
    guest.check()?;
    let path = guest.dir.join("screen.ppm");
    writeln!(monitor, "screendump {}", path.display())?;
    prompt(monitor)?;
    let bytes = fs::read(path)?;
    let mut lines = bytes.splitn(4, |&byte| byte == b'\n');
    if lines.next() != Some(&b"P6"[..])
        || lines.next() != Some(&b"480 272"[..])
        || lines.next() != Some(&b"255"[..])
    {
        return Err("captura de framebuffer inesperada".into());
    }
    let pixels = lines.next().ok_or("captura incompleta")?;
    if pixels.len() != 480 * 272 * 3 {
        return Err("captura incompleta".into());
    }
    Ok(pixels.to_vec())
}
fn wait_frame(
    guest: &mut Guest,
    monitor: &mut UnixStream,
    predicate: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pixels = capture_frame(guest, monitor)?;
        if predicate(&pixels) {
            return Ok(pixels);
        }
        if Instant::now() >= deadline {
            return Err("framebuffer não alcançou o estado esperado".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}
fn title_sum(pixels: &[u8]) -> u64 {
    let mut sum = 0u64;
    for y in 84..101 {
        for &byte in &pixels[(y * 480 + 15) * 3..(y * 480 + 160) * 3] {
            sum += u64::from(byte);
        }
    }
    sum
}
fn speed_area(pixels: &[u8]) -> Vec<u8> {
    let mut area = Vec::with_capacity((192 - 14) * (185 - 102) * 3);
    for y in 102..185 {
        area.extend_from_slice(&pixels[(y * 480 + 14) * 3..(y * 480 + 192) * 3]);
    }
    area
}
fn title_brightness(guest: &mut Guest, monitor: &mut UnixStream) -> Result<u64> {
    Ok(title_sum(&capture_frame(guest, monitor)?))
}
fn wait_title(
    guest: &mut Guest,
    monitor: &mut UnixStream,
    reference: u64,
    ordering: std::cmp::Ordering,
) -> Result<u64> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let current = title_brightness(guest, monitor)?;
        if current.cmp(&reference) == ordering {
            return Ok(current);
        }
        if Instant::now() >= deadline {
            return Err("contraste do título não corresponde ao esperado".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}
fn status_color(guest: &mut Guest, monitor: &mut UnixStream, red: bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pixels = capture_frame(guest, monitor)?;
        let offset = (214 * 480 + 16) * 3;
        let (r, g, b) = (
            pixels[offset] as u16,
            pixels[offset + 1] as u16,
            pixels[offset + 2] as u16,
        );
        if if red {
            2 * r > 3 * g && 2 * r > 3 * b
        } else {
            g > r && g > b
        } {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("indicador não mudou de cor".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let image = args
        .next()
        .ok_or("uso: qemu-required-speed-smoke IMAGEM [QEMU]")?;
    let qemu = args.next().unwrap_or_else(|| "qemu-system-arm".into());
    if args.next().is_some() {
        return Err("argumentos em excesso".into());
    }
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = env::temp_dir().join(format!("axia-required-{}-{unique}", std::process::id()));
    fs::create_dir(&dir)?;
    let log = dir.join("qemu.log");
    let output = File::create(&log)?;
    let serial_path = dir.join("serial.sock");
    let monitor_path = dir.join("monitor.sock");
    let process = match Command::new(qemu)
        .args(["-M", "raspi0", "-display", "none", "-serial"])
        .arg(format!("unix:{},server=on,wait=off", serial_path.display()))
        .arg("-monitor")
        .arg(format!(
            "unix:{},server=on,wait=off",
            monitor_path.display()
        ))
        .args(["-semihosting-config", "enable=on,target=native", "-kernel"])
        .arg(image)
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(output))
        .spawn()
    {
        Ok(process) => process,
        Err(error) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(error.into());
        }
    };
    let mut guest = Guest {
        process,
        dir,
        log,
        allow_input_loss: false,
    };
    guest.wait_marker("AXIA: QEMU raspi0 display ready\n", 0)?;
    let mut serial = connect(&serial_path, &mut guest)?;
    let mut monitor = connect(&monitor_path, &mut guest)?;
    prompt(&mut monitor)?;
    guest.wait_marker("AXIA: QEMU startup confirmed\n", 0)?;
    let marker_offset = (71 * 480 + 14) * 3;
    let baseline = wait_frame(&mut guest, &mut monitor, |pixels| {
        pixels[marker_offset] > 150
            && u16::from(pixels[marker_offset]) > u16::from(pixels[marker_offset + 1]) * 2
    })?;
    let home = "AXIA: QEMU screen home\n";
    let engine = "AXIA: QEMU screen engine\n";
    let mut count = guest.check()?.matches(home).count();
    serial.write_all(b"k")?;
    guest.wait_marker(home, count)?;
    let high = wait_frame(&mut guest, &mut monitor, |pixels| {
        title_sum(pixels) > title_sum(&baseline)
    })?;
    serial.write_all(b"v")?;
    guest.wait_marker("AXIA: QEMU viewport inset\n", 0)?;
    let inset = wait_frame(&mut guest, &mut monitor, |pixels| {
        pixels[marker_offset..marker_offset + 3] == [0, 0, 0] && pixels != high
    })?;
    let engine_count = guest.check()?.matches(engine).count();
    serial.write_all(b"2")?;
    guest.wait_marker(engine, engine_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels != inset)?;
    count = guest.check()?.matches(home).count();
    serial.write_all(b"1")?;
    guest.wait_marker(home, count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == inset)?;
    serial.write_all(b"v")?;
    guest.wait_marker("AXIA: QEMU viewport full\n", 0)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == high)?;
    count = guest.check()?.matches(home).count();
    serial.write_all(b"k")?;
    guest.wait_marker(home, count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == baseline)?;
    serial.write_all(b"l")?;
    guest.wait_marker("AXIA: QEMU live telemetry enabled\n", 0)?;
    guest.wait_marker("AXIA: QEMU telemetry update\n", 0)?;
    status_color(&mut guest, &mut monitor, false)?;
    let day = title_brightness(&mut guest, &mut monitor)?;
    count = guest.check()?.matches(home).count();
    serial.write_all(b"n")?;
    guest.wait_marker(home, count)?;
    let night = wait_title(&mut guest, &mut monitor, day, std::cmp::Ordering::Less)?;
    count = guest.check()?.matches(home).count();
    serial.write_all(b"k")?;
    guest.wait_marker(home, count)?;
    wait_title(&mut guest, &mut monitor, night, std::cmp::Ordering::Greater)?;
    count = guest.check()?.matches(home).count();
    serial.write_all(b"k")?;
    guest.wait_marker(home, count)?;
    wait_title(&mut guest, &mut monitor, night, std::cmp::Ordering::Equal)?;
    count = guest.check()?.matches(home).count();
    serial.write_all(b"n")?;
    guest.wait_marker(home, count)?;
    wait_title(&mut guest, &mut monitor, day, std::cmp::Ordering::Equal)?;
    serial.write_all(b"g")?;
    guest.wait_marker("AXIA: QEMU speed updates suppressed\n", 0)?;
    guest.wait_marker(
        "AXIA: QEMU required speed missing while source status normal\n",
        0,
    )?;
    status_color(&mut guest, &mut monitor, true)?;
    let missing_speed = speed_area(&capture_frame(&mut guest, &mut monitor)?);
    let previous_engine = guest.check()?.matches(engine).count();
    serial.write_all(b"2")?;
    guest.wait_marker(engine, previous_engine)?;
    let previous_home = guest.check()?.matches(home).count();
    serial.write_all(b"1")?;
    guest.wait_marker(home, previous_home)?;
    serial.write_all(b"g")?;
    guest.wait_marker("AXIA: QEMU speed updates resumed\n", 0)?;
    guest.wait_marker(
        "AXIA: QEMU required speed restored or source status changed\n",
        0,
    )?;
    status_color(&mut guest, &mut monitor, false)?;
    guest.allow_input_loss = true;
    serial.write_all(b"o")?;
    guest.wait_marker("AXIA: QEMU UART input lost\n", 0)?;
    status_color(&mut guest, &mut monitor, true)?;
    let output = guest.check()?;
    let engine_count = output.matches("AXIA: QEMU screen engine\n").count();
    let home_count = output.matches("AXIA: QEMU screen home\n").count();
    let telemetry_count = output.matches("AXIA: QEMU telemetry update\n").count();
    serial.write_all(b"2")?;
    guest.wait_marker("AXIA: QEMU screen engine\n", engine_count)?;
    serial.write_all(b"1")?;
    guest.wait_marker("AXIA: QEMU screen home\n", home_count)?;
    guest.wait_marker("AXIA: QEMU telemetry update\n", telemetry_count)?;
    status_color(&mut guest, &mut monitor, true)?;
    let before_fault = capture_frame(&mut guest, &mut monitor)?;
    if speed_area(&before_fault) == missing_speed {
        return Err("velocidade não estava visível antes da falha do relógio".into());
    }
    let reset_count = guest.check()?.matches("AXIA: QEMU trip reset\n").count();
    serial.write_all(b"z")?;
    guest.wait_marker("AXIA: QEMU clock fault mode\n", 0)?;
    guest.wait_marker("AXIA: QEMU clock fault interface ready\n", 0)?;
    let unavailable = wait_frame(&mut guest, &mut monitor, |pixels| {
        speed_area(pixels) == missing_speed
    })?;
    let idle = "AXIA: QEMU clock fault idle\n";
    guest.wait_marker(idle, 0)?;
    let idle_count = guest.check()?.matches(idle).count();
    thread::sleep(Duration::from_millis(300));
    if guest.check()?.matches(idle).count() != idle_count {
        return Err("painel não permaneceu ocioso após falha do relógio".into());
    }
    serial.write_all(b"r")?;
    guest.wait_marker(idle, idle_count)?;
    if guest.check()?.matches("AXIA: QEMU trip reset\n").count() != reset_count {
        return Err("reset não deve ser confirmado sem relógio confiável".into());
    }
    let engine_count = guest.check()?.matches(engine).count();
    serial.write_all(b"t")?;
    guest.wait_marker("AXIA: QEMU clock fault pending UART IRQ\n", 0)?;
    guest.wait_marker(engine, engine_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels != unavailable)?;
    let home_count = guest.check()?.matches(home).count();
    serial.write_all(b"1")?;
    guest.wait_marker(home, home_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == unavailable)?;
    let home_count = guest.check()?.matches(home).count();
    serial.write_all(b"k")?;
    guest.wait_marker(home, home_count)?;
    let high_fault = wait_frame(&mut guest, &mut monitor, |pixels| {
        title_sum(pixels) > title_sum(&unavailable)
    })?;
    let inset_count = guest
        .check()?
        .matches("AXIA: QEMU viewport inset\n")
        .count();
    serial.write_all(b"v")?;
    guest.wait_marker("AXIA: QEMU viewport inset\n", inset_count)?;
    let fault_inset = wait_frame(&mut guest, &mut monitor, |pixels| {
        pixels[marker_offset..marker_offset + 3] == [0, 0, 0] && pixels != high_fault
    })?;
    let engine_count = guest.check()?.matches(engine).count();
    serial.write_all(b"2")?;
    guest.wait_marker(engine, engine_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels != fault_inset)?;
    let home_count = guest.check()?.matches(home).count();
    serial.write_all(b"1")?;
    guest.wait_marker(home, home_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == fault_inset)?;
    let full_count = guest.check()?.matches("AXIA: QEMU viewport full\n").count();
    serial.write_all(b"v")?;
    guest.wait_marker("AXIA: QEMU viewport full\n", full_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == high_fault)?;
    let home_count = guest.check()?.matches(home).count();
    serial.write_all(b"k")?;
    guest.wait_marker(home, home_count)?;
    wait_frame(&mut guest, &mut monitor, |pixels| pixels == unavailable)?;
    let trip_count = guest.check()?.matches("AXIA: QEMU screen trip\n").count();
    let telemetry_count = guest
        .check()?
        .matches("AXIA: QEMU telemetry update\n")
        .count();
    let incomplete_count = guest
        .check()?
        .matches("AXIA: QEMU trip distance incomplete\n")
        .count();
    let permit_count = guest
        .check()?
        .matches("AXIA: QEMU supervision permit\n")
        .count();
    // Wait for the acknowledgment before sending more: the probe drains all
    // old input at the explicit synthetic epoch boundary.
    serial.write_all(b"y")?;
    guest.wait_marker("AXIA: QEMU old input queued for clock retry\n", 0)?;
    guest.wait_marker("AXIA: QEMU new clock epoch started\n", 0)?;
    guest.wait_marker("AXIA: QEMU telemetry update\n", telemetry_count)?;
    guest.wait_marker("AXIA: QEMU trip distance incomplete\n", incomplete_count)?;
    guest.wait_marker("AXIA: QEMU supervision permit\n", permit_count)?;
    if guest.check()?.matches("AXIA: QEMU screen trip\n").count() != trip_count {
        return Err("comando antigo atravessou a troca de época".into());
    }
    wait_frame(&mut guest, &mut monitor, |pixels| {
        speed_area(pixels) != missing_speed
    })?;
    let engine_count = guest.check()?.matches(engine).count();
    serial.write_all(b"2")?;
    guest.wait_marker(engine, engine_count)?;
    println!("AXIA: viewport, contrast, clock fault and explicit synthetic recovery OK");
    Ok(())
}
