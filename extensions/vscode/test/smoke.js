"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
const http = require("node:http");
const { execFileSync } = require("node:child_process");
const vscode = require("vscode");

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

async function until(check, description, timeout = 20000) {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
        const result = await check();
        if (result) return result;
        await pause(100);
    }
    throw new Error("Tiempo agotado: " + description);
}

async function openDefaultProfile(name) {
    await vscode.workspace.getConfiguration("terminal.integrated")
        .update("defaultProfile.windows", name, vscode.ConfigurationTarget.Global);
    const previous = new Set(vscode.window.terminals);
    await vscode.commands.executeCommand("workbench.action.terminal.new");
    const terminal = await until(
        () => vscode.window.terminals.find(item => !previous.has(item) && item.name === name),
        "perfil " + name
    );
    assert.ok(await terminal.processId, "El terminal tiene un proceso Windows real");
    return terminal;
}

exports.run = async function run() {
    const extension = vscode.extensions.getExtension("mmaeterm-local.mmaeterm");
    assert.ok(extension, "VSIX instalado");
    const contributed = extension.packageJSON.contributes;
    assert.equal(contributed.views, undefined);
    assert.equal(contributed.viewsContainers, undefined);
    assert.deepEqual(contributed.terminal.profiles.map(profile => profile.title), [
        "MMaeTerm (PowerShell)", "MMaeTerm (CMD)", "MMaeTerm (PowerShell 7)", "MMaeTerm (WSL)"
    ]);
    const executable = path.join(extension.extensionPath, "bin", "mmaeterm.exe");
    const capabilities = JSON.parse(execFileSync(executable, ["capabilities", "--json"], { encoding: "utf8" }));
    assert.equal(capabilities.version, extension.packageJSON.version);
    const root = vscode.workspace.workspaceFolders[0].uri.fsPath;
    const contents = file => fs.readFile(path.join(root, file), "utf8").catch(() => "");
    const marker = (file, value) => until(async () => (await contents(file)).includes(value), file);
    const terminals = [];
    try {
        const cmd = await openDefaultProfile("MMaeTerm (CMD)");
        terminals.push(cmd);
        assert.ok(extension.isActive);
        cmd.sendText("echo CMD-OK>cmd-marker.txt");
        cmd.sendText("mmaeterm --version>core-version.txt");
        await marker("cmd-marker.txt", "CMD-OK");
        await marker("core-version.txt", "MMaeTerm " + extension.packageJSON.version);
        console.log("Perfil CMD, carpeta inicial y comando mmaeterm: OK");

        const ps = await openDefaultProfile("MMaeTerm (PowerShell)");
        terminals.push(ps);
        ps.sendText("Set-Content -Path ps-marker.txt -Value 'PS-OK'");
        await marker("ps-marker.txt", "PS-OK");
        console.log("Perfil PowerShell: OK");

        if (capabilities.shells.some(shell => shell.id === "pwsh" && shell.available)) {
            const pwsh = await openDefaultProfile("MMaeTerm (PowerShell 7)");
            terminals.push(pwsh);
            pwsh.sendText("Set-Content -Path pwsh-marker.txt -Value 'PWSH-OK'");
            await marker("pwsh-marker.txt", "PWSH-OK");
            console.log("Perfil PowerShell 7: OK");
        }
        if (process.env.MMAETERM_TEST_WSL === "1") {
            const wsl = await openDefaultProfile("MMaeTerm (WSL)");
            terminals.push(wsl);
            wsl.sendText("printf '%s' \"$MMAETERM_WSL_TEST\" > wsl-marker.txt");
            await marker("wsl-marker.txt", "WSL-ENV-OK");
            console.log("Perfil WSL, carpeta compartida y WSLENV: OK");
        }

        const ui = await vscode.commands.executeCommand("mmaeterm.openConsole");
        terminals.push(ui);
        assert.ok(await ui.processId);
        await pause(2000);
        // SGR mouse press/release at the Tareas tab. Enter opens the task preview.
        ui.sendText("\x1b[<0;32;2M\x1b[<0;32;2m", false);
        await pause(500);
        ui.sendText("");
        await pause(500);
        assert.equal(await contents("task-marker.txt"), "", "La tarea requiere confirmación");
        ui.sendText("s");
        await marker("task-marker.txt", "TASK-OK");
        console.log("Consola integrada, pestaña Tareas con ratón y confirmación: OK");

        cmd.show();
        cmd.sendText("mmaeterm git");
        await pause(1000);
        cmd.sendText("q", false);
        await pause(300);
        cmd.sendText("echo RESTORED>restored.txt");
        await marker("restored.txt", "RESTORED");
        console.log("Vista Git y retorno a CMD: OK");

        cmd.sendText("mmaeterm commands");
        await pause(1000);
        cmd.sendText("/npm project run build\r\r", false);
        await pause(500);
        cmd.sendText(" --yes\r", false);
        await pause(500);
        assert.equal(await contents("explorer-marker.txt"), "", "El comando editado espera confirmación");
        cmd.sendText("s", false);
        await marker("explorer-marker.txt", "EXPLORER-OK");
        console.log("Explorador empaquetado, filtro, edición y confirmación: OK");

        cmd.sendText("mmaeterm monitor --interval-ms 500 --samples 3");
        await pause(1600);
        cmd.sendText("pmq", false);
        await pause(300);
        cmd.sendText("echo MONITOR-OK>monitor-marker.txt");
        await marker("monitor-marker.txt", "MONITOR-OK");
        console.log("Monitor empaquetado, controles y retorno a CMD: OK");

        const timestamp = new Date().toISOString();
        const source = path.join(root, "rollout-usage-smoke.jsonl");
        const records = [
            { timestamp, type: "session_meta", payload: { id: "fixture-thread", model_provider: "openai" } },
            { timestamp, type: "turn_context", payload: { turn_id: "fixture-turn", model: "fixture-model", effort: "high" } },
            { timestamp, type: "token_usage_record", payload: {
                thread_id: "fixture-thread", turn_id: "fixture-turn", response_id: "fixture-response",
                usage: { input_tokens: 123, cached_input_tokens: 12, output_tokens: 7, total_tokens: 130 }
            } }
        ];
        await fs.writeFile(source, records.map(record => JSON.stringify(record)).join("\n") + "\n");
        execFileSync(executable, ["usage", "source", "set", source]);
        const usage = await vscode.commands.executeCommand("mmaeterm.openUsage");
        terminals.push(usage);
        assert.equal(usage.name, "MMaeTerm · Consumo");
        assert.ok(await usage.processId);
        await pause(600);
        usage.sendText("pq", false);
        cmd.show();
        cmd.sendText("mmaeterm usage --json>usage-report.json");
        await marker("usage-report.json", "\"fixture-model\"");
        const report = JSON.parse(await contents("usage-report.json"));
        assert.equal(report.totals.total_tokens, 130);
        assert.equal(report.groups[0].effort, "high");
        assert.equal(report.billed_cost, null);
        console.log("Consumo empaquetado, comando de VS Code y origen local: OK");

        const logs = await vscode.commands.executeCommand("mmaeterm.openLogs");
        terminals.push(logs);
        assert.equal(logs.name, "MMaeTerm · Registros");
        assert.ok(await logs.processId);
        await pause(600);
        logs.sendText("q", false);
        console.log("Centro de registros empaquetado y comando de VS Code: OK");

        const received = [];
        const server = http.createServer((request, response) => {
            received.push(request.url);
            response.writeHead(202, { "Content-Type": "application/json" });
            response.end('{"ready":true}');
        });
        await new Promise((resolve, reject) => {
            server.once("error", reject);
            server.listen(0, "127.0.0.1", resolve);
        });
        try {
            await fs.writeFile(path.join(root, "mmaeterm.http.json"), JSON.stringify({
                version: 1,
                default_environment: "local",
                environments: { local: { base: `http://127.0.0.1:${server.address().port}` } },
                requests: { salud: { method: "GET", url: "{{base}}/salud" } }
            }));
            const client = await vscode.commands.executeCommand("mmaeterm.openHttp");
            terminals.push(client);
            assert.equal(client.name, "MMaeTerm · HTTP");
            assert.ok(await client.processId);
            await pause(800);
            client.sendText("\r", false);
            await pause(500);
            assert.deepEqual(received, [], "La vista previa HTTP espera confirmación.");
            client.sendText("s", false);
            await until(() => received.includes("/salud"), "petición HTTP confirmada");
            assert.deepEqual(received, ["/salud"]);
            client.sendText("q", false);
            console.log("HTTP empaquetado, vista previa y envío explícito: OK");

            const base = `http://127.0.0.1:${server.address().port}`;
            await fs.writeFile(path.join(root, "mmaeterm.health.json"), JSON.stringify({
                version: 1,
                checks: { api: { type: "http", url: base + "/ready", status: 202 } }
            }));
            const health = await vscode.commands.executeCommand("mmaeterm.openHealth");
            terminals.push(health);
            assert.equal(health.name, "MMaeTerm · Salud");
            assert.ok(await health.processId);
            await pause(800);
            assert.deepEqual(received, ["/salud"], "Abrir Salud solo carga la configuración.");
            health.sendText("r", false);
            await until(() => received.includes("/ready"), "comprobación de salud solicitada");
            health.sendText("q", false);
            console.log("Salud empaquetada, comprobación manual y origen local: OK");
        } finally {
            server.closeAllConnections();
            await new Promise(resolve => server.close(resolve));
        }
    } finally {
        terminals.forEach(terminal => terminal?.dispose());
    }
};
