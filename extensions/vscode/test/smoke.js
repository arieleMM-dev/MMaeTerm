"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs/promises");
const path = require("node:path");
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
    } finally {
        terminals.forEach(terminal => terminal?.dispose());
    }
};
