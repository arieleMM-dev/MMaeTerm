#![cfg(windows)]

use serde_json::{Value, json};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winapi::um::winbase::CREATE_NEW_PROCESS_GROUP;
use winapi::um::wincon::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent, GetConsoleProcessList};

const CLI: &str = env!("CARGO_BIN_EXE_mmaeterm");

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("mmaeterm-workflow-{}-{time}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(CLI)
            .args(args)
            .current_dir(&self.0)
            .env("LOCALAPPDATA", self.0.join("profile"))
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> Output {
        let result = self.cli(args);
        assert!(
            result.status.success(),
            "{args:?}: {}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        result
    }
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_slice(&self.ok(args).stdout).unwrap()
    }
    fn config(&self, tasks: Value) {
        fs::write(
            self.0.join("mmaeterm.tasks.json"),
            json!({"version": 1, "tasks": tasks}).to_string(),
        )
        .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn http_server(listener: std::net::TcpListener, response: Vec<u8>) -> thread::JoinHandle<Vec<u8>> {
    use std::io::{BufRead, BufReader, Read, Write};

    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "No llegó la petición de prueba.");
                    thread::sleep(Duration::from_millis(20));
                }
                Err(error) => panic!("{error}"),
            }
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            assert!(reader.read_until(b'\n', &mut headers).unwrap() > 0);
            assert!(headers.len() < 64 * 1024);
        }
        let length = String::from_utf8_lossy(&headers)
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        headers.extend(body);
        socket.write_all(&response).unwrap();
        headers
    })
}

#[test]
fn http_collection_previews_environment_and_sends_with_credentials_in_memory() {
    use std::net::TcpListener;

    let f = Fixture::new();
    let live = TcpListener::bind("127.0.0.1:0").unwrap();
    let idle = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", live.local_addr().unwrap());
    let other = format!("http://{}", idle.local_addr().unwrap());
    let token = "synthetic-bearer-not-for-output";
    let alternate = "synthetic-key-not-for-output";
    let message = "Hola \"Rust\"\nC:\\demo";
    let response =
        json!({"ok":true,"echo":token,"second":[alternate],"access_token":"returned-by-service"})
            .to_string();
    let raw = format!(
        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nSet-Cookie: session=private-a\r\nSet-Cookie: other=private-b\r\nX-Echo: {token}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    );
    fs::write(f.0.join("mmaeterm.http.json"), json!({
        "version": 1,
        "default_environment":"local",
        "environments":{
            "local":{"base":other,"message":"otra configuración","secret":{"env":"MMAETERM_TEST_HTTP_ALT"}},
            "test":{"base":server,"message":message,"secret":{"env":"MMAETERM_TEST_HTTP_ALT"}}
        },
        "requests":{"create":{
            "method":"POST","url":"{{base}}/items?private=hidden-query",
            "headers":{"X-Api-Key":"{{secret}}","X-Empty":""},
            "body":{"name":"{{message}}"},"bearer_env":"MMAETERM_TEST_HTTP_TOKEN"
        }}
    }).to_string()).unwrap();
    fs::create_dir(f.0.join("src")).unwrap();
    let inventory = f.json(&["http", "list", "--cwd", "src", "--json"]);
    assert_eq!(inventory["active_environment"], "local");
    assert_eq!(inventory["requests"][0]["name"], "create");
    let preview = f.json(&["http", "plan", "create", "--env", "test", "--json"]);
    assert_eq!(preview["origin"], server);
    assert_eq!(preview["route"], "/items");
    assert_eq!(preview["has_query"], true);
    assert_eq!(
        preview["credential_variables"][1],
        "MMAETERM_TEST_HTTP_TOKEN"
    );
    assert!(!preview.to_string().contains("hidden-query"));
    assert!(
        !f.cli(&["http", "run", "create", "--env", "test"])
            .status
            .success()
    );
    assert!(
        !f.cli(&["http", "run", "create", "--env", "missing", "--yes"])
            .status
            .success()
    );
    live.set_nonblocking(true).unwrap();
    assert_eq!(
        live.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let receiver = http_server(live, raw.into_bytes());
    let output = Command::new(CLI)
        .current_dir(&f.0)
        .env("MMAETERM_TEST_HTTP_TOKEN", token)
        .env("MMAETERM_TEST_HTTP_ALT", alternate)
        .args(["http", "run", "create", "--env", "test", "--yes", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let received = String::from_utf8(receiver.join().unwrap()).unwrap();
    let (headers, body) = received.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /items?private=hidden-query HTTP/"));
    assert!(headers.contains(&format!("Authorization: Bearer {token}")));
    assert!(headers.contains(&format!("X-Api-Key: {alternate}")));
    assert!(headers.contains("X-Empty:"));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({"name":message})
    );
    idle.set_nonblocking(true).unwrap();
    assert_eq!(
        idle.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["status"], 201);
    assert!(report["duration_ms"].is_u64());
    assert_eq!(
        report["headers"]["set-cookie"],
        json!(["[oculto]", "[oculto]"])
    );
    assert_eq!(report["body"]["echo"], "[oculto]");
    assert_eq!(report["body"]["second"][0], "[oculto]");
    for hidden in [
        token,
        alternate,
        "returned-by-service",
        "hidden-query",
        "private-a",
        "private-b",
    ] {
        assert!(!text.contains(hidden), "{hidden}");
    }
}

#[test]
fn http_direct_reports_errors_head_and_redirect_without_following_it() {
    use std::net::TcpListener;

    let f = Fixture::new();
    f.ok(&["http", "init"]);
    assert!(!f.cli(&["http", "init"]).status.success());
    assert_eq!(
        f.json(&["http", "list", "--json"])["requests"][0]["name"],
        "salud"
    );
    for args in [
        vec!["http", "GET", "file:///C:/test.txt", "--yes"],
        vec!["http", "GET", "http://user:pass@127.0.0.1/", "--yes"],
        vec![
            "http",
            "GET",
            "http://example.invalid/",
            "--bearer-env",
            "TEST",
            "--yes",
        ],
        vec![
            "http",
            "GET",
            "http://127.0.0.1:1/",
            "--header",
            "Host: otro",
            "--yes",
        ],
    ] {
        assert!(!f.cli(&args).status.success());
    }
    let listen = || TcpListener::bind("127.0.0.1:0").unwrap();
    let server = listen();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let receiver = http_server(
        server,
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nno existe"
            .to_vec(),
    );
    // The complete response is still a usable HTTP result.
    let report = f.json(&["http", "GET", &origin, "--yes", "--json"]);
    assert_eq!(report["status"], 404);
    assert_eq!(report["category"], "client_error");
    assert_eq!(report["body"], "no existe");
    receiver.join().unwrap();

    let server = listen();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let receiver = http_server(
        server,
        b"HTTP/1.1 200 OK\r\nContent-Length: 54\r\nConnection: close\r\n\r\n".to_vec(),
    );
    let head = f.json(&["http", "HEAD", &origin, "--yes", "--json"]);
    assert_eq!(head["headers"]["content-length"][0], "54");
    assert_eq!(head["body_type"], "empty");
    assert!(receiver.join().unwrap().starts_with(b"HEAD / HTTP/"));

    let unused = listen();
    let server = listen();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let raw = format!(
        "HTTP/1.1 302 Found\r\nLocation: http://{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        unused.local_addr().unwrap()
    );
    let receiver = http_server(server, raw.into_bytes());
    let redirect = f.json(&["http", "GET", &origin, "--yes", "--json"]);
    assert_eq!(redirect["category"], "redirect");
    receiver.join().unwrap();
    unused.set_nonblocking(true).unwrap();
    assert_eq!(
        unused.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let server = listen();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let receiver = http_server(
        server,
        b"HTTP/1.1 200 OK\r\nContent-Length: 1048577\r\nConnection: close\r\n\r\n".to_vec(),
    );
    let limited = f.cli(&["http", "GET", &origin, "--yes", "--json"]);
    assert!(!limited.status.success());
    assert!(String::from_utf8_lossy(&limited.stderr).contains("supera 1 MiB"));
    receiver.join().unwrap();
}

fn write_rollout(path: &std::path::Path, records: &[Value]) {
    let mut lines = records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    lines.push('\n');
    fs::write(path, lines).unwrap();
}

fn record(at: &str, kind: &str, payload: Value) -> Value {
    json!({"timestamp": at, "type": kind, "payload": payload})
}

#[test]
fn usage_import_is_explicit_and_exports_only_derived_counters() {
    let f = Fixture::new();
    assert_eq!(f.json(&["usage", "--json"])["status"], "unconfigured");
    let remote = f.cli(&["usage", "--source", r"\\example.invalid\sessions"]);
    assert!(!remote.status.success());
    assert!(String::from_utf8_lossy(&remote.stderr).contains("unidad local de Windows"));
    let first_day = "2026-12-01T22:10:11.501Z";
    let next_day = "2026-12-02T00:01:00+00:00";
    let records = [
        record(
            first_day,
            "session_meta",
            json!({
                "id": "private-thread-id", "model_provider": "openai",
                "cwd": "C:\\PRIVATE_PROJECT", "base_instructions": "PRIVATE_PROMPT"
            }),
        ),
        record(
            first_day,
            "turn_context",
            json!({"turn_id":"turn-a", "model":"model-a", "effort":"high"}),
        ),
        record(
            first_day,
            "response_item",
            json!({"content":"SECRET_RESPONSE_TEXT"}),
        ),
        record(
            first_day,
            "token_usage_record",
            json!({
                "thread_id":"private-thread-id", "turn_id":"turn-a", "response_id":"response-a",
                "usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":25,"reasoning_output_tokens":10,"total_tokens":125},
                "thread_token_usage":{"total_tokens":10000}
            }),
        ),
        record(
            first_day,
            "event_msg",
            json!({
                "type":"token_count", "info":{
                    "total_token_usage":{"input_tokens":100,"output_tokens":25,"total_tokens":125},
                    "last_token_usage":{"input_tokens":100,"output_tokens":25,"total_tokens":125}
                }
            }),
        ),
        record(
            next_day,
            "turn_context",
            json!({"turn_id":"turn-b", "model":"model-b", "effort":"low"}),
        ),
        record(
            next_day,
            "token_usage_record",
            json!({
                "thread_id":"private-thread-id", "turn_id":"turn-a", "response_id":"late-response-a",
                "usage":{"input_tokens":7,"cached_input_tokens":0,"output_tokens":3,"reasoning_output_tokens":1}
            }),
        ),
        record(
            next_day,
            "token_usage_record",
            json!({
                "thread_id":"private-thread-id", "turn_id":"turn-b", "response_id":"response-b",
                "usage":{"input_tokens":20,"output_tokens":5}
            }),
        ),
    ];
    let one = f.0.join("rollout-2026-12-01-primary.jsonl");
    write_rollout(&one, &records);
    write_rollout(&f.0.join("rollout-2026-12-01-copy.jsonl"), &records);
    fs::write(
        f.0.join("auth.json"),
        r#"{"secret":"SHOULD_NEVER_BE_OPENED"}"#,
    )
    .unwrap();
    let scan = f.json(&["usage", "--source", ".", "--days", "all", "--json"]);
    assert_eq!(scan["coverage"]["events"], 3);
    assert_eq!(scan["coverage"]["duplicates"], 4);
    assert_eq!(scan["coverage"]["mixed_threads"], 1);
    assert_eq!(scan["coverage"]["files"], 2);
    assert_eq!(scan["totals"]["total_tokens"], 160);
    assert_eq!(scan["totals"]["input_tokens"], 127);
    assert!(scan["totals"]["cached_input_tokens"].is_null());
    assert!(scan["totals"]["reasoning_output_tokens"].is_null());
    assert!(scan["billing"].is_null() && scan["billed_cost"].is_null());
    assert_eq!(scan["groups"][0]["model"], "model-a");
    assert_eq!(scan["groups"][0]["effort"], "high");
    assert_eq!(scan["groups"][0]["tokens"]["total_tokens"], 135);
    assert_eq!(scan["groups"][1]["effort"], "low");
    assert_eq!(scan["days"].as_array().unwrap().len(), 2);
    assert_eq!(f.json(&["usage", "--json"])["status"], "unconfigured");
    assert!(
        !f.cli(&["usage", "source", "set", "auth.json"])
            .status
            .success()
    );
    f.ok(&["usage", "source", "set", "."]);
    let found = f.json(&[
        "usage",
        "--from",
        "2026-12-02",
        "--until",
        "2026-12-02",
        "--json",
    ]);
    assert_eq!(found["totals"]["total_tokens"], 35);
    assert_eq!(found["timezone"], "UTC");
    assert!(f.json(&["usage", "--until", "2026-12-01", "--json"])["totals"]["total_tokens"] == 125);
    assert!(!f.cli(&["usage", "--from", "2026-02-30"]).status.success());
    let csv = String::from_utf8(f.ok(&["usage", "--days", "all", "--csv"]).stdout).unwrap();
    let json = scan.to_string();
    for hidden in [
        "PRIVATE_PROJECT",
        "PRIVATE_PROMPT",
        "SECRET_RESPONSE_TEXT",
        "private-thread-id",
        "response-a",
        "SHOULD_NEVER_BE_OPENED",
        "rollout-2026",
    ] {
        assert!(!json.contains(hidden) && !csv.contains(hidden), "{hidden}");
    }
    assert!(csv.contains("model-b") && csv.contains("N/D"));
    assert!(csv.lines().all(|line| line.split(',').count() == 15));
    f.ok(&["usage", "source", "set", one.to_str().unwrap()]);
    assert_eq!(
        f.json(&["usage", "--days", "all", "--json"])["coverage"]["files"],
        1
    );
    f.ok(&["usage", "source", "clear"]);
    assert_eq!(f.json(&["usage", "--json"])["status"], "unconfigured");
}

#[test]
fn usage_legacy_counts_only_cumulative_deltas_and_ignores_fork_replays() {
    let f = Fixture::new();
    let day = "2026-11-30T00:00:00Z";
    let usage = |input, cached, output, reasoning| {
        json!({
            "input_tokens": input, "cached_input_tokens": cached, "output_tokens": output,
            "reasoning_output_tokens": reasoning, "total_tokens": input + output
        })
    };
    let token = |at: &str, total: Value, last: Value| {
        record(
            at,
            "event_msg",
            json!({"type":"token_count","info":{"total_token_usage":total,"last_token_usage":last}}),
        )
    };
    let first = usage(100, 30, 20, 5);
    let second = usage(150, 50, 30, 9);
    let delta = usage(50, 20, 10, 4);
    let reset = usage(30, 0, 6, 1);
    let mut records = vec![
        record(day, "session_meta", json!({"id":"original"})),
        record(
            day,
            "turn_context",
            json!({"turn_id":"turn-1","model":"legacy-model","effort":"medium"}),
        ),
        token(day, first.clone(), first.clone()),
        token("2026-12-01T00:01:00Z", second.clone(), delta.clone()),
        token("2026-12-01T00:02:00Z", second, delta),
        token("2026-12-01T00:03:00Z", reset.clone(), reset.clone()),
        token(
            "2026-12-01T00:04:00Z",
            usage(40, 0, 10, 2),
            usage(10, 0, 4, 1),
        ),
    ];
    write_rollout(&f.0.join("rollout-original.jsonl"), &records);
    records.insert(
        0,
        record(
            day,
            "session_meta",
            json!({"id":"fork","forked_from_id":"original"}),
        ),
    );
    write_rollout(&f.0.join("rollout-fork.jsonl"), &records);
    write_rollout(
        &f.0.join("rollout-partial.jsonl"),
        &[
            record(day, "session_meta", json!({"id":"partial"})),
            token(day, usage(700, 0, 200, 2), reset),
        ],
    );
    fs::write(f.0.join("rollout-incomplete.jsonl"), b"{\"type\":").unwrap();
    let observed = f.json(&["usage", "--source", ".", "--days", "all", "--json"]);
    assert_eq!(observed["coverage"]["threads"], 1);
    assert_eq!(observed["coverage"]["events"], 3);
    assert_eq!(observed["coverage"]["duplicates"], 1);
    assert_eq!(observed["coverage"]["skipped_usage"], 7);
    assert_eq!(observed["coverage"]["dropped_lines"], 1);
    assert_eq!(observed["totals"]["total_tokens"], 194);
    assert_eq!(observed["totals"]["cached_input_tokens"], 50);
    assert_eq!(observed["totals"]["reasoning_output_tokens"], 10);
}

#[test]
fn workspace_profiles_are_persistent_and_import_is_data_only() {
    let f = Fixture::new();
    let root = f.0.to_str().unwrap();
    let created = f.json(&[
        "workspace",
        "add",
        "demo",
        "--cwd",
        root,
        "--shell",
        "cmd",
        "--json",
    ]);
    assert_eq!(created["name"], "demo");
    assert_eq!(created["tabs"][0]["shell"], "cmd");
    f.ok(&[
        "workspace",
        "tab-add",
        "demo",
        "--cwd",
        root,
        "--shell",
        "powershell",
        "--title",
        "Backend",
    ]);
    f.ok(&["workspace", "default", "demo", "--shell", "cmd"]);
    f.ok(&["workspace", "active", "demo", "2"]);
    let profile = f.json(&["workspace", "show", "demo", "--json"]);
    assert_eq!(profile["active_tab"], 1);
    assert_eq!(profile["tabs"][1]["title"], "Backend");
    f.ok(&["workspace", "export", "demo", "export.json"]);
    assert!(
        !f.cli(&["workspace", "export", "demo", "export.json"])
            .status
            .success()
    );
    f.ok(&["workspace", "import", "export.json", "--name", "copy"]);
    assert_eq!(
        f.json(&["workspace", "list", "--json"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(!f.cli(&["workspace", "add", ".."]).status.success());
    let mut unsafe_profile = profile;
    unsafe_profile["scripts"] = json!(["arbitrary"]);
    fs::write(f.0.join("invalid.json"), unsafe_profile.to_string()).unwrap();
    assert!(
        !f.cli(&["workspace", "import", "invalid.json", "--name", "invalid"])
            .status
            .success()
    );
    f.ok(&["workspace", "tab-remove", "demo", "1"]);
    assert_eq!(
        f.json(&["workspace", "show", "demo", "--json"])["active_tab"],
        0
    );
    f.ok(&["workspace", "remove", "copy"]);
    assert_eq!(
        f.json(&["workspace", "list", "--json"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn runner_rejects_cycles_and_invalid_dependencies_and_only_previews() {
    let f = Fixture::new();
    f.config(json!({"first":{"program":"cmd","depends_on":["second"]},"second":{"program":"cmd","depends_on":["first"]}}));
    assert!(!f.cli(&["tasks", "list"]).status.success());
    f.config(json!({"first":{"program":"cmd","depends_on":["missing"]}}));
    assert!(!f.cli(&["tasks", "list"]).status.success());
    f.config(json!({"escape":{"program":"cmd","cwd":".."}}));
    assert!(!f.cli(&["tasks", "list"]).status.success());
    f.config(json!({"first":{"program":"cmd","args":["/d","/c","echo","hello"],"env":{"CUSTOM":"private-test-value"}}}));
    let plan = f.json(&["tasks", "plan", "first", "--json"]);
    assert_eq!(plan["layers"], json!([["first"]]));
    assert_eq!(plan["steps"]["first"]["env_names"], json!(["CUSTOM"]));
    assert!(!plan.to_string().contains("private-test-value"));
    assert!(!f.cli(&["tasks", "run", "first"]).status.success());
    assert_eq!(
        f.json(&["tasks", "history", "--all", "--json"])["runs"],
        json!([])
    );
}

#[test]
fn project_health_checks_http_and_tcp_and_requires_no_network_for_plan() {
    use std::net::TcpListener;

    let f = Fixture::new();
    f.ok(&["health", "init"]);
    assert!(!f.cli(&["health", "init"]).status.success());
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_address = api.local_addr().unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    tcp.set_nonblocking(true).unwrap();
    let tcp_address = tcp.local_addr().unwrap();
    let config = |url: &str| {
        json!({
            "version":1, "checks":{
                "api":{"type":"http","url":url,"status":204,"timeout_ms":1000},
                "tcp":{"type":"tcp","address":tcp_address.to_string()}
            }
        })
    };
    let file = f.0.join("mmaeterm.health.json");
    fs::create_dir(f.0.join("src")).unwrap();
    fs::write(
        &file,
        config(&format!("http://{api_address}/health")).to_string(),
    )
    .unwrap();
    let plan = f.json(&["health", "plan", "--cwd", "src", "--json"]);
    assert_eq!(plan["checks"].as_array().unwrap().len(), 2);
    api.set_nonblocking(true).unwrap();
    assert_eq!(
        api.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(
        tcp.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let server = http_server(
        api,
        b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_vec(),
    );
    let report = f.json(&["health", "wait", "--timeout", "2", "--json"]);
    assert_eq!(report["ready"], true);
    assert_eq!(report["checks"][0]["detail"], "HTTP 204");
    assert_eq!(report["checks"][1]["state"], "ready");
    assert!(server.join().unwrap().starts_with(b"GET /health HTTP/"));
    fs::write(&file, config("https://example.invalid/health").to_string()).unwrap();
    let invalid = f.cli(&["health", "check"]);
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("loopback"));
}

#[test]
fn health_watch_debounces_conflicts_and_supports_silent_checks() {
    let f = Fixture::new();
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let file = f.0.join("mmaeterm.health.json");
    let mut config = json!({
        "version":1, "interval_ms":1000, "failure_threshold":2, "alerts":true,
        "checks":{"api":{"type":"task_port","task":"dev","address":occupied.local_addr().unwrap().to_string()}}
    });
    fs::write(&file, config.to_string()).unwrap();
    let output = f
        .ok(&["health", "watch", "--samples", "3", "--json"])
        .stdout;
    let reports: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(reports.len(), 3);
    for report in &reports {
        assert_eq!(report["checks"][0]["state"], "conflict");
        assert_eq!(report["ready"], false);
    }
    assert!(reports[0]["alerts"].as_array().unwrap().is_empty());
    assert_eq!(reports[1]["alerts"][0]["state"], "conflict");
    assert!(reports[2]["alerts"].as_array().unwrap().is_empty());
    config["alerts"] = json!(false);
    config["failure_threshold"] = json!(1);
    fs::write(file, config.to_string()).unwrap();
    let silent = f.json(&["health", "watch", "--samples", "1", "--json"]);
    assert_eq!(silent["checks"][0]["state"], "conflict");
    assert!(silent["alerts"].as_array().unwrap().is_empty());
}

#[test]
fn tasks_plan_detects_expected_port_conflicts_before_starting() {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let f = Fixture::new();
    f.config(json!({
        "api": {
            "program": "cmd",
            "args": ["/d", "/c", "echo", "api"],
            "ports": [port]
        }
    }));
    let plan = f.json(&["tasks", "plan", "api", "--json"]);
    assert_eq!(plan["steps"]["api"]["ports"], json!([port]));
    let conflicts = plan["port_conflicts"].as_array().unwrap();
    assert!(
        conflicts.iter().any(|row| row["task"] == "api"
            && row["port"] == port
            && row["pid"] == std::process::id()),
        "{plan}"
    );
    let text = String::from_utf8_lossy(&f.ok(&["tasks", "plan", "api"]).stdout).into_owned();
    assert!(
        text.contains(&format!("Puertos esperados: {port}")),
        "{text}"
    );
    assert!(text.contains("Conflictos de puertos detectados"), "{text}");
}

#[test]
fn logs_capture_by_request_filter_and_export_only_safe_diagnostics() {
    let f = Fixture::new();
    f.config(json!({
        "start": {"program":"cmd", "args":["/d","/c","echo","INFO private-synthetic-entry"]},
        "warn": {"program":"cmd", "args":["/d","/c","echo","WARN synthetic-warning"]},
    }));
    f.ok(&["tasks", "run", "start", "--yes"]);
    assert_eq!(f.json(&["logs", "--json"])["entries"], json!([]));
    f.ok(&["tasks", "run", "start", "--record-logs", "--yes"]);
    f.ok(&["tasks", "run", "warn", "--record-logs", "--yes"]);
    let report = f.json(&[
        "logs",
        "--source",
        "task",
        "--level",
        "warn",
        "--since",
        "15",
        "--contains",
        "SYNTHETIC-WARNING",
        "--json",
    ]);
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"], "warn");
    assert_eq!(entries[0]["level"], "warn");
    assert_eq!(entries[0]["channel"], "stdout");
    let id = entries[0]["session"].as_str().unwrap();
    assert_eq!(
        f.json(&["logs", "--session", id, "--json"])["entries"],
        report["entries"]
    );
    let unrelated = f.0.join("different-project");
    fs::create_dir(&unrelated).unwrap();
    fs::write(
        unrelated.join("package.json"),
        r#"{"name":"different-project"}"#,
    )
    .unwrap();
    assert!(
        !f.cli(&[
            "logs",
            "--cwd",
            "different-project",
            "--session",
            id,
            "--json"
        ])
        .status
        .success()
    );
    f.ok(&["logs", "report", "--output", "report.json"]);
    let saved = fs::read_to_string(f.0.join("report.json")).unwrap();
    let summary: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(summary["recent_runs_by_status"]["ok"], 3);
    assert!(!saved.contains("private-synthetic-entry"));
    assert!(!saved.contains("synthetic-warning"));
    assert!(!saved.contains(id));
    assert!(!saved.contains("mmaeterm-workflow-"));
    assert!(
        !f.cli(&["logs", "report", "--output", "report.json"])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(f.0.join("report.json")).unwrap(), saved);
}

#[test]
fn npm_logs_retain_channel_and_bound_large_output() {
    if !node_available()
        || !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .any(|p| p.is_absolute() && p.join("npm.cmd").is_file())
    {
        return;
    }
    let f = Fixture::new();
    fs::write(
        f.0.join("package.json"),
        r#"{"name":"log-fixture","scripts":{"demo":"node output.js"}}"#,
    )
    .unwrap();
    fs::write(f.0.join("output.js"), "console.error('ERROR npm fixture'); setTimeout(() => { for (let i = 0; i < 300; i++) console.log('x'.repeat(2200)); }, 50);").unwrap();
    f.ok(&["project", "run", "demo", "--record-logs", "--yes"]);
    let report = f.json(&["logs", "--source", "npm", "--level", "error", "--json"]);
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["message"], "ERROR npm fixture");
    assert_eq!(entries[0]["channel"], "stderr");
    assert!(report["warnings"].to_string().contains("512 KiB"));
    let id = entries[0]["session"].as_str().unwrap();
    let path =
        f.0.join("profile")
            .join("MMaeTerm")
            .join("runs")
            .join(format!("{id}.jsonl"));
    assert!(fs::metadata(path).unwrap().len() <= 512 * 1024);
}

fn node_available() -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|p| p.is_absolute() && p.join("node.exe").is_file())
}

#[test]
fn runner_executes_dependencies_in_parallel_and_stops_after_failure() {
    if !node_available() {
        return;
    }
    let f = Fixture::new();
    fs::write(f.0.join("two.js"), "const fs=require('fs'); const name=process.argv[2], other=process.argv[3]; fs.writeFileSync(name, 'ready'); const end=Date.now()+4000; const timer=setInterval(()=>{if(fs.existsSync(other)){clearInterval(timer);console.log(name+' ready');}else if(Date.now()>end){process.exit(4);}},25);").unwrap();
    fs::write(f.0.join("check.js"), "const fs=require('fs'); if(!fs.existsSync('a')||!fs.existsSync('b'))process.exit(7); console.log('dependency marker');").unwrap();
    f.config(json!({
        "a":{"program":"node","args":["two.js","a","b"],"timeout_seconds":10},
        "b":{"program":"node","args":["two.js","b","a"],"timeout_seconds":10},
        "check":{"program":"node","args":["check.js"],"depends_on":["a","b"]},
        "fail":{"program":"node","args":["-e","process.exit(9)"]},
        "skip":{"program":"node","args":["-e","require('fs').writeFileSync('should-not-run','bad')"],"depends_on":["fail"]}
    }));
    assert_eq!(
        f.json(&["tasks", "plan", "check", "--json"])["layers"],
        json!([["a", "b"], ["check"]])
    );
    let output = f.ok(&["tasks", "run", "check", "--yes"]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("dependency marker"));
    let output = f.cli(&["tasks", "run", "skip", "--yes"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("skip | skipped"));
    assert!(!f.0.join("should-not-run").exists());
    let report = f.json(&["tasks", "history", "--all", "--json"]);
    let runs = report["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    let complete = runs.iter().find(|run| run["target"] == "check").unwrap();
    assert_eq!(complete["status"], "ok");
    assert_eq!(complete["layers"], json!([["a", "b"], ["check"]]));
    assert!(
        complete["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| step["status"] == "ok" && step["stdout_lines"].as_u64().unwrap() > 0)
    );
    let failed = runs.iter().find(|run| run["target"] == "skip").unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["steps"][1]["status"], "skipped");
    assert!(!report.to_string().contains("dependency marker"));
}

#[test]
fn runner_timeout_terminates_descendants() {
    if !node_available() {
        return;
    }
    let f = Fixture::new();
    fs::write(
        f.0.join("descendant.js"),
        "setTimeout(()=>require('fs').writeFileSync('late','bad'),2500)",
    )
    .unwrap();
    fs::write(f.0.join("parent.js"), "require('child_process').spawn(process.execPath,['descendant.js'],{stdio:'ignore'}); console.log('child launched'); setInterval(()=>{},100);").unwrap();
    f.config(json!({"timer":{"program":"node","args":["parent.js"],"timeout_seconds":1}}));
    let output = f.cli(&["tasks", "run", "timer", "--yes"]);
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success());
    assert!(report.contains("child launched"), "{report}");
    assert!(report.contains("timer | timeout"), "{report}");
    thread::sleep(Duration::from_secs(3));
    assert!(!f.0.join("late").exists());
    let report = f.json(&["tasks", "history", "--status", "timeout", "--json"]);
    assert_eq!(report["runs"][0]["status"], "timeout");
}

#[test]
fn npm_runs_known_script_with_explicit_environment() {
    if !node_available()
        || !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .any(|p| p.is_absolute() && p.join("npm.cmd").is_file())
    {
        return;
    }
    let f = Fixture::new();
    fs::write(
        f.0.join("package.json"),
        json!({"name":"mmaeterm-local-test","scripts":{"build":"node build.js"}}).to_string(),
    )
    .unwrap();
    fs::write(
        f.0.join("build.js"),
        "if(process.env.MMAETERM_TEST!=='test-value')process.exit(2);console.log('npm marker');",
    )
    .unwrap();
    let output = f.ok(&[
        "project",
        "run",
        "build",
        "--env",
        "MMAETERM_TEST=test-value",
        "--timeout",
        "20",
        "--yes",
    ]);
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("npm marker"), "{report}");
    assert!(!report.contains("test-value"), "{report}");
    let history = f.json(&["tasks", "history", "--all", "--json"]);
    assert_eq!(history["runs"][0]["kind"], "npm");
    assert!(!history.to_string().contains("test-value"));
    assert!(!history.to_string().contains("npm marker"));
    assert!(
        !f.cli(&["project", "run", "unknown", "--yes"])
            .status
            .success()
    );
}

#[test]
#[allow(unsafe_code)]
fn runner_control_break_cancels_its_process_group() {
    let mut processes = [0u32; 1];
    if !node_available() || unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 1) } == 0 {
        return;
    }
    let f = Fixture::new();
    fs::write(
        f.0.join("wait.js"),
        "require('fs').writeFileSync('ready','yes');setInterval(()=>{},100)",
    )
    .unwrap();
    f.config(json!({"wait":{"program":"node","args":["wait.js"],"timeout_seconds":15}}));
    let mut runner = Command::new(CLI)
        .args(["tasks", "run", "wait", "--yes"])
        .current_dir(&f.0)
        .env("LOCALAPPDATA", f.0.join("profile"))
        .creation_flags(CREATE_NEW_PROCESS_GROUP)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !f.0.join("ready").exists() && Instant::now() < end {
        thread::sleep(Duration::from_millis(25));
    }
    if !f.0.join("ready").exists() {
        let _ = runner.kill();
        let _ = runner.wait();
        panic!("No se inició la tarea de cancelación.");
    }
    let signalled = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, runner.id()) };
    if signalled == 0 {
        let _ = runner.kill();
        let _ = runner.wait();
        panic!("No se pudo enviar CTRL_BREAK al grupo de prueba.");
    }
    let output = runner.wait_with_output().unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(!output.status.success());
    assert!(report.contains("wait | cancelled"), "{report}");
}

#[test]
fn history_requests_cancellation_only_for_its_own_active_run() {
    if !node_available() {
        return;
    }
    let f = Fixture::new();
    fs::write(
        f.0.join("child.js"),
        "setTimeout(()=>require('fs').writeFileSync('late','bad'),3500)",
    )
    .unwrap();
    fs::write(f.0.join("parent.js"), "require('child_process').spawn(process.execPath,['child.js'],{stdio:'ignore'}); require('fs').writeFileSync('ready','yes'); setInterval(()=>{},100);").unwrap();
    f.config(json!({"service":{"program":"node","args":["parent.js"],"timeout_seconds":15}}));
    let mut runner = Command::new(CLI)
        .args(["tasks", "run", "service", "--yes"])
        .current_dir(&f.0)
        .env("LOCALAPPDATA", f.0.join("profile"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f.0.join("ready").exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(25));
    }
    if !f.0.join("ready").exists() {
        let _ = runner.kill();
        let _ = runner.wait();
        panic!("No arrancó la tarea.");
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    let active = loop {
        let report = f.json(&["tasks", "history", "--status", "running", "--json"]);
        if let Some(run) = report["runs"].as_array().unwrap().first()
            && run["steps"][0]["pid"].is_number()
        {
            break run.clone();
        }
        if Instant::now() >= deadline {
            let _ = runner.kill();
            let _ = runner.wait();
            panic!("No apareció el registro activo.");
        }
        thread::sleep(Duration::from_millis(25));
    };
    let id = active["id"].as_str().unwrap();
    assert_eq!(active["runner_pid"], runner.id());
    assert!(active["steps"][0]["creation_id"].is_string());
    assert!(!f.cli(&["tasks", "cancel", "../outside"]).status.success());
    f.ok(&["tasks", "cancel", id, "--json"]);
    let output = runner.wait_with_output().unwrap();
    assert!(!output.status.success());
    let record = f.json(&["tasks", "run-info", id, "--json"]);
    assert_eq!(record["status"], "cancelled");
    assert_eq!(record["steps"][0]["status"], "cancelled");
    assert!(record["finished_unix_ms"].is_number());
    assert!(!f.cli(&["tasks", "cancel", id]).status.success());
    thread::sleep(Duration::from_secs(4));
    assert!(!f.0.join("late").exists());
}

#[test]
fn project_ports_include_task_descendants_and_exclude_unrelated_listeners() {
    if !node_available() {
        return;
    }
    let f = Fixture::new();
    let unrelated = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let unrelated_port = unrelated.local_addr().unwrap().port();
    fs::write(f.0.join("child.js"), "const server=require('net').createServer(); server.listen(0,'127.0.0.1',()=>require('fs').writeFileSync('port',String(server.address().port)));").unwrap();
    fs::write(f.0.join("parent.js"), "require('child_process').spawn(process.execPath,['child.js'],{stdio:'ignore'}); setInterval(()=>{},100);").unwrap();
    f.config(json!({"service":{"program":"node","args":["parent.js"],"timeout_seconds":15}}));
    let runner = Command::new(CLI)
        .args(["tasks", "run", "service", "--yes"])
        .current_dir(&f.0)
        .env("LOCALAPPDATA", f.0.join("profile"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let port = loop {
        if let Ok(value) = fs::read_to_string(f.0.join("port"))
            && let Ok(port) = value.parse::<u16>()
        {
            break port;
        }
        assert!(Instant::now() < deadline, "La tarea no publicó su puerto.");
        thread::sleep(Duration::from_millis(25));
    };
    let scoped = f.json(&["ports", "--cwd", f.0.to_str().unwrap(), "--json"]);
    let endpoints = scoped["endpoints"].as_array().unwrap();
    assert_eq!(endpoints.len(), 1, "{scoped}");
    assert_eq!(endpoints[0]["local"], format!("127.0.0.1:{port}"));
    assert_eq!(endpoints[0]["project"]["source"], "mmaeterm_task");
    fs::write(f.0.join("mmaeterm.health.json"), json!({
        "version":1,
        "checks":{
            "process":{"type":"task","task":"service"},
            "service_port":{"type":"task_port","task":"service","address":format!("127.0.0.1:{port}")}
        }
    }).to_string()).unwrap();
    let health = f.json(&["health", "check", "--json"]);
    assert_eq!(health["ready"], true, "{health}");
    assert_eq!(health["checks"][0]["state"], "ready");
    assert_eq!(health["checks"][1]["state"], "ready");
    let system = f.json(&[
        "ports",
        "--system",
        "--port",
        &unrelated_port.to_string(),
        "--json",
    ]);
    assert!(!system["endpoints"].as_array().unwrap().is_empty());
    let history = f.json(&["tasks", "history", "--status", "running", "--json"]);
    let id = history["runs"][0]["id"].as_str().unwrap();
    f.ok(&["tasks", "cancel", id, "--json"]);
    assert!(!runner.wait_with_output().unwrap().status.success());
    let stopped = f.cli(&["health", "check", "--json"]);
    assert_eq!(stopped.status.code(), Some(2));
    let result: Value = serde_json::from_slice(&stopped.stdout).unwrap();
    assert_eq!(result["checks"][0]["state"], "down");
}

#[test]
fn command_history_supports_opt_out_secret_filtering_fuzzy_search_and_shortcut_config() {
    let f = Fixture::new();

    // Record normal commands and verify frequency deduplication.
    let first = f.json(&[
        "history",
        "add",
        "docker compose up -d",
        "--shell",
        "powershell",
        "--json",
    ]);
    assert_eq!(first["recorded"], true);
    let second = f.json(&[
        "history",
        "add",
        "docker compose up -d",
        "--shell",
        "powershell",
        "--json",
    ]);
    assert_eq!(second["entry"]["count"], 2);
    f.ok(&["history", "add", "git status --short", "--shell", "cmd"]);

    // Leading-space exclusion and secret guard must skip recording.
    let spaced = f.json(&["history", "add", " echo private-leading-space", "--json"]);
    assert_eq!(spaced["recorded"], false);
    assert_eq!(spaced["skipped_reason"], "leading_space");

    let secret = f.json(&[
        "history",
        "add",
        "curl --api-key=sk-1234567890abcdef https://api.local",
        "--json",
    ]);
    assert_eq!(secret["recorded"], false);
    assert_eq!(secret["skipped_reason"], "contains_secret");

    // Custom exclusion pattern & disable/enable opt-out.
    f.ok(&["history", "config", "--exclude-add", "secret-tool"]);
    let excluded = f.json(&["history", "add", "secret-tool login", "--json"]);
    assert_eq!(excluded["recorded"], false);
    assert_eq!(excluded["skipped_reason"], "excluded_pattern");

    f.ok(&["history", "config", "--disable"]);
    let paused = f.json(&["history", "add", "cargo check", "--json"]);
    assert_eq!(paused["recorded"], false);
    assert_eq!(paused["skipped_reason"], "disabled");
    f.ok(&["history", "config", "--enable"]);

    // Fuzzy search + shell filter + frequent ordering.
    let fuzzy = f.json(&["history", "dkr cmp", "--json"]);
    let items = fuzzy.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["entry"]["command"], "docker compose up -d");

    let cmd_only = f.json(&["history", "--shell", "cmd", "--json"]);
    assert_eq!(cmd_only.as_array().unwrap().len(), 1);
    assert_eq!(cmd_only[0]["entry"]["command"], "git status --short");

    // Configurable palette shortcut + conflict rejection.
    let cfg = f.json(&["history", "config", "--palette", "Ctrl+Shift+P", "--json"]);
    assert_eq!(cfg["palette_shortcut"], "Ctrl+Shift+P");
    let conflict = f.cli(&["history", "config", "--palette", "Ctrl+Shift+T"]);
    assert_eq!(conflict.status.code(), Some(2));

    // Clear requires --yes in non-interactive mode.
    assert_eq!(f.cli(&["history", "clear"]).status.code(), Some(2));
    f.ok(&["history", "clear", "--yes"]);
    assert_eq!(f.json(&["history", "--json"]).as_array().unwrap().len(), 0);
}

#[test]
fn snippets_library_and_contextual_completion_work_end_to_end() {
    let f = Fixture::new();
    fs::create_dir_all(f.0.join("src docs")).unwrap();
    fs::write(
        f.0.join("package.json"),
        json!({"name":"demo-app","scripts":{"dev:server":"node server.js","lint":"eslint ."}})
            .to_string(),
    )
    .unwrap();
    f.config(json!({
        "build-api": {"program": "cmd", "args": ["/d", "/c", "echo", "ok"]}
    }));

    // Save favorite, snippet, and alias.
    f.ok(&[
        "snippets",
        "add",
        "gst",
        "git status --short",
        "--kind",
        "alias",
        "--desc",
        "Estado rápido",
        "--tag",
        "git",
    ]);
    f.ok(&[
        "snippets",
        "add",
        "ports-check",
        "mmaeterm ports --system --recent",
        "--kind",
        "favorite",
    ]);
    f.ok(&[
        "snippets",
        "add",
        "docker-logs",
        "mmaeterm docker logs api --tail 100",
        "--kind",
        "snippet",
    ]);

    let listed = f.json(&["snippets", "list", "gst", "--kind", "alias", "--json"]);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["command"], "git status --short");

    let shown = f.json(&["snippets", "show", "ports-check", "--json"]);
    assert_eq!(shown["kind"], "favorite");

    let frequent = f.json(&["snippets", "frequent", "--json"]);
    assert!(
        frequent
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["title"] == "ports-check")
    );

    // Contextual autocompletion: aliases, npm scripts, tasks, and paths with spaces.
    let alias_comp = f.json(&["complete", "gs", "--json"]);
    assert!(
        alias_comp["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "alias" && s["value"] == "gst")
    );

    let npm_comp = f.json(&["complete", "npm run dev", "--json"]);
    assert!(
        npm_comp["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "script" && s["value"] == "dev:server")
    );

    let task_comp = f.json(&["complete", "mmaeterm tasks run bui", "--json"]);
    assert!(
        task_comp["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "task" && s["value"] == "build-api")
    );

    let path_comp = f.json(&["complete", "cd src", "--json"]);
    assert!(
        path_comp["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["kind"] == "path" && s["insert_text"] == r#"cd "src docs\""#)
    );

    f.ok(&["snippets", "remove", "docker-logs"]);
    assert_eq!(
        f.cli(&["snippets", "show", "docker-logs"]).status.code(),
        Some(1)
    );
}
