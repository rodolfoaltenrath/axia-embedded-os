//! QEMU-only legacy boot-history migration test; no external Rust crates.
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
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
            || log.contains("supervision fault")
            || log.contains("UART input lost")
            || log.contains("recovery retry unavailable")
            || log.matches("AXIA: QEMU startup recorded\n").count() > 1
        {
            return Err(format!("QEMU falhou: {log}").into());
        }
        Ok(log)
    }
    fn wait(&mut self, marker: &str) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let log = self.output()?;
            if log.contains(marker) {
                return Ok(log);
            }
            if Instant::now() >= deadline {
                return Err(format!("mensagem ausente: {marker}; log: {log}").into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
fn connect(path: &Path, guest: &mut Guest) -> Result<UnixStream> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match UnixStream::connect(path) {
            Ok(stream) => return Ok(stream),
            Err(error) if Instant::now() >= deadline => return Err(error.into()),
            Err(_) => {
                guest.output()?;
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
fn run(image: &Path, qemu: &Path, history: &[u8; 16], recovery: bool) -> Result<()> {
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = env::temp_dir().join(format!("axia-legacy-{}-{unique}", std::process::id()));
    fs::create_dir(&dir)?;
    let log = dir.join("guest.log");
    let fixture = dir.join("history.bin");
    let serial_path = dir.join("serial.sock");
    fs::write(&fixture, history)?;
    let output = File::create(&log)?;
    let process = match Command::new(qemu)
        .args(["-M", "raspi0", "-display", "none", "-serial"])
        .arg(format!("unix:{},server=on,wait=off", serial_path.display()))
        .args([
            "-monitor",
            "none",
            "-semihosting-config",
            "enable=on,target=native",
        ])
        .arg("-device")
        .arg(format!(
            "loader,file={},addr=0x01fff000,force-raw=on",
            fixture.display()
        ))
        .arg("-kernel")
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
    let mut serial = connect(&serial_path, &mut guest)?;
    if recovery {
        let log = guest.wait("AXIA: QEMU recovery ready\n")?;
        if log.contains("AXIA: QEMU raspi0 display ready\n") {
            return Err("boot legado ambíguo iniciou sem autorização".into());
        }
        serial.write_all(b"r")?;
        guest.wait("AXIA: QEMU recovery retry started\n")?;
    }
    let log = guest.wait("AXIA: QEMU startup confirmed\n")?;
    if !recovery && log.contains("AXIA: QEMU recovery ready\n") {
        return Err("boot legado sem falhas entrou em recuperação".into());
    }
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let image = args
        .next()
        .ok_or("uso: qemu-legacy-boot-smoke IMAGEM [QEMU]")?;
    let qemu = args.next().unwrap_or_else(|| "qemu-system-arm".into());
    if args.next().is_some() {
        return Err("argumentos em excesso".into());
    }
    // V2 Starting, generation 7, with two failures or none, and valid CRCs.
    const AMBIGUOUS: [u8; 16] = [65, 88, 66, 72, 2, 0, 2, 0, 7, 0, 0, 0, 220, 233, 81, 127];
    const FRESH: [u8; 16] = [65, 88, 66, 72, 2, 0, 0, 0, 7, 0, 0, 0, 215, 72, 153, 50];
    run(Path::new(&image), Path::new(&qemu), &AMBIGUOUS, true)?;
    run(Path::new(&image), Path::new(&qemu), &FRESH, false)?;
    println!("AXIA: QEMU legacy boot migration and authorized retry OK");
    Ok(())
}
