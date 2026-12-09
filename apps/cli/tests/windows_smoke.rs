#![cfg(windows)]

use std::io::Write;
use std::process::{Command, Stdio};

const CLI: &str = env!("CARGO_BIN_EXE_mmaeterm");

#[test]
fn capabilities_advertises_versioned_native_protocol() {
    let output = Command::new(CLI)
        .args(["capabilities", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["protocol"], 1);
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        report["shells"]
            .as_array()
            .unwrap()
            .iter()
            .any(|shell| { shell["id"] == "cmd" && shell["available"] == true })
    );
    assert!(
        report["operations"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("tasks"))
    );
}

#[test]
fn probe_runs_cmd_inside_conpty() {
    let output = Command::new(CLI).arg("probe").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("ConPTY OK"));
}

#[test]
fn launcher_preserves_initial_directory_io_and_exit_code() {
    let directory = env!("CARGO_MANIFEST_DIR");
    let mut child = Command::new(CLI)
        .args(["shell", "cmd", "--cwd", directory])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"cd\r\nexit 17\r\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(17));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.lines()
            .any(|line| line.eq_ignore_ascii_case(directory)),
        "{text}"
    );
}

fn drive_session(
    executable: &std::path::Path,
    args: &[&str],
    size: Option<mmaeterm_pty::Size>,
    input: &[u8],
) -> (u32, String) {
    use mmaeterm_pty::{Session, Size};
    use std::thread;
    use std::time::{Duration, Instant};

    let mut session = Session::spawn(
        executable,
        args,
        None,
        Size { cols: 80, rows: 24 },
        Vec::new(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut pending = Some(input.to_vec());
    let mut size = size;
    loop {
        if let Some(code) = session.try_wait().unwrap() {
            let output = String::from_utf8_lossy(&session.finish().unwrap()).into_owned();
            assert!(
                pending.is_none(),
                "El shell salió antes de recibir la entrada: {output}"
            );
            return (code, output);
        }
        if Instant::now() >= deadline {
            let output = session.finish().unwrap();
            panic!(
                "La sesión agotó la espera: {:?}",
                String::from_utf8_lossy(&output)
            );
        }
        if session.ready() {
            if let Some(size) = size.take() {
                session.resize(size).unwrap();
            }
            if let Some(bytes) = pending.take() {
                pending = session.try_send(bytes).unwrap();
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn interactive_cli_passes_console_keystrokes_to_nested_conpty() {
    let (code, output) = drive_session(
        std::path::Path::new(CLI),
        &["shell", "--pty", "cmd"],
        None,
        b"set /a 7312+589\rexit 31\r",
    );
    assert_eq!(code, 31, "{output:?}");
    assert!(output.contains("7901"), "{output:?}");
}

fn exercise_ui(
    args: &[&str],
    interact: impl FnOnce(&dyn Fn(&str), &mut dyn FnMut(&[u8])),
) -> String {
    use mmaeterm_pty::{Session, Size};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Clone, Default)]
    struct Output(Arc<Mutex<Vec<u8>>>);

    impl Write for Output {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let output = Output::default();
    let mut session = Session::spawn(
        std::path::Path::new(CLI),
        args,
        None,
        Size {
            cols: 100,
            rows: 24,
        },
        output.clone(),
    )
    .unwrap();
    let wait_for = |needle: &str| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let text = String::from_utf8_lossy(&output.0.lock().unwrap()).into_owned();
            if text.contains(needle) {
                return;
            }
            assert!(Instant::now() < deadline, "Falta {needle}: {text:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    interact(&wait_for, &mut |bytes| {
        assert!(session.try_send(bytes.to_vec()).unwrap().is_none());
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(code) = session.try_wait().unwrap() {
            assert_eq!(
                code,
                0,
                "{:?}",
                String::from_utf8_lossy(&output.0.lock().unwrap())
            );
            break;
        }
        assert!(Instant::now() < deadline, "La interfaz no salió.");
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = session.finish().unwrap();
    String::from_utf8_lossy(&output.0.lock().unwrap()).into_owned()
}

#[test]
fn terminal_ui_accepts_mouse_and_keyboard_over_conpty() {
    exercise_ui(&["ui", "ports"], |wait_for, send| {
        wait_for(" /  Puertos");
        send(b"\x1b[<0;21;2M\x1b[<0;21;2m");
        wait_for(" /  Entorno");
        send(b"\t");
        wait_for(" /  Tareas");
        send(b"q");
    });
}

#[test]
fn git_console_prepares_a_hunk_only_after_explicit_confirmation() {
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Repository(PathBuf);
    impl Drop for Repository {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let repo = Repository(
        std::env::temp_dir().join(format!("mmaeterm-git-ui-{}-{stamp}", std::process::id())),
    );
    fs::create_dir(&repo.0).unwrap();
    let git = |args: &[&str]| {
        let result = Command::new("git.exe")
            .current_dir(&repo.0)
            .args([
                "-c",
                "user.name=MMaeTerm Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=NUL",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    git(&["init", "-b", "main"]);
    let file = repo.0.join("feature.txt");
    fs::write(&file, "original\nsecond\n").unwrap();
    git(&["add", "feature.txt"]);
    git(&["commit", "-m", "initial"]);
    fs::write(&file, "adjusted\nsecond\n").unwrap();

    exercise_ui(
        &["ui", "git", "--cwd", repo.0.to_str().unwrap()],
        |wait_for, send| {
            wait_for("Diff [Enter]");
            send(b"\r");
            wait_for("Fragmento 1");
            send(b"\x1b[B\x1b[B\x1b[B\x1b[B");
            wait_for("Preparar fragmento [Enter]");
            send(b"\r");
            wait_for("Confirmar [s]");
            send(b"\r");
            assert!(git(&["diff", "--cached"]).is_empty());
            send(b"s");
            wait_for("Acción de Git completada");
            send(b"q");
        },
    );
    assert!(git(&["diff", "--cached"]).contains("+adjusted"));
}

#[test]
fn log_console_supports_keyboard_filters() {
    exercise_ui(&["ui", "logs"], |wait_for, send| {
        wait_for("Centro de registros");
        send(b"n");
        wait_for("Todos los orígenes · ERROR");
        send(b"o");
        wait_for("npm · ERROR");
        send(b"t");
        wait_for("npm · ERROR · 15 min");
        send(b"/fixture\r");
        wait_for("15 min · «fixture»");
        send(b"q");
    });
}

#[test]
fn health_console_starts_only_on_request_and_pauses_polling() {
    use std::fs;
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let fixture = Fixture(
        std::env::temp_dir().join(format!("mmaeterm-health-ui-{}-{stamp}", std::process::id())),
    );
    fs::create_dir(&fixture.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    fs::write(
        fixture.0.join("mmaeterm.health.json"),
        serde_json::json!({
            "version":1, "interval_ms":1000,
            "checks":{"web":{"type":"tcp","address":listener.local_addr().unwrap().to_string()}}
        })
        .to_string(),
    )
    .unwrap();
    exercise_ui(
        &["ui", "health", "--cwd", fixture.0.to_str().unwrap()],
        |wait_for, send| {
            wait_for("Listo para comprobar");
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            send(b"p");
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                match listener.accept() {
                    Ok((socket, _)) => {
                        drop(socket);
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "El monitor no inició la muestra."
                        );
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(error) => panic!("{error}"),
                }
            }
            wait_for("web · Disponible");
            send(b"p");
            wait_for("Monitor en pausa");
            std::thread::sleep(Duration::from_millis(1150));
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            send(b"q");
        },
    );
}

#[test]
fn http_console_switches_environment_and_sends_only_after_confirmation() {
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let fixture = Fixture(
        std::env::temp_dir().join(format!("mmaeterm-http-ui-{}-{stamp}", std::process::id())),
    );
    fs::create_dir(&fixture.0).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let base = format!("http://{}", server.local_addr().unwrap());
    fs::write(
        fixture.0.join("mmaeterm.http.json"),
        serde_json::json!({
            "version":1, "default_environment":"local", "environments":{
                "local":{"base":base,"prefix":"local"}, "test":{"base":base,"prefix":"test"}
            },
            "requests":{"salud":{"method":"GET","url":"{{base}}/{{prefix}}/health"}}
        })
        .to_string(),
    )
    .unwrap();
    exercise_ui(
        &["ui", "http", "--cwd", fixture.0.to_str().unwrap()],
        |wait_for, send| {
            wait_for("Peticiones HTTP · local");
            send(b"e");
            wait_for("Peticiones HTTP · test");
            send(b"\r");
            wait_for("Enviar [s]");
            wait_for("/test/health");
            send(b"\r");
            std::thread::sleep(Duration::from_millis(180));
            assert_eq!(
                server.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            send(b"s");
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut socket = loop {
                match server.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "La petición confirmada no llegó al servidor de prueba."
                        );
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(reader.read_until(b'\n', &mut request).unwrap() > 0);
            }
            assert!(request.starts_with(b"GET /test/health HTTP/"));
            socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 14\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"ready\":true}").unwrap();
            wait_for("HTTP 202");
            send(b"q");
        },
    );
}

#[test]
fn command_explorer_filters_edits_and_requires_confirmation() {
    let output = exercise_ui(&["commands"], |wait_for, send| {
        wait_for(" /  Comandos");
        send(b"/procesos cpu\r");
        wait_for("Filtro: procesos cpu");
        send(b"\r");
        wait_for("Lista los procesos con");
        send(b" --json\r");
        wait_for("Confirma el comando");
        // Another Enter stays in confirmation. Only the explicit action runs it.
        send(b"\r");
        std::thread::sleep(std::time::Duration::from_millis(350));
        send(b"s");
    });
    assert!(output.contains("\"processes\": ["), "{output}");
}

#[test]
fn resource_monitor_retains_samples_and_can_pause() {
    exercise_ui(
        &["monitor", "--interval-ms", "500", "--samples", "2"],
        |wait_for, send| {
            wait_for("2/2 muestras");
            send(b"p");
            wait_for("En pausa");
            send(b"m");
            wait_for("Ordenar por CPU");
            send(b"h");
            wait_for("Historial de recursos");
            send(b"q");
        },
    );
}

#[test]
fn conpty_shell_observes_resize_and_reads_input() {
    let (code, output) = drive_session(
        &mmaeterm_core::shell::Shell::PowerShell
            .executable()
            .unwrap(),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$value = [Console]::ReadLine(); Write-Output ('VALUE:' + $value); Write-Output ('SIZE:' + [Console]::WindowWidth + 'x' + [Console]::WindowHeight); exit 29",
        ],
        Some(mmaeterm_pty::Size {
            cols: 103,
            rows: 37,
        }),
        b"MMaeSession\r",
    );
    assert_eq!(code, 29, "{output:?}");
    assert!(output.contains("VALUE:MMaeSession"), "{output:?}");
    assert!(output.contains("SIZE:103x37"), "{output:?}");
}
