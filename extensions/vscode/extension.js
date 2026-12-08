"use strict";

const vscode = require("vscode");
const path = require("node:path");
const { CoreClient } = require("./core");

function activate(context) {
    const core = new CoreClient(context.extensionPath, () =>
        vscode.workspace.getConfiguration("mmaeterm").inspect("corePath")?.globalValue || ""
    );

    function environment(executable) {
        const inherited = Object.entries(process.env).find(([key]) => key.toLowerCase() === "path")?.[1];
        return { Path: [path.dirname(executable), inherited].filter(Boolean).join(";") };
    }

    async function connect() {
        if (process.platform !== "win32" || vscode.env.remoteName || !vscode.workspace.isTrusted) {
            throw new Error("MMaeTerm requiere una ventana local y de confianza en Windows.");
        }
        return core.connect();
    }

    async function guarded(handler) {
        try {
            return await handler();
        } catch (error) {
            vscode.window.showErrorMessage("MMaeTerm: " + error.message);
            return undefined;
        }
    }

    for (const profile of context.extension.packageJSON.contributes.terminal.profiles) {
        const id = profile.id.slice("mmaeterm.".length);
        context.subscriptions.push(vscode.window.registerTerminalProfileProvider(profile.id, {
            provideTerminalProfile: token => guarded(async () => {
                if (token.isCancellationRequested) return undefined;
                const { executable, capabilities } = await connect();
                if (token.isCancellationRequested) return undefined;
                const shell = capabilities.shells.find(entry => entry.id === id && entry.available);
                if (!shell || typeof shell.executable !== "string" || !path.isAbsolute(shell.executable)) {
                    throw new Error(profile.title + " no está disponible.");
                }
                return new vscode.TerminalProfile({
                    name: profile.title,
                    shellPath: shell.executable,
                    shellArgs: id === "cmd" ? ["/d"] : [],
                    iconPath: new vscode.ThemeIcon(profile.icon),
                    env: environment(executable)
                });
            })
        }));
    }

    context.subscriptions.push(vscode.commands.registerCommand("mmaeterm.openConsole", () => guarded(async () => {
        const terminalCwd = vscode.window.activeTerminal?.shellIntegration?.cwd;
        const editor = vscode.window.activeTextEditor?.document.uri;
        const withinWorkspace = uri => uri?.scheme === "file" && vscode.workspace.getWorkspaceFolder(uri);
        const { executable } = await connect();
        let cwd;
        if (withinWorkspace(terminalCwd)) cwd = terminalCwd.fsPath;
        else if (withinWorkspace(editor)) cwd = path.dirname(editor.fsPath);
        else {
            const folders = (vscode.workspace.workspaceFolders || []).filter(folder => folder.uri.scheme === "file");
            const folder = folders.length > 1
                ? await vscode.window.showWorkspaceFolderPick({ placeHolder: "Carpeta para la consola de MMaeTerm" })
                : folders[0];
            if (folders.length > 1 && !folder) return undefined;
            cwd = folder?.uri.fsPath;
        }
        const terminal = vscode.window.createTerminal({
            name: "MMaeTerm",
            shellPath: executable,
            shellArgs: ["ui"],
            cwd,
            iconPath: new vscode.ThemeIcon("terminal"),
            env: environment(executable)
        });
        terminal.show();
        return terminal;
    })));
}

module.exports = { activate };
