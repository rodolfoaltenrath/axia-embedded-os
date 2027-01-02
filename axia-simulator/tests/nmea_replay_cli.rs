use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct TestDirectory(PathBuf);
impl TestDirectory {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "axia-nmea-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn oversized_replay_is_rejected_before_opening_store_or_window() {
    let directory = TestDirectory::new();
    let input = directory.0.join("oversized.nmea");
    let store = directory.0.join("store");
    fs::write(&input, vec![b'x'; 65_537]).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--trip-store")
        .arg(&store)
        .arg("--nmea-replay")
        .arg(&input)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("excede 65536 bytes"));
    assert!(!store.exists());
}

#[test]
fn replay_requires_a_regular_file() {
    let directory = TestDirectory::new();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--nmea-replay")
        .arg(&directory.0)
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("arquivo regular"));
}

#[test]
fn timed_replay_rejects_invalid_schedule_and_conflicting_options_before_opening_store() {
    let directory = TestDirectory::new();
    let input = directory.0.join("timed.nmea");
    let store = directory.0.join("store");
    fs::write(&input, b"100 $x\r\n99 $y\r\n").unwrap();
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--trip-store")
            .arg(&store)
            .arg("--nmea-timed-replay")
            .arg(&input)
            .args(extra)
            .output()
            .unwrap()
    };
    let invalid = run(&[]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("agenda NMEA inválida"));
    assert!(!store.exists());
    let interval = run(&["--nmea-interval-ms", "250"]);
    assert!(!interval.status.success());
    assert!(String::from_utf8_lossy(&interval.stderr).contains("exige --nmea-replay"));
    let conflict = run(&["--nmea-replay", "missing"]);
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("apenas um modo"));
    assert!(!store.exists());
}

#[test]
fn timed_replay_runs_without_a_window_and_reports_expiry_and_trip_gap() {
    let directory = TestDirectory::new();
    let input = directory.0.join("timed.nmea");
    let sentence = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
    let mut bytes = b"0 ".to_vec();
    bytes.extend_from_slice(sentence);
    bytes.extend_from_slice(b"1000 !loss\r\n2000 ");
    bytes.extend_from_slice(sentence);
    fs::write(&input, &bytes).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--run-timed-nmea")
        .arg(&input)
        .args(["--duration-ms", "5000", "--frame-ms", "1000"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("Quadros: 6; amostras: 6; entradas processadas: 3"));
    assert!(report.contains("Velocidade válida em 4 amostras; indisponível em 2"));
    assert!(report.contains("Última amostra: 5000 ms; velocidade: indisponível"));
    assert!(report.contains(
        "Fontes na última amostra (5000 ms): principal expirada; reserva qualidade indisponível"
    ));
    assert!(
        report.contains("Viagem iniciada: true; distância: 22777 mm; distância completa: false")
    );
    assert!(report.contains("Entradas pendentes: false"));
    assert!(!report.contains("4807.038"));
    assert_eq!(fs::read(&input).unwrap(), bytes);
}

#[test]
fn headless_timed_replay_bounds_work_and_rejects_stale_buffered_recovery() {
    let directory = TestDirectory::new();
    let input = directory.0.join("timed.nmea");
    let sentence = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n";
    let mut bytes = b"0 ".to_vec();
    bytes.extend_from_slice(sentence);
    bytes.extend_from_slice(b"0 !loss\r\n1 ");
    bytes.extend_from_slice(sentence);
    fs::write(&input, bytes).unwrap();
    let run = |duration, frame| {
        Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--run-timed-nmea")
            .arg(&input)
            .args(["--duration-ms", duration, "--frame-ms", frame])
            .output()
            .unwrap()
    };
    let output = run("3000", "1000");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("entradas processadas: 3"));
    assert!(report.contains("Última amostra: 3000 ms; velocidade: indisponível"));
    assert!(!run("100000", "1").status.success());
    assert!(!run("1000", "0").status.success());
}

#[test]
fn headless_report_identifies_the_time_of_the_last_sample() {
    let directory = TestDirectory::new();
    let input = directory.0.join("timed.nmea");
    fs::write(
        &input,
        b"500 $GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--run-timed-nmea")
        .arg(&input)
        .args(["--duration-ms", "3600", "--frame-ms", "100"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("Última amostra: 3000 ms; velocidade: 41 km/h"));
}

#[test]
fn virtual_render_reports_kernel_expiry_between_samples() {
    let directory = TestDirectory::new();
    let input = directory.0.join("timed.nmea");
    fs::write(
        &input,
        b"500 $GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n",
    )
    .unwrap();
    let run = |duration: &str| {
        Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--run-timed-nmea")
            .arg(&input)
            .args([
                "--duration-ms",
                duration,
                "--frame-ms",
                "100",
                "--sample-ms",
                "10000",
                "--render",
            ])
            .output()
            .unwrap()
    };
    let output = run("5600");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("Última amostra: 500 ms; velocidade: 41 km/h"));
    assert!(report.contains(
        "Fontes na última amostra (500 ms): principal selecionada; reserva qualidade indisponível"
    ));
    assert!(report.contains("Qualidade da velocidade no painel: desatualizada"));
    assert!(report.contains("renderizações:"));
    assert!(!run("500000").status.success());
}

#[test]
fn configured_speed_rate_rejects_a_jump_and_keeps_the_trip_gap() {
    let directory = TestDirectory::new();
    let input = directory.0.join("rate.nmea");
    fn sentence(speed: &str) -> String {
        let payload = format!("GPRMC,123519,A,4807.038,N,01131.000,E,{speed},084.4,230394,003.1,W");
        let checksum = payload.bytes().fold(0, |sum, byte| sum ^ byte);
        format!("${payload}*{checksum:02X}\r\n")
    }
    let normal = sentence("022.4");
    let jump = sentence("100.0");
    fs::write(&input, format!("0 {normal}1000 {jump}2000 {normal}")).unwrap();
    let run = |duration: &str, extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--run-timed-nmea")
            .arg(&input)
            .args(["--duration-ms", duration, "--frame-ms", "1000"])
            .args(extra)
            .output()
            .unwrap()
    };
    let rejected = run("1000", &["--speed-rate-limit", "10"]);
    assert!(
        rejected.status.success(),
        "{}",
        String::from_utf8_lossy(&rejected.stderr)
    );
    let report = String::from_utf8(rejected.stdout).unwrap();
    assert!(report.contains("Última amostra: 1000 ms; velocidade: indisponível"));
    assert!(report.contains("principal qualidade inválida"));
    let recovered = run("2000", &["--speed-rate-limit", "10"]);
    assert!(recovered.status.success());
    let report = String::from_utf8(recovered.stdout).unwrap();
    assert!(report.contains("Última amostra: 2000 ms; velocidade: 41 km/h"));
    assert!(report.contains("distância completa: false"));
    let unfiltered = run("1000", &[]);
    assert!(String::from_utf8_lossy(&unfiltered.stdout).contains("velocidade: 185 km/h"));
    assert!(!run("1000", &["--speed-rate-limit", "x"]).status.success());
    assert!(!run(
        "1000",
        &["--speed-rate-limit", "1", "--speed-rate-limit", "2"]
    )
    .status
    .success());
}

#[test]
fn replay_interval_is_validated_before_opening_files_or_a_window() {
    let directory = TestDirectory::new();
    let missing = directory.0.join("missing.nmea");
    let store = directory.0.join("store");
    for interval in ["0", "49", "60001", "nan"] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--trip-store")
            .arg(&store)
            .arg("--nmea-replay")
            .arg(&missing)
            .arg("--nmea-interval-ms")
            .arg(interval)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("intervalo NMEA"));
        assert!(!store.exists());
    }
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .args(["--nmea-interval-ms", "250"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("exige --nmea-replay"));
    for interval in ["50", "60000"] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--nmea-replay")
            .arg(&missing)
            .args(["--nmea-interval-ms", interval])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("intervalo NMEA"));
    }
}

#[test]
fn replay_latency_is_validated_before_opening_files_or_a_window() {
    let directory = TestDirectory::new();
    let missing = directory.0.join("missing.nmea");
    let store = directory.0.join("store");
    for latency in ["-1", "60001", "nan"] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--trip-store")
            .arg(&store)
            .arg("--nmea-replay")
            .arg(&missing)
            .args(["--nmea-latency-ms", latency])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("atraso NMEA"));
        assert!(!store.exists());
    }
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .args(["--nmea-latency-ms", "100"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("exige --nmea-replay"));
    for latency in ["0", "60000"] {
        let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg("--nmea-replay")
            .arg(&missing)
            .args(["--nmea-latency-ms", latency])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("atraso NMEA"));
    }
    let duplicate = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--nmea-replay")
        .arg(&missing)
        .args(["--nmea-latency-ms", "1", "--nmea-latency-ms", "2"])
        .output()
        .unwrap();
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("mais de uma vez"));
}

#[test]
fn inspect_reports_mixed_stream_without_opening_window_or_exposing_positions() {
    let directory = TestDirectory::new();
    let input = directory.0.join("recording.nmea");
    let content = b"$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n$GPRMC,123519,V,,,,,,,230394,,,N*51\r\n$GPRMC,broken*00\r\npartial";
    fs::write(&input, content).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--inspect-nmea")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout).unwrap();
    for text in [
        "Linhas: 5",
        "Velocidade valida: 1",
        "Velocidade indisponivel: 1",
        "Outras sentencas verificadas: 1",
        "Linhas rejeitadas: 2",
        "checksum: 1, formato: 1",
        "Velocidade observada: 41 a 41 km/h",
    ] {
        assert!(output.contains(text), "missing {text:?} in {output:?}");
    }
    assert!(!output.contains("4807.038"));
    assert!(!output.contains("01131.000"));
    assert_eq!(fs::read(&input).unwrap(), content);
}

#[test]
fn inspect_empty_and_invalid_inputs_are_explicit() {
    let directory = TestDirectory::new();
    let input = directory.0.join("empty.nmea");
    fs::write(&input, []).unwrap();
    let run = |option: &str, path: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
            .arg(option)
            .arg(path)
            .output()
            .unwrap()
    };
    for option in ["--inspect-nmea", "--inspect-nmea-stream"] {
        let empty = run(option, &input);
        assert!(empty.status.success());
        assert!(
            String::from_utf8_lossy(&empty.stdout).contains("Velocidade observada: indisponivel")
        );
        assert!(!run(option, &directory.0).status.success());
    }
    fs::write(&input, vec![b'x'; 65_537]).unwrap();
    for option in ["--inspect-nmea", "--inspect-nmea-stream"] {
        assert!(!run(option, &input).status.success());
    }
}

#[test]
fn inspect_raw_stream_resynchronizes_and_reports_incomplete_tail() {
    let directory = TestDirectory::new();
    let input = directory.0.join("serial.bin");
    let mut content = b"noise\0$incomplete$GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n$GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47\r\n$GPRMC,broken*00\r\n$".to_vec();
    content.extend_from_slice(&[b'X'; 83]);
    content.extend_from_slice(b"$GPRMC,partial");
    fs::write(&input, &content).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_axia-simulator"))
        .arg("--inspect-nmea-stream")
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = String::from_utf8(result.stdout).unwrap();
    for text in [
        "Eventos: 6",
        "Velocidade valida: 1",
        "Outras sentencas verificadas: 1",
        "Ocorrencias rejeitadas: 4",
        "checksum: 1, formato: 3",
        "Velocidade observada: 41 a 41 km/h",
    ] {
        assert!(output.contains(text), "missing {text:?} in {output:?}");
    }
    assert!(!output.contains("4807.038"));
    assert!(!output.contains("01131.000"));
    assert_eq!(fs::read(&input).unwrap(), content);
}
