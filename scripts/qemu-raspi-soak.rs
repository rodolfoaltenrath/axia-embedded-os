//! Bounded-memory endurance probe for the emulated ARMv6 dashboard.
//! The timings include the host and QEMU and are not target performance data.
use std::collections::{HashMap, VecDeque};
use std::env;
use std::error::Error;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const READY: &str = "AXIA: QEMU raspi0 display ready";
const TICK: &str = "AXIA: QEMU telemetry update";
const PERMIT: &str = "AXIA: QEMU supervision permit";
const HOME: &str = "AXIA: QEMU screen home";
const ENGINE: &str = "AXIA: QEMU screen engine";
const TRIP: &str = "AXIA: QEMU screen trip";
const BACKUP: &str = "AXIA: QEMU speed source backup";
const UNAVAILABLE: &str = "AXIA: QEMU speed source unavailable";
const PRIMARY: &str = "AXIA: QEMU speed source primary";
const MARKERS: &[&str] = &[
    READY,
    TICK,
    PERMIT,
    HOME,
    ENGINE,
    TRIP,
    BACKUP,
    UNAVAILABLE,
    PRIMARY,
    "AXIA: QEMU live telemetry enabled",
    "AXIA: QEMU startup confirmed",
    "AXIA: QEMU trip reset",
    "AXIA: QEMU telemetry paused",
    "AXIA: QEMU telemetry resumed",
];

#[derive(Default)]
struct Log {
    counts: HashMap<&'static str, u64>,
    recent: VecDeque<String>,
    error: Option<String>,
}
impl Log {
    fn line(&mut self, line: &[u8]) {
        let line = String::from_utf8_lossy(line)
            .trim_end_matches('\r')
            .to_owned();
        if self.recent.len() == 40 {
            self.recent.pop_front();
        }
        self.recent.push_back(line.clone());
        if let Some(marker) = MARKERS.iter().find(|&&marker| line == marker) {
            let count = self.counts.entry(marker).or_default();
            *count = count.saturating_add(1);
            if *marker == READY && *count > 1 {
                self.error = Some("unexpected guest reboot".into());
            }
        }
        if [
            "display FAILED",
            "QEMU fatal ",
            "UART input lost",
            "supervision fault",
            "recovery ready",
        ]
        .iter()
        .any(|marker| line.contains(marker))
        {
            self.error = Some(line);
        }
    }
    fn count(&self, marker: &str) -> u64 {
        self.counts.get(marker).copied().unwrap_or(0)
    }
}
fn read_output(mut input: impl Read, log: Arc<Mutex<Log>>) {
    let mut buf = [0; 1024];
    let mut line = Vec::with_capacity(4096);
    loop {
        match input.read(&mut buf) {
            Ok(0) => break,
            Ok(count) => {
                for &byte in &buf[..count] {
                    if byte == b'\n' {
                        if let Ok(mut log) = log.lock() {
                            log.line(&line);
                        }
                        line.clear();
                    } else if line.len() < 4096 {
                        line.push(byte);
                    } else if let Ok(mut log) = log.lock() {
                        log.error = Some("guest log line too long".into());
                    }
                }
            }
            Err(error) => {
                if let Ok(mut log) = log.lock() {
                    log.error = Some(format!("guest output error: {error}"));
                }
                break;
            }
        }
    }
    if !line.is_empty() {
        if let Ok(mut log) = log.lock() {
            log.line(&line);
        }
    }
}
struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Guest {
    child: Child,
    dir: TempDir,
    log: Arc<Mutex<Log>>,
    readers: Vec<JoinHandle<()>>,
}
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}
impl Guest {
    fn check(&mut self) -> Result<()> {
        let log = self.log.lock().map_err(|_| "guest log lock poisoned")?;
        if log.error.is_some() || self.child.try_wait()?.is_some() {
            return Err(format!("QEMU failed: {:?}; recent: {:?}", log.error, log.recent).into());
        }
        Ok(())
    }
    fn count(&self, marker: &str) -> Result<u64> {
        Ok(self
            .log
            .lock()
            .map_err(|_| "guest log lock poisoned")?
            .count(marker))
    }
    fn wait(&mut self, marker: &str, after: u64, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            self.check()?;
            if self.count(marker)? > after {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let log = self.log.lock().map_err(|_| "guest log lock poisoned")?;
                return Err(format!("missing {marker:?}; recent: {:?}", log.recent).into());
            }
            thread::sleep(Duration::from_millis(20));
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
fn pixels(guest: &mut Guest, monitor: &mut UnixStream) -> Result<Vec<u8>> {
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
fn region(frame: &[u8], x0: usize, y0: usize, x1: usize, y1: usize) -> Vec<u8> {
    let mut result = Vec::with_capacity((x1 - x0) * (y1 - y0) * 3);
    for y in y0..y1 {
        result.extend_from_slice(&frame[(y * 480 + x0) * 3..(y * 480 + x1) * 3]);
    }
    result
}
fn label(frame: &[u8]) -> Vec<u8> {
    region(frame, 15, 84, 160, 101)
}
fn speed(frame: &[u8]) -> Vec<u8> {
    region(frame, 14, 102, 192, 185)
}
fn wait_label(
    guest: &mut Guest,
    monitor: &mut UnixStream,
    expected: &[u8],
    equal: bool,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let frame = pixels(guest, monitor)?;
        if (label(&frame) == expected) == equal {
            return Ok(frame);
        }
        if Instant::now() >= deadline {
            return Err("screen title did not reach expected state".into());
        }
        thread::sleep(Duration::from_millis(40));
    }
}
#[derive(Default)]
struct Latency {
    samples: u64,
    total: Duration,
    max: Duration,
}
fn send(
    guest: &mut Guest,
    serial: &mut UnixStream,
    key: &[u8],
    marker: &str,
    latency: &mut Latency,
) -> Result<()> {
    let before = guest.count(marker)?;
    let start = Instant::now();
    serial.write_all(key)?;
    guest.wait(marker, before, Duration::from_secs(15))?;
    let elapsed = start.elapsed();
    latency.samples += 1;
    latency.total += elapsed;
    latency.max = latency.max.max(elapsed);
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let image = args
        .next()
        .ok_or("usage: qemu-raspi-soak IMAGE [--duration SECONDS] [--qemu EXECUTABLE]")?;
    let mut qemu = std::ffi::OsString::from("qemu-system-arm");
    let mut duration = 60u64;
    while let Some(flag) = args.next() {
        if flag == "--qemu" {
            qemu = args.next().ok_or("missing QEMU executable")?;
        } else if flag == "--duration" {
            duration = args
                .next()
                .ok_or("missing duration")?
                .to_str()
                .ok_or("invalid duration")?
                .parse()?;
        } else {
            return Err(format!("unknown argument: {flag:?}").into());
        }
    }
    if duration < 15 {
        return Err("duration must be at least 15 seconds".into());
    }
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = env::temp_dir().join(format!("axia-soak-{}-{unique}", std::process::id()));
    fs::create_dir(&path)?;
    let dir = TempDir(path);
    let serial_path = dir.0.join("serial.sock");
    let monitor_path = dir.0.join("monitor.sock");
    let launched = Instant::now();
    let mut child = Command::new(qemu)
        .args(["-M", "raspi0", "-display", "none", "-serial"])
        .arg(format!("unix:{},server=on,wait=off", serial_path.display()))
        .arg("-monitor")
        .arg(format!(
            "unix:{},server=on,wait=off",
            monitor_path.display()
        ))
        .args(["-semihosting-config", "enable=on,target=native", "-kernel"])
        .arg(image)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let log = Arc::new(Mutex::new(Log::default()));
    let stdout = child.stdout.take().ok_or("missing QEMU stdout")?;
    let stderr = child.stderr.take().ok_or("missing QEMU stderr")?;
    let mut readers = Vec::new();
    for input in [Box::new(stdout) as Box<dyn Read + Send>, Box::new(stderr)] {
        let log = Arc::clone(&log);
        readers.push(thread::spawn(move || read_output(input, log)));
    }
    let mut guest = Guest {
        child,
        dir,
        log,
        readers,
    };
    guest.wait(READY, 0, Duration::from_secs(30))?;
    let boot_elapsed = launched.elapsed();
    let mut serial = connect(&mut guest, &serial_path)?;
    let mut monitor = connect(&mut guest, &monitor_path)?;
    prompt(&mut monitor)?;
    let mut latency = Latency::default();
    send(
        &mut guest,
        &mut serial,
        b"l",
        "AXIA: QEMU live telemetry enabled",
        &mut latency,
    )?;
    guest.wait("AXIA: QEMU startup confirmed", 0, Duration::from_secs(15))?;
    let count = guest.count(TICK)?;
    guest.wait(TICK, count, Duration::from_secs(15))?;
    let home = label(&pixels(&mut guest, &mut monitor)?);
    send(&mut guest, &mut serial, b"2", ENGINE, &mut latency)?;
    let engine = label(&wait_label(&mut guest, &mut monitor, &home, false)?);
    send(&mut guest, &mut serial, b"3", TRIP, &mut latency)?;
    let trip = label(&wait_label(&mut guest, &mut monitor, &engine, false)?);
    if home == engine || home == trip || engine == trip {
        return Err("screen titles are not distinct".into());
    }
    send(&mut guest, &mut serial, b"1", HOME, &mut latency)?;
    let first_speed = speed(&wait_label(&mut guest, &mut monitor, &home, true)?);
    let count = guest.count(TICK)?;
    guest.wait(TICK, count + 1, Duration::from_secs(15))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while speed(&pixels(&mut guest, &mut monitor)?) == first_speed {
        if Instant::now() >= deadline {
            return Err("live speed did not visibly update".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let valid_speed = speed(&pixels(&mut guest, &mut monitor)?);
    send(
        &mut guest,
        &mut serial,
        b"s",
        "AXIA: QEMU telemetry paused",
        &mut latency,
    )?;
    let expiry = Instant::now() + Duration::from_secs(7);
    while Instant::now() < expiry {
        guest.check()?;
        thread::sleep(Duration::from_millis(100));
    }
    let stale_speed = speed(&pixels(&mut guest, &mut monitor)?);
    if stale_speed == valid_speed {
        return Err("speed did not visibly expire".into());
    }
    send(
        &mut guest,
        &mut serial,
        b"s",
        "AXIA: QEMU telemetry resumed",
        &mut latency,
    )?;
    let count = guest.count(TICK)?;
    guest.wait(TICK, count, Duration::from_secs(15))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while speed(&pixels(&mut guest, &mut monitor)?) == stale_speed {
        if Instant::now() >= deadline {
            return Err("speed did not recover after timeout".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let start = Instant::now();
    let mut cycles = 0u64;
    let tick_start = guest.count(TICK)?;
    let permit_start = guest.count(PERMIT)?;
    let mut next_progress = Duration::from_secs(60);
    while start.elapsed().as_secs() < duration || cycles == 0 {
        let tick_before = guest.count(TICK)?;
        let permit_before = guest.count(PERMIT)?;
        let speed_before = speed(&wait_label(&mut guest, &mut monitor, &home, true)?);
        send(&mut guest, &mut serial, b"xxxxxxx2", ENGINE, &mut latency)?;
        wait_label(&mut guest, &mut monitor, &engine, true)?;
        send(&mut guest, &mut serial, b"3", TRIP, &mut latency)?;
        wait_label(&mut guest, &mut monitor, &trip, true)?;
        send(&mut guest, &mut serial, b"1", HOME, &mut latency)?;
        wait_label(&mut guest, &mut monitor, &home, true)?;
        send(&mut guest, &mut serial, b"n", HOME, &mut latency)?;
        wait_label(&mut guest, &mut monitor, &home, false)?;
        send(&mut guest, &mut serial, b"n", HOME, &mut latency)?;
        wait_label(&mut guest, &mut monitor, &home, true)?;
        for (key, marker) in [
            (b'f', BACKUP),
            (b'b', UNAVAILABLE),
            (b'b', BACKUP),
            (b'f', PRIMARY),
            (b'i', BACKUP),
            (b'b', UNAVAILABLE),
            (b'b', BACKUP),
            (b'i', PRIMARY),
            (b'r', "AXIA: QEMU trip reset"),
        ] {
            send(&mut guest, &mut serial, &[key], marker, &mut latency)?;
        }
        guest.wait(TICK, tick_before, Duration::from_secs(15))?;
        guest.wait(PERMIT, permit_before, Duration::from_secs(15))?;
        let count = guest.count(TICK)?;
        guest.wait(TICK, count, Duration::from_secs(15))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let current = speed(&pixels(&mut guest, &mut monitor)?);
            if current != speed_before && current != stale_speed {
                break;
            }
            if Instant::now() >= deadline {
                return Err("speed stopped changing during soak".into());
            }
            thread::sleep(Duration::from_millis(50));
        }
        cycles += 1;
        if start.elapsed() >= next_progress {
            println!(
                "AXIA: QEMU soak running: {:.0}s, {cycles} cycles",
                start.elapsed().as_secs_f64()
            );
            next_progress = start.elapsed() + Duration::from_secs(60);
        }
    }
    guest.check()?;
    println!("AXIA: QEMU soak OK: {:.1}s, {cycles} cycles, {} confirmed commands, {} telemetry updates, {} permits, mean {:.1}ms, max {:.1}ms, host-observed startup {:.1}ms", start.elapsed().as_secs_f64(), latency.samples, guest.count(TICK)? - tick_start, guest.count(PERMIT)? - permit_start, latency.total.as_secs_f64() * 1000.0 / latency.samples as f64, latency.max.as_secs_f64() * 1000.0, boot_elapsed.as_secs_f64() * 1000.0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_counts_markers_and_retains_only_recent_lines() {
        let mut input = format!("{READY}\n{TICK}\n");
        for index in 0..200 {
            input.push_str(&format!("untracked {index}\n"));
        }
        input.push_str(&format!("{TICK}\n{PERMIT}\n"));
        let log = Arc::new(Mutex::new(Log::default()));
        read_output(input.as_bytes(), Arc::clone(&log));
        let log = log.lock().unwrap();
        assert_eq!(log.count(READY), 1);
        assert_eq!(log.count(TICK), 2);
        assert_eq!(log.count(PERMIT), 1);
        assert_eq!(log.counts.len(), 3);
        assert_eq!(log.recent.len(), 40);
        assert!(log.error.is_none());
    }

    #[test]
    fn stream_detects_reboots_failures_and_oversized_lines() {
        for input in [
            format!("{READY}\n{READY}\n"),
            "AXIA: QEMU UART input lost\n".into(),
            "x".repeat(100_000),
        ] {
            let log = Arc::new(Mutex::new(Log::default()));
            read_output(input.as_bytes(), Arc::clone(&log));
            let log = log.lock().unwrap();
            assert!(log.error.is_some());
            assert!(log.recent.iter().all(|line| line.len() <= 4096));
        }
    }
}
