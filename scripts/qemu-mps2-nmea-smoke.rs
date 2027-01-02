//! Host-side test of synthetic NMEA input over the emulated MPS2 UART0.
use std::env;
use std::error::Error;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Guest {
    child: Child,
    lines: Receiver<String>,
    log: String,
}
impl Drop for Guest {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Guest {
    fn wait_for(&mut self, marker: &str) -> Result<String> {
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            match self.lines.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    self.log.push_str(&line);
                    self.log.push('\n');
                    if line.contains("AXIA: panic:") {
                        return Err(format!("QEMU falhou: {}", self.log).into());
                    }
                    if line.contains(marker) {
                        return Ok(line);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(status) = self.child.try_wait()? {
                        return Err(format!(
                            "QEMU encerrou ({status}) antes de {marker}: {}",
                            self.log
                        )
                        .into());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        Err(format!("mensagem ausente: {marker}; log: {}", self.log).into())
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        let input = self.child.stdin.as_mut().ok_or("stdin do QEMU ausente")?;
        for &byte in data {
            input.write_all(&[byte])?;
            input.flush()?;
            thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let image = args.next().ok_or("uso: qemu-mps2-nmea-smoke imagem")?;
    if args.next().is_some() {
        return Err("uso: qemu-mps2-nmea-smoke imagem".into());
    }
    let qemu = env::var_os("QEMU_SYSTEM_ARM").unwrap_or_else(|| "qemu-system-arm".into());
    let mut child = Command::new(qemu)
        .args([
            "-M",
            "mps2-an385",
            "-nographic",
            "-monitor",
            "none",
            "-serial",
            "stdio",
            "-semihosting-config",
            "enable=on,target=native",
            "-kernel",
        ])
        .arg(image)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("stdout do QEMU ausente")?;
    let stderr = child.stderr.take().ok_or("stderr do QEMU ausente")?;
    let (tx, rx) = mpsc::channel();
    for stream in [
        Box::new(stdout) as Box<dyn std::io::Read + Send>,
        Box::new(stderr),
    ] {
        let tx = tx.clone();
        thread::spawn(move || {
            for line in BufReader::new(stream).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }
    drop(tx);
    let mut guest = Guest {
        child,
        lines: rx,
        log: String::new(),
    };
    guest.wait_for("AXIA: NMEA serial ready")?;
    guest.send(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n")?;
    guest.wait_for("AXIA: NMEA serial speed OK")?;
    guest.wait_for("AXIA: NMEA queue overflow armed")?;
    guest.send(b"X")?;
    guest.wait_for("AXIA: NMEA queue loss OK")?;
    guest.send(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n")?;
    guest.wait_for("AXIA: NMEA serial recovery OK")?;
    guest.send(b"$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n")?;
    guest.wait_for("AXIA: NMEA serial other OK")?;
    guest.send(b"$GPRMC,123519")?;
    guest.wait_for("AXIA: NMEA serial RX IRQ OK")?;
    guest.wait_for("AXIA: NMEA pending IRQ WFI OK")?;
    guest.wait_for("AXIA: NMEA serial partial timeout OK")?;
    guest.send(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n")?;
    guest.wait_for("AXIA: NMEA timeout recovery OK")?;
    guest.send(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*00\r\n")?;
    guest.wait_for("AXIA: NMEA serial checksum loss OK")?;
    guest.send(b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n")?;
    guest.wait_for("AXIA: NMEA checksum recovery OK")?;
    guest.send(b"$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n")?;
    guest.wait_for("AXIA: NMEA serial no-fix OK")?;
    guest.wait_for("AXIA: decreasing counter and wrap OK")?;
    guest.wait_for("AXIA: speed rate validation and fallback OK")?;
    guest.wait_for("AXIA: Cortex-M3 stack watermark verified")?;
    let stack = guest.wait_for("AXIA: Cortex-M3 observed stack:")?;
    let used: usize = stack
        .strip_prefix("AXIA: Cortex-M3 observed stack: ")
        .and_then(|text| text.strip_suffix(" bytes"))
        .ok_or("relatório de pilha inválido")?
        .parse()?;
    if !(1..65_536).contains(&used) {
        return Err(format!("observação de pilha fora do intervalo: {used}").into());
    }
    guest.wait_for("AXIA: timer deadline OK; telemetry expired OK; idle OK")?;
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = guest.child.try_wait()? {
            if !status.success() {
                return Err(format!("QEMU terminou com {status}: {}", guest.log).into());
            }
            break;
        }
        if Instant::now() >= until {
            return Err(format!("QEMU não encerrou: {}", guest.log).into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    println!("AXIA: MPS2 serial NMEA integration OK");
    Ok(())
}
