//! QEMU-only clock-loss integration test with a synthetic storage service.
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const SIZE: usize = 36;

struct Guest {
    process: Child,
    dir: PathBuf,
    log: PathBuf,
}
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Guest {
    fn output(&mut self) -> Result<String> {
        let log = fs::read_to_string(&self.log)?;
        if self.process.try_wait()?.is_some()
            || log.contains("display FAILED")
            || log.contains("QEMU fatal ")
        {
            return Err(format!("QEMU falhou: {log}").into());
        }
        Ok(log)
    }
    fn wait(&mut self, marker: &str, previous: usize) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let log = self.output()?;
            if log.matches(marker).count() > previous {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(format!("mensagem ausente: {marker}; {log}").into());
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
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                stream.set_write_timeout(Some(Duration::from_secs(5)))?;
                return Ok(stream);
            }
            Err(error) if Instant::now() >= deadline => return Err(error.into()),
            Err(_) => {
                guest.output()?;
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
fn ensure_no_storage_request(storage: &mut UnixStream) -> Result<()> {
    let mut byte = [0u8; 1];
    storage.set_read_timeout(Some(Duration::from_millis(800)))?;
    match storage.read(&mut byte) {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(())
        }
        Ok(0) => Err("conexão de armazenamento foi encerrada".into()),
        Ok(_) => Err("nova operação de armazenamento após perda do relógio".into()),
        Err(error) => Err(error.into()),
    }
}
fn run(image: &std::ffi::OsStr, qemu: &std::ffi::OsStr, hold_sync: bool) -> Result<()> {
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = env::temp_dir().join(format!("axia-clock-{}-{unique}", std::process::id()));
    fs::create_dir(&dir)?;
    let log = dir.join("qemu.log");
    let output = File::create(&log)?;
    let serial_path = dir.join("serial.sock");
    let storage_path = dir.join("storage.sock");
    let process = match Command::new(qemu)
        .args([
            "-M", "raspi0", "-display", "none", "-monitor", "none", "-serial",
        ])
        .arg(format!("unix:{},server=on,wait=off", serial_path.display()))
        .arg("-serial")
        .arg(format!("unix:{},server=on,wait=on", storage_path.display()))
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
    let mut guest = Guest { process, dir, log };
    let mut storage = connect(&storage_path, &mut guest)?;
    let mut serial = connect(&serial_path, &mut guest)?;
    guest.wait("AXIA: QEMU raspi0 display ready\n", 0)?;
    let mut op = [0u8; 1];
    let mut slots = [[0xff; SIZE]; 2];
    storage.read_exact(&mut op)?;
    if op != [b'R'] {
        return Err("primeira operação não é leitura".into());
    }
    let mut slot = [0u8; 1];
    storage.read_exact(&mut slot)?;
    if slot != [0] {
        return Err("primeiro slot inesperado".into());
    }
    if hold_sync {
        storage.write_all(&[0])?;
        storage.write_all(&slots[0])?;
        storage.read_exact(&mut op)?;
        storage.read_exact(&mut slot)?;
        if op != [b'R'] || slot != [1] {
            return Err("segunda leitura inesperada".into());
        }
        storage.write_all(&[0])?;
        storage.write_all(&slots[1])?;
        guest.wait("AXIA: QEMU dashboard checkpoint empty\n", 0)?;
        serial.write_all(b"r")?;
        guest.wait("AXIA: QEMU dashboard reset pending\n", 0)?;
        loop {
            storage.read_exact(&mut op)?;
            match op[0] {
                b'R' => {
                    storage.read_exact(&mut slot)?;
                    let data = slots.get(usize::from(slot[0])).ok_or("slot inválido")?;
                    storage.write_all(&[0])?;
                    storage.write_all(data)?;
                }
                b'W' => {
                    storage.read_exact(&mut slot)?;
                    let data = slots.get_mut(usize::from(slot[0])).ok_or("slot inválido")?;
                    storage.read_exact(data)?;
                    storage.write_all(&[0])?;
                }
                b'S' => break,
                _ => return Err("operação de armazenamento inesperada".into()),
            }
        }
    }
    let before = guest.output()?;
    let reset_count = before.matches("AXIA: QEMU trip reset\n").count();
    // Hold a presentation failure at the same time as the storage operation.
    // The clock fault must still reach degraded mode without presenting the
    // failed frame or accepting the late storage response.
    serial.write_all(b"p")?;
    guest.wait("AXIA: QEMU presentation interrupted\n", 0)?;
    guest.wait("AXIA: QEMU presentation failed\n", 0)?;
    serial.write_all(b"z")?;
    guest.wait("AXIA: QEMU clock fault interface ready\n", 0)?;
    guest.wait("AXIA: QEMU clock fault idle\n", 0)?;
    // Deliver the held response after fault mode; it must never be consumed
    // as permission to continue the old transaction or confirm a reset.
    storage.write_all(&[0])?;
    if !hold_sync {
        storage.write_all(&slots[0])?;
    }
    ensure_no_storage_request(&mut storage)?;
    serial.write_all(b"ry")?;
    let engine = guest
        .output()?
        .matches("AXIA: QEMU screen engine\n")
        .count();
    serial.write_all(b"2")?;
    guest.wait("AXIA: QEMU screen engine\n", engine)?;
    ensure_no_storage_request(&mut storage)?;
    let after = guest.output()?;
    if after.contains("AXIA: QEMU new clock epoch started\n")
        || after.matches("AXIA: QEMU trip reset\n").count() != reset_count
        || after.contains("AXIA: QEMU dashboard reset saved\n")
        || after.contains("AXIA: QEMU dashboard checkpoint saved\n")
    {
        return Err(format!("operação confirmada após perda do relógio: {after}").into());
    }
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let image = args
        .next()
        .ok_or("uso: qemu-clock-fault-storage IMAGEM [QEMU]")?;
    let qemu = args.next().unwrap_or_else(|| "qemu-system-arm".into());
    if args.next().is_some() {
        return Err("argumentos em excesso".into());
    }
    run(&image, &qemu, false)?;
    run(&image, &qemu, true)?;
    println!("AXIA: QEMU clock loss with failed display and pending storage read and sync OK");
    Ok(())
}
