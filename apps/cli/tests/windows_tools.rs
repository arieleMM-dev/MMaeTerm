#![cfg(windows)]

use serde_json::Value;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const CLI: &str = env!("CARGO_BIN_EXE_mmaeterm");

fn json(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn ports_separates_tcp_listener_and_established_connection() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let _client = TcpStream::connect(addr).unwrap();
    let (_server, _) = listener.accept().unwrap();
    let select = |state: Option<&str>| {
        let mut command = Command::new(CLI);
        command.args([
            "ports",
            "--tcp",
            "--json",
            "--port",
            &addr.port().to_string(),
            "--pid",
            &std::process::id().to_string(),
        ]);
        if let Some(state) = state {
            command.args(["--state", state]);
        }
        json(&mut command)
    };
    let report = select(None);
    let listeners = report["endpoints"].as_array().unwrap();
    assert!(
        listeners
            .iter()
            .any(|row| row["state"] == "LISTEN" && row["local"] == addr.to_string())
    );
    assert!(
        listeners
            .iter()
            .all(|row| row["state"] == "LISTEN" && row["remote"].is_null())
    );
    let report = select(Some("established"));
    let connections = report["endpoints"].as_array().unwrap();
    let row = connections
        .iter()
        .find(|row| row["local"] == addr.to_string())
        .unwrap();
    assert_eq!(row["state"], "ESTABLISHED");
    assert!(row["remote"].as_str().is_some());
    assert_eq!(row["process"]["status"], "available");
    assert!(
        row["process"]["path"]
            .as_str()
            .unwrap()
            .contains("windows_tools")
    );
}

#[test]
fn ports_finds_bound_ipv4_and_ipv6_udp_without_calling_them_tcp_listeners() {
    let ipv4 = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let ipv6 = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
    let pid = std::process::id().to_string();
    let report = json(Command::new(CLI).args(["ports", "--udp", "--pid", &pid, "--json"]));
    let rows = report["endpoints"].as_array().unwrap();
    for address in [ipv4.local_addr().unwrap(), ipv6.local_addr().unwrap()] {
        assert!(rows.iter().any(|row| row["local"] == address.to_string()
            && row["protocol"] == "udp"
            && row["state"] == "BOUND"
            && row["remote"].is_null()));
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn project() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("mmaeterm-fixture-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fs::create_dir_all(fixture.0.join("web/assets")).unwrap();
        fs::create_dir(fixture.0.join("web/prisma")).unwrap();
        fs::write(fixture.0.join(".git"), b"gitdir: synthetic-worktree").unwrap();
        fs::write(
            fixture.0.join("web/package.json"),
            r#"{
            "name": "demo-mmaeterm", "packageManager": "pnpm@9.0.0",
            "dependencies": {"react": "19.0.0", "next": "16.0.0"},
            "scripts": {"dev": "echo SYNTHETIC_SCRIPT_CONTENT", "test": "echo ok"}
        }"#,
        )
        .unwrap();
        for file in [
            "pnpm-lock.yaml",
            "Dockerfile",
            "compose.yaml",
            "prisma/schema.prisma",
        ] {
            fs::write(fixture.0.join("web").join(file), b"fixture").unwrap();
        }
        fs::write(fixture.0.join("web/.env"), b"KEY=SYNTHETIC_ENV_CONTENT").unwrap();
        fs::write(fixture.0.join("web/.nvmrc"), b"v22.2\n").unwrap();
        fixture
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn project_detects_nested_root_git_and_manifests_without_reporting_secret_contents() {
    let fixture = Fixture::project();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--json", "--cwd"])
            .arg(fixture.0.join("web/assets")),
    );
    assert_eq!(report["name"], "demo-mmaeterm");
    assert_eq!(
        report["root"],
        fixture.0.join("web").to_string_lossy().as_ref()
    );
    assert_eq!(report["git_root"], fixture.0.to_string_lossy().as_ref());
    assert_eq!(report["package_manager"], "pnpm");
    assert_eq!(report["scripts"], serde_json::json!(["dev", "test"]));
    assert_eq!(
        report["frameworks"],
        serde_json::json!(["Next.js", "React"])
    );
    assert_eq!(report["node_requirement"]["version"], "v22.2");
    let markers = report["markers"].as_array().unwrap();
    for file in [
        ".env",
        "Dockerfile",
        "compose.yaml",
        "prisma/schema.prisma",
        "pnpm-lock.yaml",
    ] {
        assert!(markers.iter().any(|row| row["file"] == file));
    }
    let serialized = report.to_string();
    assert!(!serialized.contains("SYNTHETIC_ENV_CONTENT"));
    assert!(!serialized.contains("SYNTHETIC_SCRIPT_CONTENT"));
}

#[test]
fn project_recognizes_flutter_and_can_preview_or_run_fixed_actions() {
    let fixture = Fixture::project();
    let flutter = fixture.0.join("flutter app");
    let nested = flutter.join("lib/presentation/views");
    let bin = fixture.0.join("tool-bin");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::write(
        flutter.join("pubspec.yaml"),
        "name: 'demo_flutter'\ndependencies:\n  flutter:\n    sdk: flutter\n",
    )
    .unwrap();
    fs::write(flutter.join("lib/main.dart"), "void main() {}").unwrap();
    fs::create_dir(flutter.join("android")).unwrap();
    fs::write(
        bin.join("flutter.bat"),
        "@echo off\r\necho FLUTTER-%1>action-marker.txt\r\n",
    )
    .unwrap();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--cwd"])
            .arg(&nested)
            .arg("--json"),
    );
    assert_eq!(report["name"], "demo_flutter");
    assert_eq!(report["root"], flutter.to_string_lossy().as_ref());
    assert_eq!(report["technologies"], serde_json::json!(["flutter"]));
    assert!(
        report["structure"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("android"))
    );
    assert!(
        report["languages"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("Dart"))
    );
    assert!(
        report["recommended_tools"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("flutter"))
    );
    let plan = json(
        Command::new(CLI)
            .env("PATH", &bin)
            .args(["project", "action", "flutter-test", "--cwd"])
            .arg(&nested)
            .arg("--json"),
    );
    assert_eq!(
        plan["steps"]["flutter-test"]["args"],
        serde_json::json!(["test"])
    );
    assert!(!flutter.join("action-marker.txt").exists());
    let output = Command::new(CLI)
        .env("PATH", &bin)
        .env("LOCALAPPDATA", fixture.0.join("profile"))
        .args(["project", "action", "flutter-test", "--cwd"])
        .arg(&nested)
        .arg("--yes")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        fs::read_to_string(flutter.join("action-marker.txt"))
            .unwrap()
            .contains("FLUTTER-test")
    );
    let invalid = Command::new(CLI)
        .args(["project", "action", "cargo-test", "--cwd"])
        .arg(&nested)
        .arg("--json")
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    let doctor = json(
        Command::new(CLI)
            .env("PATH", &bin)
            .args(["doctor", "--cwd"])
            .arg(&nested)
            .arg("--json"),
    );
    assert!(
        doctor["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "flutter" && tool["status"] == "found")
    );
}

#[test]
fn project_detects_dotnet_and_keeps_unknown_projects_inside_workspace() {
    let fixture = Fixture::project();
    let dotnet = fixture.0.join("dotnet");
    fs::create_dir_all(dotnet.join("src")).unwrap();
    fs::write(dotnet.join("app.csproj"), "<Project />").unwrap();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--cwd"])
            .arg(dotnet.join("src"))
            .arg("--json"),
    );
    assert_eq!(report["root"], dotnet.to_string_lossy().as_ref());
    assert!(
        report["technologies"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("dotnet"))
    );
    let python = fixture.0.join("python");
    fs::create_dir_all(python.join("src")).unwrap();
    fs::write(
        python.join("pyproject.toml"),
        "[project]\nname = \"demo\"\ndependencies = [\"fastapi>=0.100\", \"pytest\"]\n",
    )
    .unwrap();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--cwd"])
            .arg(python.join("src"))
            .arg("--json"),
    );
    assert!(
        report["technologies"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("python"))
    );
    assert!(
        report["frameworks"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("FastAPI"))
    );

    let plain = fixture.0.join("plain");
    fs::create_dir_all(plain.join("src/deep")).unwrap();
    fs::write(plain.join("src/tool.lua"), "print('example')").unwrap();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--cwd"])
            .arg(plain.join("src/deep"))
            .arg("--workspace-root")
            .arg(&plain)
            .arg("--json"),
    );
    assert_eq!(report["root"], plain.to_string_lossy().as_ref());
    assert!(report["git_root"].is_null());
    assert_eq!(report["languages"], serde_json::json!(["Lua"]));
}

#[test]
fn doctor_reports_missing_tools_and_unverified_node_requirement() {
    let fixture = Fixture::project();
    let report = json(
        Command::new(CLI)
            .env("PATH", "")
            .args(["doctor", "--json", "--cwd"])
            .arg(fixture.0.join("web")),
    );
    assert!(report["tools"].as_array().unwrap().iter().any(|tool| {
        tool["name"] == "node" && tool["status"] == "missing" && tool["version"].is_null()
    }));
    assert!(
        report["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| {
                warning
                    .as_str()
                    .unwrap()
                    .contains("No se pudo comprobar la versión de Node")
            })
    );
}

#[test]
fn project_reports_node_version_managers_and_doctor_warns_about_exact_mismatch() {
    let fixture = Fixture::project();
    let root = fixture.0.join("web");
    fs::remove_file(root.join(".nvmrc")).unwrap();
    fs::write(root.join(".tool-versions"), "python 3.12\nnodejs 0.0.0\n").unwrap();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--cwd"])
            .arg(&root)
            .arg("--json"),
    );
    assert_eq!(report["node_requirement"]["source"], ".tool-versions");
    assert_eq!(report["node_requirement"]["version"], "0.0.0");
    let doctor = json(
        Command::new(CLI)
            .args(["doctor", "--cwd"])
            .arg(&root)
            .arg("--workspace-root")
            .arg(&root)
            .arg("--json"),
    );
    if doctor["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "node" && tool["status"] == "available")
    {
        assert!(
            doctor["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|warning| warning.as_str().unwrap().contains("pide Node 0.0.0"))
        );
    }
    fs::remove_file(root.join(".tool-versions")).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"name":"demo","volta":{"node":"22.2.0"},"engines":{"node":">=18"}}"#,
    )
    .unwrap();
    let report = json(
        Command::new(CLI)
            .args(["project", "inspect", "--cwd"])
            .arg(&root)
            .arg("--json"),
    );
    assert_eq!(
        report["node_requirement"]["source"],
        "package.json#volta.node"
    );
    assert_eq!(report["node_requirement"]["version"], "22.2.0");
}

#[test]
fn invalid_cli_filters_fail_as_usage_errors() {
    let result = Command::new(CLI)
        .args(["ports", "--port", "65536", "--json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    let result = Command::new(CLI)
        .args(["doctor", "--cwd", "--json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
}

#[test]
fn processes_reports_cpu_memory_and_verified_descendants() {
    let pid = std::process::id().to_string();
    let report =
        json(Command::new(CLI).args(["processes", "--pid", &pid, "--sample-ms", "100", "--json"]));
    assert!(
        report["system_cpu_percent"]
            .as_f64()
            .is_some_and(|cpu| (0.0..=100.0).contains(&cpu))
    );
    assert!(report["memory_total_bytes"].as_u64().unwrap() > 0);
    let process = &report["processes"][0];
    assert_eq!(process["pid"], std::process::id());
    assert!(process["creation_id"].is_string());
    assert!(process["working_set_bytes"].as_u64().unwrap() > 0);
    assert!(
        process["cpu_percent"]
            .as_f64()
            .is_some_and(|cpu| (0.0..=100.0).contains(&cpu))
    );
    let tree = json(Command::new(CLI).args([
        "processes",
        "--tree",
        &pid,
        "--sample-ms",
        "100",
        "--limit",
        "1000",
        "--json",
    ]));
    let rows = tree["processes"].as_array().unwrap();
    assert_eq!(rows[0]["pid"], std::process::id());
    assert_eq!(rows[0]["depth"], 0);
    assert!(
        rows.iter()
            .any(|row| row["parent_pid"] == std::process::id() && row["depth"] == 1)
    );
    let invalid = Command::new(CLI)
        .args(["processes", "--sample-ms", "50", "--json"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
}

#[test]
fn ports_finds_ipv6_tcp_listener() {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let report = json(Command::new(CLI).args([
        "ports",
        "--tcp",
        "--port",
        &address.port().to_string(),
        "--json",
    ]));
    assert!(report["endpoints"].as_array().unwrap().iter().any(|row| {
        row["local"] == address.to_string()
            && row["state"] == "LISTEN"
            && row["pid"] == std::process::id()
    }));
}

fn fixture_git(directory: &std::path::Path, args: &[&str]) -> String {
    let result = Command::new("git.exe")
        .current_dir(directory)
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
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8_lossy(&result.stdout).trim().into()
}

#[test]
fn git_reports_branch_tracking_staged_changes_and_sanitized_remotes() {
    let fixture = Fixture::project();
    let repo = fixture.0.join("repo");
    fs::create_dir(&repo).unwrap();
    fixture_git(&repo, &["init", "-b", "main"]);
    fs::write(repo.join("a.txt"), b"initial\n").unwrap();
    fixture_git(&repo, &["add", "."]);
    fixture_git(&repo, &["commit", "-m", "initial"]);
    let initial = fixture_git(&repo, &["rev-parse", "HEAD"]);
    fixture_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://user:SYNTHETIC_TOKEN@example.invalid/a/b.git?private=SYNTHETIC_QUERY",
        ],
    );
    fixture_git(&repo, &["update-ref", "refs/remotes/origin/main", &initial]);
    fixture_git(&repo, &["branch", "--set-upstream-to", "origin/main"]);
    fixture_git(&repo, &["commit", "--allow-empty", "-m", "ahead"]);
    fixture_git(&repo, &["mv", "a.txt", "new name.txt"]);
    fs::write(repo.join("new name.txt"), b"another line\n").unwrap();
    fs::write(repo.join("untracked.txt"), b"test\n").unwrap();

    let report = json(
        Command::new(CLI)
            .args(["git", "status", "--json", "--cwd"])
            .arg(&repo),
    );
    assert_eq!(report["branch"], "main");
    assert_eq!(report["upstream"], "origin/main");
    assert_eq!(report["ahead"], 1);
    assert_eq!(report["behind"], 0);
    assert_eq!(
        report["remotes"][0]["fetch"][0],
        "https://example.invalid/a/b.git"
    );
    assert!(!report.to_string().contains("SYNTHETIC_"));
    assert!(
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "renamed"
                && row["staged"] == "R"
                && row["unstaged"] == "M"
                && row["path"] == "new name.txt"
                && row["original_path"] == "a.txt")
    );
    assert!(
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "untracked")
    );

    let patch = json(
        Command::new(CLI)
            .args(["git", "diff", "--json", "--path", "new name.txt", "--cwd"])
            .arg(&repo),
    );
    assert!(patch["patch"].as_str().unwrap().contains("+another line"));
    let staged = json(
        Command::new(CLI)
            .args(["git", "diff", "--json", "--staged", "--cwd"])
            .arg(&repo),
    );
    assert!(
        staged["patch"]
            .as_str()
            .unwrap()
            .contains("rename to new name.txt")
    );
}

#[test]
fn git_stages_and_unstages_only_one_hunk_and_rechecks_the_revision() {
    let fixture = Fixture::project();
    let repo = fixture.0.join("repo parcial");
    fs::create_dir(&repo).unwrap();
    fixture_git(&repo, &["init", "-b", "main"]);
    let file = "texto con espacio.txt";
    fixture_git(&repo, &["config", "core.autocrlf", "false"]);
    let base: String = (0..50).map(|i| format!("Line {i}\n")).collect();
    fs::write(repo.join(file), &base).unwrap();
    fixture_git(&repo, &["add", "."]);
    fixture_git(&repo, &["commit", "-m", "initial"]);
    let edited = base
        .replace("Line 3\n", "Edit A\n")
        .replace("Line 42\n", "Edit B\n");
    fs::write(repo.join(file), &edited).unwrap();
    let report = json(
        Command::new(CLI)
            .current_dir(&repo)
            .args(["git", "diff", "--json", "--path", file]),
    );
    assert_eq!(report["hunks"].as_array().unwrap().len(), 2);
    let revision = report["hunks"][0]["revision"].as_str().unwrap();
    let invoke = |args: &[&str]| {
        Command::new(CLI)
            .current_dir(&repo)
            .args(["git"])
            .args(args)
            .output()
            .unwrap()
    };
    assert!(
        !invoke(&[
            "stage",
            file,
            "--hunk",
            "1",
            "--revision",
            "expired",
            "--yes"
        ])
        .status
        .success()
    );
    assert!(!invoke(&["stage", file, "--hunk", "1"]).status.success());
    let staged = invoke(&[
        "stage",
        file,
        "--hunk",
        "2",
        "--revision",
        revision,
        "--yes",
    ]);
    assert!(staged.status.success(), "{:?}", staged);
    let patch = fixture_git(&repo, &["diff", "--cached"]);
    assert!(patch.contains("+Edit B") && !patch.contains("+Edit A"));
    let removed = invoke(&["unstage", file, "--hunk", "1", "--yes"]);
    assert!(removed.status.success(), "{:?}", removed);
    assert!(fixture_git(&repo, &["diff", "--cached"]).is_empty());
    assert_eq!(fs::read_to_string(repo.join(file)).unwrap(), edited);
}

#[test]
fn git_inspects_resolves_commits_and_synchronizes_without_rewriting_history() {
    let fixture = Fixture::project();
    let repo = fixture.0.join("repo");
    let remote = fixture.0.join("remote.git");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&remote).unwrap();
    fixture_git(&repo, &["init", "-b", "main"]);
    fixture_git(&remote, &["init", "--bare", "-b", "main"]);
    for (key, value) in [
        ("user.name", "MMaeTerm Test"),
        ("user.email", "test@example.invalid"),
        ("core.hooksPath", "NUL"),
        ("core.autocrlf", "false"),
        ("commit.gpgsign", "false"),
    ] {
        fixture_git(&repo, &["config", key, value]);
    }
    let invoke = |args: &[&str]| {
        Command::new(CLI)
            .current_dir(&repo)
            .args(["git"])
            .args(args)
            .output()
            .unwrap()
    };
    let run = |args: &[&str]| {
        let output = invoke(args);
        assert!(output.status.success(), "{output:?}");
    };
    fs::write(repo.join("example.txt"), "base\n").unwrap();
    run(&["stage", "example.txt", "--yes"]);
    run(&["unstage", "example.txt", "--yes"]);
    assert!(fixture_git(&repo, &["ls-files"]).is_empty());
    run(&["stage", "example.txt", "--yes"]);
    run(&["commit", "-m", "base", "--yes"]);
    fixture_git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    fixture_git(&repo, &["push", "-u", "origin", "main"]);
    fixture_git(&repo, &["branch", "side"]);
    run(&["switch", "side", "--yes"]);
    fs::write(repo.join("example.txt"), "side\n").unwrap();
    assert!(!invoke(&["switch", "main", "--yes"]).status.success());
    run(&["stage", "example.txt", "--yes"]);
    run(&["commit", "-m", "side", "--yes"]);
    run(&["switch", "main", "--yes"]);
    fs::write(repo.join("example.txt"), "main\n").unwrap();
    run(&["stage", "example.txt", "--yes"]);
    run(&["commit", "-m", "main", "--yes"]);
    let merge = Command::new("git")
        .current_dir(&repo)
        .args(["merge", "side"])
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let conflict = json(Command::new(CLI).current_dir(&repo).args([
        "git",
        "conflict",
        "example.txt",
        "--json",
    ]));
    assert_eq!(conflict["code"], "UU");
    assert_eq!(conflict["stages"][0]["preview"], "base\n");
    assert_eq!(conflict["stages"][1]["preview"], "main\n");
    assert_eq!(conflict["stages"][2]["preview"], "side\n");
    assert!(
        !invoke(&["resolve", "example.txt", "--yes"])
            .status
            .success()
    );
    let main = fixture_git(&repo, &["rev-parse", "HEAD"]);
    let remote_base = fixture_git(&remote, &["rev-parse", "HEAD"]);
    fs::write(repo.join("example.txt"), "combined\n").unwrap();
    run(&["resolve", "example.txt", "--yes"]);
    run(&["commit", "-m", "merge sides", "--yes"]);
    run(&["push", "--yes"]);
    let merged = fixture_git(&remote, &["rev-parse", "HEAD"]);
    assert_eq!(merged, fixture_git(&repo, &["rev-parse", "HEAD"]));
    assert_ne!(merged, remote_base);
    // Arrange a fast-forward, then a divergence against the same isolated remote.
    fixture_git(&repo, &["reset", "--hard", &main]);
    run(&["pull", "--yes"]);
    assert_eq!(merged, fixture_git(&repo, &["rev-parse", "HEAD"]));
    fixture_git(&repo, &["reset", "--hard", &main]);
    fixture_git(&repo, &["commit", "--allow-empty", "-m", "divergence"]);
    let diverged = fixture_git(&repo, &["rev-parse", "HEAD"]);
    assert!(!invoke(&["pull", "--yes"]).status.success());
    assert!(!invoke(&["push", "--yes"]).status.success());
    assert_eq!(diverged, fixture_git(&repo, &["rev-parse", "HEAD"]));
    assert_eq!(merged, fixture_git(&remote, &["rev-parse", "HEAD"]));
}

#[test]
fn docker_rejects_remote_endpoints_before_contacting_them() {
    let output = Command::new(CLI)
        .args(["docker", "inventory", "--json"])
        .env_remove("DOCKER_CONTEXT")
        .env("DOCKER_HOST", "tcp://example.invalid:2375")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "unavailable");
    assert!(value["sections"].as_array().unwrap().is_empty());
    assert!(
        value["warnings"][0]
            .as_str()
            .unwrap()
            .contains("canalización local")
    );
}

#[test]
fn ports_supports_persistent_labels_and_most_recent_first() {
    let fixture = Fixture::project();
    let oldest = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(80));
    let newest = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let old_address = oldest.local_addr().unwrap();
    let address = newest.local_addr().unwrap();
    let port = address.port().to_string();
    let command = || {
        let mut command = Command::new(CLI);
        command.env("LOCALAPPDATA", &fixture.0);
        command
    };
    assert!(
        command()
            .args(["ports", "label", &port, "Portfolio"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        command()
            .args(["ports", "label", &port, "Mi portfolio"])
            .output()
            .unwrap()
            .status
            .success()
    );

    let pid = std::process::id().to_string();
    let report = json(command().args(["ports", "--recent", "--tcp", "--pid", &pid, "--json"]));
    let rows = report["endpoints"].as_array().unwrap();
    let first = rows
        .iter()
        .position(|row| row["local"] == old_address.to_string())
        .unwrap();
    let second = rows
        .iter()
        .position(|row| row["local"] == address.to_string())
        .unwrap();
    assert_eq!(rows[second]["label"], "Mi portfolio");
    if let (Some(first_ms), Some(second_ms)) = (
        rows[first]["opened_unix_ms"].as_u64(),
        rows[second]["opened_unix_ms"].as_u64(),
    ) {
        assert!(second_ms > first_ms && second < first);
    } else {
        assert!(!report["notes"].as_array().unwrap().is_empty());
    }

    assert!(
        command()
            .args(["ports", "unlabel", &port])
            .output()
            .unwrap()
            .status
            .success()
    );
    let result = json(command().args(["ports", "--tcp", &port, "--json"]));
    assert!(result["endpoints"][0]["label"].is_null());
}

struct ChildGuard {
    child: std::process::Child,
    script: Option<PathBuf>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(script) = self.script.take() {
            let _ = fs::remove_file(script);
        }
    }
}

fn spawn_powershell_listener(ipv6: bool, extra_args: &[&str]) -> (ChildGuard, u16, u32) {
    let bind = if ipv6 {
        "[System.Net.IPAddress]::IPv6Loopback"
    } else {
        "[System.Net.IPAddress]::Loopback"
    };
    let script = format!(
        "$l=[System.Net.Sockets.TcpListener]::new({bind},0); $l.Start(); [Console]::Out.WriteLine($l.LocalEndpoint.Port); [Console]::Out.Flush(); Start-Sleep -Seconds 30; $l.Stop()\r\n"
    );
    let mut cmd = Command::new("powershell.exe");
    let script_path = if extra_args.is_empty() {
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ]);
        None
    } else {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "mmaeterm-listener-{}-{stamp}.ps1",
            std::process::id()
        ));
        fs::write(&path, &script).unwrap();
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&path)
        .args(extra_args);
        Some(path)
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let pid = child.id();
    let stdout = child.stdout.take().unwrap();
    let mut reader = std::io::BufReader::new(stdout);
    let mut line = String::new();
    std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
    let port: u16 = line.trim().parse().expect("listener port");
    (
        ChildGuard {
            child,
            script: script_path,
        },
        port,
        pid,
    )
}

#[test]
fn ports_inspect_reports_executable_owner_and_redacts_secret_arguments() {
    let (_child, port, pid) = spawn_powershell_listener(
        false,
        &[
            "--api-key=sk-1234567890abcdef",
            "--password",
            "top-secret-pass",
        ],
    );
    let report = json(Command::new(CLI).args([
        "ports",
        "inspect",
        &port.to_string(),
        "--tcp",
        "--pid",
        &pid.to_string(),
        "--json",
    ]));
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry["stoppable"], true);
    let process = &entry["process"];
    assert_eq!(process["pid"], pid);
    assert_eq!(process["status"], "available");
    assert_eq!(process["owner_status"], "available");
    assert!(!process["owner"].as_str().unwrap().is_empty());
    assert!(
        process["path"]
            .as_str()
            .unwrap()
            .to_ascii_lowercase()
            .contains("powershell.exe")
    );
    assert!(process["creation_id"].as_str().is_some());
    assert_eq!(process["args_status"], "available");
    assert!(process["args_redacted"].as_u64().unwrap() >= 2);
    let serialized = report.to_string();
    assert!(serialized.contains("[REDACTED]"));
    assert!(!serialized.contains("sk-1234567890abcdef"));
    assert!(!serialized.contains("top-secret-pass"));
}

#[test]
fn ports_stop_revalidates_pid_identity_and_escalates_force_only_explicitly_on_ipv6() {
    let (mut child, port, pid) = spawn_powershell_listener(true, &[]);
    let port_str = port.to_string();
    let pid_str = pid.to_string();

    let inspect = json(Command::new(CLI).args([
        "ports", "inspect", &port_str, "--tcp", "--pid", &pid_str, "--json",
    ]));
    let entry = &inspect["entries"][0];
    assert!(entry["local"].as_str().unwrap().starts_with("[::1]:"));
    let creation_id = entry["process"]["creation_id"].as_str().unwrap().to_owned();

    // Non-interactive stop without --yes must fail as usage error (exit 2) and keep process alive.
    let no_confirm = Command::new(CLI)
        .args(["ports", "stop", &port_str, "--tcp", "--pid", &pid_str])
        .output()
        .unwrap();
    assert_eq!(no_confirm.status.code(), Some(2));
    assert!(child.child.try_wait().unwrap().is_none());

    // Recycled PID / wrong creation_id must abort without touching the live process.
    let wrong_id = Command::new(CLI)
        .args([
            "ports",
            "stop",
            &port_str,
            "--tcp",
            "--pid",
            &pid_str,
            "--creation-id",
            "1",
            "--yes",
        ])
        .output()
        .unwrap();
    assert_eq!(wrong_id.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&wrong_id.stderr).contains("reciclaje"),
        "{}",
        String::from_utf8_lossy(&wrong_id.stderr)
    );
    assert!(child.child.try_wait().unwrap().is_none());

    // Controlled stop on headless listener reports still_running and does NOT silently force-kill.
    let graceful = Command::new(CLI)
        .args([
            "ports",
            "stop",
            &port_str,
            "--tcp",
            "--pid",
            &pid_str,
            "--creation-id",
            &creation_id,
            "--yes",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(graceful.status.code(), Some(1));
    let graceful_json: Value = serde_json::from_slice(&graceful.stdout).unwrap();
    assert_eq!(graceful_json["status"], "still_running");
    assert_eq!(graceful_json["force_available"], true);
    assert!(child.child.try_wait().unwrap().is_none());

    // Explicit --force terminates ONLY the revalidated process.
    let forced = json(Command::new(CLI).args([
        "ports",
        "stop",
        &port_str,
        "--tcp",
        "--pid",
        &pid_str,
        "--creation-id",
        &creation_id,
        "--force",
        "--yes",
        "--json",
    ]));
    assert_eq!(forced["status"], "stopped");
    assert_eq!(forced["method"], "terminate_process");
    assert!(child.child.wait().unwrap().code().is_some());
}

#[test]
fn ports_stop_blocks_ancestor_or_self_processes() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let pid = std::process::id().to_string();

    let inspect =
        json(Command::new(CLI).args(["ports", "inspect", &port, "--tcp", "--pid", &pid, "--json"]));
    let entry = &inspect["entries"][0];
    assert_eq!(entry["stoppable"], false);
    assert_eq!(entry["process"]["protected"], true);

    let stop = Command::new(CLI)
        .args([
            "ports", "stop", &port, "--tcp", "--pid", &pid, "--force", "--yes",
        ])
        .output()
        .unwrap();
    assert_eq!(stop.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&stop.stderr).contains("protegido"),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
}
