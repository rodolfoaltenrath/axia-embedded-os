//! Verify MPS2 retained recovery and retry behavior in QEMU.
#[cfg(unix)]
mod unix {
    use serde_json::{json, Value};
    use std::env;
    use std::error::Error;
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    type Result<T> = std::result::Result<T, Box<dyn Error>>;
    const BOOT: &str = "AXIA: MPS2 watchdog boot\n";
    const FED: &str = "AXIA: MPS2 watchdog fed\n";
    const MODE: &str = "AXIA: MPS2 recovery mode\n";

    struct Guest {
        child: Child,
        directory: PathBuf,
        deadline: Instant,
    }
    impl Drop for Guest {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_dir_all(&self.directory);
        }
    }
    impl Guest {
        fn connect(&mut self, path: &Path) -> Result<UnixStream> {
            loop {
                match UnixStream::connect(path) {
                    Ok(stream) => return Ok(stream),
                    Err(error) => {
                        if let Some(status) = self.child.try_wait()? {
                            return Err(
                                format!("QEMU exited before socket {path:?}: {status}").into()
                            );
                        }
                        if Instant::now() >= self.deadline {
                            return Err(format!("socket timeout {path:?}: {error}").into());
                        }
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }
        fn wait_log(&mut self, condition: impl Fn(&str) -> bool) -> Result<String> {
            loop {
                let log = fs::read_to_string(self.directory.join("guest.log"))?;
                if log.contains("AXIA: MPS2 watchdog FAILED") {
                    return Err(format!("guest failed: {log:?}").into());
                }
                if self.child.try_wait()?.is_some() {
                    return Err(format!("QEMU exited: {log:?}").into());
                }
                if condition(&log) {
                    return Ok(log);
                }
                if Instant::now() >= self.deadline {
                    return Err(format!("guest log timeout: {log:?}").into());
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    struct Qmp {
        reader: BufReader<UnixStream>,
        events: Vec<Value>,
    }
    impl Qmp {
        fn receive(&mut self) -> Result<Value> {
            let mut line = String::new();
            if self.reader.read_line(&mut line)? == 0 {
                return Err("QMP disconnected".into());
            }
            let message: Value = serde_json::from_str(&line)?;
            if message.get("event").is_some() {
                self.events.push(message.clone());
            }
            Ok(message)
        }
        fn command(&mut self, name: &str) -> Result<()> {
            writeln!(self.reader.get_mut(), "{}", json!({"execute":name}))?;
            loop {
                let message = self.receive()?;
                if message.get("error").is_some() {
                    return Err(format!("QMP {name}: {message}").into());
                }
                if message.get("return").is_some() {
                    return Ok(());
                }
            }
        }
        fn check_events(&self, watchdogs: usize, resets: usize) -> Result<()> {
            let watches: Vec<_> = self
                .events
                .iter()
                .filter(|e| e["event"] == "WATCHDOG")
                .collect();
            let reset_count = self.events.iter().filter(|e| e["event"] == "RESET").count();
            if watches.len() != watchdogs
                || reset_count != resets
                || watches.iter().any(|e| e["data"]["action"] != "reset")
            {
                return Err(format!("unexpected QMP events: {:?}", self.events).into());
            }
            Ok(())
        }
    }
    fn check_counts(log: &str, boots: usize, feeds: usize, modes: usize) -> Result<()> {
        if log.matches(BOOT).count() != boots
            || log.matches(FED).count() != feeds
            || log.matches(MODE).count() != modes
        {
            return Err(format!("unexpected startup history: {log:?}").into());
        }
        Ok(())
    }
    fn marker(guest: &mut Guest, text: &str, count: usize) -> Result<String> {
        guest.wait_log(|log| log.matches(text).count() >= count)
    }
    pub fn run() -> Result<()> {
        let mut args = env::args_os().skip(1);
        let image = args
            .next()
            .ok_or("usage: axia-mps2-recovery IMAGE [--retry-success] [--qemu PATH]")?;
        let mut qemu = "qemu-system-arm".into();
        let mut qemu_specified = false;
        let mut retry_success = false;
        while let Some(arg) = args.next() {
            if arg == "--retry-success" && !retry_success {
                retry_success = true;
            } else if arg == "--qemu" && !qemu_specified {
                qemu = args.next().ok_or("missing --qemu path")?;
                qemu_specified = true;
            } else {
                return Err("invalid or repeated argument".into());
            }
        }
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory =
            env::temp_dir().join(format!("axia-mps2-recovery-{}-{nonce}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let qmp_path = directory.join("qmp.sock");
        let serial_path = directory.join("serial.sock");
        let spawn = || -> Result<Child> {
            let log = File::create(directory.join("guest.log"))?;
            Ok(Command::new(qemu)
                .args(["-M", "mps2-an385", "-nographic", "-serial"])
                .arg(format!("unix:{},server=on,wait=off", serial_path.display()))
                .args(["-monitor", "none", "-S", "-qmp"])
                .arg(format!("unix:{},server=on,wait=off", qmp_path.display()))
                .args([
                    "-watchdog-action",
                    "reset",
                    "-semihosting-config",
                    "enable=on,target=native",
                    "-kernel",
                ])
                .arg(image)
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?)
        };
        let child = match spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = fs::remove_dir_all(&directory);
                return Err(error);
            }
        };
        let mut guest = Guest {
            child,
            directory,
            deadline: Instant::now() + Duration::from_secs(40),
        };
        let qmp = guest.connect(&qmp_path)?;
        qmp.set_read_timeout(Some(Duration::from_secs(15)))?;
        qmp.set_write_timeout(Some(Duration::from_secs(15)))?;
        let mut serial = guest.connect(&serial_path)?;
        serial.set_write_timeout(Some(Duration::from_secs(15)))?;
        let mut qmp = Qmp {
            reader: BufReader::new(qmp),
            events: Vec::new(),
        };
        if qmp.receive()?.get("QMP").is_none() {
            return Err("missing QMP greeting".into());
        }
        qmp.command("qmp_capabilities")?;
        qmp.command("cont")?;
        let log = marker(&mut guest, MODE, 1)?;
        qmp.command("query-status")?;
        check_counts(&log, 3, 16, 1)?;
        qmp.check_events(2, 2)?;
        thread::sleep(Duration::from_millis(1500));
        let log = guest.wait_log(|_| true)?;
        check_counts(&log, 3, 16, 1)?;
        qmp.command("system_reset")?;
        let log = marker(&mut guest, MODE, 2)?;
        qmp.command("query-status")?;
        check_counts(&log, 4, 16, 2)?;
        qmp.check_events(2, 3)?;
        marker(&mut guest, "AXIA: MPS2 recovery console ready\n", 2)?;
        serial.write_all(b"x")?;
        let log = marker(&mut guest, "AXIA: MPS2 recovery command ignored\n", 1)?;
        check_counts(&log, 4, 16, 2)?;
        serial.write_all(b"r")?;
        marker(&mut guest, "AXIA: MPS2 retry authorized\n", 1)?;
        marker(&mut guest, "AXIA: MPS2 retry started\n", 1)?;
        if retry_success {
            let log = marker(&mut guest, "AXIA: MPS2 retry ready confirmed\n", 1)?;
            if log.matches(MODE).count() != 2 || log.matches(BOOT).count() != 5 {
                return Err(format!("successful retry returned to recovery: {log:?}").into());
            }
            qmp.command("system_reset")?;
            let log = guest.wait_log(|log| {
                log.matches(BOOT).count() >= 6
                    && log
                        .rsplit(BOOT)
                        .next()
                        .is_some_and(|last| last.contains(FED))
            })?;
            qmp.command("query-status")?;
            if log.matches(MODE).count() != 2 || log.matches(BOOT).count() != 6 {
                return Err(format!("confirmed readiness not retained: {log:?}").into());
            }
            qmp.check_events(2, 5)?;
            println!("AXIA: MPS2 authorized retry and confirmed readiness OK");
        } else {
            let log = marker(&mut guest, MODE, 3)?;
            qmp.command("query-status")?;
            check_counts(&log, 6, 24, 3)?;
            qmp.check_events(3, 5)?;
            println!("AXIA: MPS2 retained recovery and single authorized retry OK");
        }
        Ok(())
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn checks_event_counts_and_rejects_non_reset_watchdog_actions() {
            let (socket, _peer) = UnixStream::pair().unwrap();
            let mut qmp = Qmp {
                reader: BufReader::new(socket),
                events: vec![
                    json!({"event": "WATCHDOG", "data": {"action": "reset"}}),
                    json!({"event": "RESET"}),
                ],
            };
            assert!(qmp.check_events(1, 1).is_ok());
            assert!(qmp.check_events(2, 1).is_err());
            qmp.events[0]["data"]["action"] = json!("pause");
            assert!(qmp.check_events(1, 1).is_err());
        }
        #[test]
        fn checks_log_counts_instead_of_accepting_missing_or_extra_boots() {
            let log = format!("{}{}{}", BOOT.repeat(3), FED.repeat(16), MODE);
            assert!(check_counts(&log, 3, 16, 1).is_ok());
            assert!(check_counts(&log, 2, 16, 1).is_err());
            assert!(check_counts(&log, 3, 15, 1).is_err());
            assert!(check_counts(&log, 3, 16, 2).is_err());
        }
    }
}
#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    unix::run()
}
#[cfg(not(unix))]
fn main() {
    eprintln!("This QEMU test requires Unix-domain sockets");
    std::process::exit(1);
}
