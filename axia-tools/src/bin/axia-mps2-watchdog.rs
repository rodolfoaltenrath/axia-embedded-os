//! Verify watchdog reset and reboot in the emulated MPS2, without touching a device.
#[cfg(unix)]
mod unix {
    use serde_json::{json, Value};
    use std::env;
    use std::error::Error;
    use std::fs::{self, File};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    type Result<T> = std::result::Result<T, Box<dyn Error>>;
    const BOOT: &str = "AXIA: MPS2 watchdog boot\n";
    const FED: &str = "AXIA: MPS2 watchdog fed\n";

    struct Guest {
        child: Child,
        directory: PathBuf,
    }
    impl Drop for Guest {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = fs::remove_dir_all(&self.directory);
        }
    }

    fn receive(reader: &mut BufReader<UnixStream>) -> Result<Value> {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err("QMP disconnected".into());
        }
        Ok(serde_json::from_str(&line)?)
    }
    fn command(reader: &mut BufReader<UnixStream>, command: &str) -> Result<()> {
        writeln!(reader.get_mut(), "{}", json!({"execute": command}))?;
        loop {
            let message = receive(reader)?;
            if message.get("error").is_some() {
                return Err(format!("QMP {command} failed: {message}").into());
            }
            if matches!(message["event"].as_str(), Some("WATCHDOG" | "RESET")) {
                return Err(format!("unexpected early event: {message}").into());
            }
            if message.get("return").is_some() {
                return Ok(());
            }
        }
    }

    fn check_reset_event(message: &Value, watchdog_seen: &mut bool) -> Result<bool> {
        match message["event"].as_str() {
            Some("WATCHDOG") if !*watchdog_seen && message["data"]["action"] == "reset" => {
                *watchdog_seen = true;
                Ok(false)
            }
            Some("WATCHDOG" | "RESET") if !*watchdog_seen => {
                Err(format!("unexpected watchdog event: {message}").into())
            }
            Some("WATCHDOG") => Err(format!("duplicate watchdog event: {message}").into()),
            Some("RESET") => Ok(true),
            _ => Ok(false),
        }
    }
    fn check_log(output: &str, hang: bool) -> Result<()> {
        let mut boots = output.split(BOOT);
        let _ = boots.next();
        let first = boots.next().ok_or("first boot missing")?;
        if boots.next().is_none() {
            return Err("second boot missing".into());
        }
        let expected = if hang {
            "AXIA: MPS2 CPU stalled\n"
        } else {
            "AXIA: MPS2 missing participant detected\n"
        };
        if first.matches(FED).count() != 8
            || !first.contains(expected)
            || first.contains("FAILED")
            || (hang && first.contains("missing participant detected"))
        {
            return Err(format!("unexpected guest behavior before reset: {first:?}").into());
        }
        Ok(())
    }

    pub fn run() -> Result<()> {
        let mut args = env::args_os().skip(1);
        let image = args
            .next()
            .ok_or("usage: axia-mps2-watchdog IMAGE [--hang] [--qemu PATH]")?;
        let mut qemu = "qemu-system-arm".into();
        let mut qemu_specified = false;
        let mut hang = false;
        while let Some(arg) = args.next() {
            if arg == "--hang" && !hang {
                hang = true;
            } else if arg == "--qemu" && !qemu_specified {
                qemu = args.next().ok_or("missing --qemu path")?;
                qemu_specified = true;
            } else {
                return Err("invalid or repeated argument".into());
            }
        }
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory =
            env::temp_dir().join(format!("axia-mps2-watchdog-{}-{nonce}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let qmp_path = directory.join("qmp.sock");
        let log_path = directory.join("guest.log");
        let spawn = || -> Result<Child> {
            let log = File::create(&log_path)?;
            Ok(Command::new(qemu)
                .args(["-M", "mps2-an385", "-nographic", "-S", "-qmp"])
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
        let mut guest = Guest { child, directory };
        let deadline = Instant::now() + Duration::from_secs(30);
        let stream = loop {
            match UnixStream::connect(&qmp_path) {
                Ok(stream) => break stream,
                Err(error) => {
                    if let Some(status) = guest.child.try_wait()? {
                        return Err(format!("QEMU exited before QMP: {status}").into());
                    }
                    if Instant::now() >= deadline {
                        return Err(format!("QMP connection timeout: {error}").into());
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut reader = BufReader::new(stream);
        if receive(&mut reader)?.get("QMP").is_none() {
            return Err("missing QMP greeting".into());
        }
        command(&mut reader, "qmp_capabilities")?;
        command(&mut reader, "cont")?;
        let mut watchdog_seen = false;
        loop {
            if Instant::now() >= deadline {
                return Err("watchdog reset timeout".into());
            }
            let message = receive(&mut reader)?;
            if check_reset_event(&message, &mut watchdog_seen)? {
                break;
            }
        }
        loop {
            let output = fs::read_to_string(&log_path)?;
            if output.matches(BOOT).count() >= 2 {
                check_log(&output, hang)?;
                break;
            }
            if let Some(status) = guest.child.try_wait()? {
                return Err(format!("QEMU exited ({status}): {output:?}").into());
            }
            if Instant::now() >= deadline {
                return Err(format!("guest did not reboot: {output:?}").into());
            }
            thread::sleep(Duration::from_millis(20));
        }
        println!(
            "AXIA: MPS2 {}: watchdog reset and reboot OK",
            if hang {
                "CPU stall"
            } else {
                "missing participant"
            }
        );
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn validates_watchdog_sequence_and_action() {
            let mut seen = false;
            assert!(check_reset_event(&json!({"event":"RESET"}), &mut seen).is_err());
            assert!(check_reset_event(
                &json!({"event":"WATCHDOG","data":{"action":"pause"}}),
                &mut seen
            )
            .is_err());
            assert!(!check_reset_event(
                &json!({"event":"WATCHDOG","data":{"action":"reset"}}),
                &mut seen
            )
            .unwrap());
            assert!(check_reset_event(
                &json!({"event":"WATCHDOG","data":{"action":"reset"}}),
                &mut seen
            )
            .is_err());
            assert!(check_reset_event(&json!({"event":"RESET"}), &mut seen).unwrap());
        }
        #[test]
        fn validates_first_boot_history_and_expected_cause() {
            let make = |cause: &str, feeds| format!("{BOOT}{}{cause}{BOOT}", FED.repeat(feeds));
            assert!(check_log(&make("AXIA: MPS2 CPU stalled\n", 8), true).is_ok());
            assert!(
                check_log(&make("AXIA: MPS2 missing participant detected\n", 8), false).is_ok()
            );
            assert!(check_log(&make("AXIA: MPS2 CPU stalled\n", 7), true).is_err());
            assert!(check_log(&make("AXIA: MPS2 CPU stalled\n", 8), false).is_err());
            assert!(check_log(BOOT, false).is_err());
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
