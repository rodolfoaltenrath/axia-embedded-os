//! Exercise the QEMU dashboard's supervision and warning policy on the host.
//! This uses synthetic input and does not validate a physical watchdog.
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
const READY: &str = "AXIA: QEMU raspi0 display ready\n";
const PERMIT: &str = "AXIA: QEMU supervision permit\n";
const FAULT: &str = "AXIA: QEMU supervision fault\n";

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Guest {
    child: Child,
    dir: TempDir,
    log: PathBuf,
    expect_fault: bool,
}
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Guest {
    fn check(&mut self) -> Result<String> {
        let output = fs::read_to_string(&self.log)?;
        if self.child.try_wait()?.is_some()
            || output.contains("display FAILED")
            || output.contains("QEMU fatal ")
            || output.contains("UART input lost")
            || output.contains("recovery ready")
            || output.matches(READY).count() > 1
            || (!self.expect_fault && output.contains(FAULT))
        {
            return Err(format!("QEMU failed: {output}").into());
        }
        Ok(output)
    }
    fn wait(&mut self, marker: &str, previous: usize) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let output = self.check()?;
            if output.matches(marker).count() > previous {
                return Ok(output);
            }
            if Instant::now() >= deadline {
                return Err(
                    format!("missing {marker:?} after {previous} occurrences: {output}").into(),
                );
            }
            thread::sleep(Duration::from_millis(30));
        }
    }
}
fn connect(guest: &mut Guest, path: &Path) -> Result<UnixStream> {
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
fn prompt(monitor: &mut UnixStream) -> Result<()> {
    let mut response = Vec::new();
    let mut byte = [0];
    while !response.ends_with(b"(qemu) ") {
        monitor.read_exact(&mut byte)?;
        response.push(byte[0]);
        if response.len() > 65_536 {
            return Err("QEMU monitor response too large".into());
        }
    }
    Ok(())
}
fn capture(guest: &mut Guest, monitor: &mut UnixStream) -> Result<Vec<u8>> {
    guest.check()?;
    let path = guest.dir.0.join("screen.ppm");
    writeln!(monitor, "screendump {}", path.display())?;
    prompt(monitor)?;
    let data = fs::read(path)?;
    let mut parts = data.splitn(4, |&byte| byte == b'\n');
    if parts.next() != Some(&b"P6"[..])
        || parts.next() != Some(&b"480 272"[..])
        || parts.next() != Some(&b"255"[..])
    {
        return Err("invalid screenshot header".into());
    }
    let pixels = parts.next().ok_or("missing screenshot pixels")?;
    if pixels.len() != 480 * 272 * 3 {
        return Err("invalid screenshot size".into());
    }
    Ok(pixels.to_vec())
}
fn wait_color(guest: &mut Guest, monitor: &mut UnixStream, red: bool) -> Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pixels = capture(guest, monitor)?;
        let offset = (214 * 480 + 16) * 3;
        let (r, g, b) = (
            u16::from(pixels[offset]),
            u16::from(pixels[offset + 1]),
            u16::from(pixels[offset + 2]),
        );
        let matches = if red {
            2 * r > 3 * g && 2 * r > 3 * b
        } else {
            g > r && g > b
        };
        if matches {
            return Ok(pixels);
        }
        if Instant::now() >= deadline {
            return Err("status indicator did not reach expected color".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn status_area(pixels: &[u8]) -> Vec<u8> {
    let mut area = Vec::with_capacity((220 - 14) * (230 - 209) * 3);
    for y in 209..230 {
        area.extend_from_slice(&pixels[(y * 480 + 14) * 3..(y * 480 + 220) * 3]);
    }
    area
}
fn send(guest: &mut Guest, serial: &mut UnixStream, key: u8, marker: &str) -> Result<()> {
    let previous = guest.check()?.matches(marker).count();
    serial.write_all(&[key])?;
    guest.wait(marker, previous)?;
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let image = args
        .next()
        .ok_or("usage: qemu-raspi-supervisor-smoke IMAGE [--qemu EXECUTABLE]")?;
    let qemu = if let Some(flag) = args.next() {
        if flag != "--qemu" {
            return Err("expected --qemu".into());
        }
        args.next().ok_or("missing QEMU executable")?
    } else {
        "qemu-system-arm".into()
    };
    if args.next().is_some() {
        return Err("unexpected arguments".into());
    }
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = env::temp_dir().join(format!("axia-supervisor-{}-{unique}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = TempDir(path);
    let log = dir.0.join("qemu.log");
    let output = File::create(&log)?;
    let serial_path = dir.0.join("serial.sock");
    let monitor_path = dir.0.join("monitor.sock");
    let child = Command::new(qemu)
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
        .spawn()?;
    let mut guest = Guest {
        child,
        dir,
        log,
        expect_fault: false,
    };
    guest.wait(READY, 0)?;
    let mut serial = connect(&mut guest, &serial_path)?;
    let mut monitor = connect(&mut guest, &monitor_path)?;
    prompt(&mut monitor)?;
    send(
        &mut guest,
        &mut serial,
        b'l',
        "AXIA: QEMU live telemetry enabled\n",
    )?;
    guest.wait(PERMIT, 1)?;
    wait_color(&mut guest, &mut monitor, false)?;
    send(
        &mut guest,
        &mut serial,
        b'f',
        "AXIA: QEMU speed source backup\n",
    )?;
    let reference = status_area(&wait_color(&mut guest, &mut monitor, true)?);
    send(
        &mut guest,
        &mut serial,
        b'f',
        "AXIA: QEMU speed source primary\n",
    )?;
    wait_color(&mut guest, &mut monitor, false)?;
    send(
        &mut guest,
        &mut serial,
        b's',
        "AXIA: QEMU telemetry paused\n",
    )?;
    let previous = guest.check()?.matches(PERMIT).count();
    guest.wait(PERMIT, previous + 1)?;
    send(
        &mut guest,
        &mut serial,
        b's',
        "AXIA: QEMU telemetry resumed\n",
    )?;
    send(
        &mut guest,
        &mut serial,
        b'h',
        "AXIA: QEMU supervision timer reports suppressed\n",
    )?;
    guest.expect_fault = true;
    let failed = guest.wait(FAULT, 0)?;
    let count = failed.matches(PERMIT).count();
    let actual = status_area(&wait_color(&mut guest, &mut monitor, true)?);
    if actual != reference {
        return Err("supervision warning differs from source warning".into());
    }
    send(&mut guest, &mut serial, b'2', "AXIA: QEMU screen engine\n")?;
    thread::sleep(Duration::from_secs(2));
    let after = guest.check()?;
    if after.matches(PERMIT).count() != count || after.matches(FAULT).count() != 1 {
        return Err(format!("supervision did not remain failed: {after}").into());
    }
    println!("AXIA: QEMU dashboard supervision, warning and continued input OK");
    Ok(())
}
