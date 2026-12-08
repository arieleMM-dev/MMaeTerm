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
