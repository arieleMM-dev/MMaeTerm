"use strict";

const fs = require("node:fs/promises");
const path = require("node:path");
const { execFile } = require("node:child_process");

const PROTOCOL = 1;
const OPERATIONS = ["ports", "doctor", "project", "tasks", "workspace", "git", "docker", "processes"];
const FEATURES = ["terminal-ui", "project-ports", "docker-control", "command-explorer", "resource-monitor"];

function invoke(executable, args, options = {}) {
    return new Promise((resolve, reject) => {
        execFile(executable, args, {
            cwd: options.cwd || path.dirname(executable),
            encoding: "utf8",
            windowsHide: true,
            shell: false,
            timeout: 45000,
            maxBuffer: 8 * 1024 * 1024,
            signal: options.signal
        }, (error, stdout, stderr) => {
            if (error && (typeof error.code !== "number" || error.killed || error.signal)) {
                reject(new Error(error.code === "ENOENT"
                    ? "No se encontró mmaeterm.exe. Revisa la instalación o mmaeterm.corePath."
                    : "No se pudo completar la consulta de MMaeTerm: " + (error.code || "tiempo agotado")));
                return;
            }
            let value;
            try {
                value = JSON.parse(stdout);
            } catch {
                const message = stderr.trim().split(/\r?\n/)[0].slice(0, 300);
                reject(new Error(message || "El núcleo devolvió una respuesta incompatible."));
                return;
            }
            if (error && !options.allowPartial) {
                reject(new Error("La consulta de MMaeTerm terminó con código " + error.code + "."));
                return;
            }
            resolve({ value, exitCode: error ? error.code : 0 });
        });
    });
}

function validateCapabilities(value) {
    if (!value || value.protocol !== PROTOCOL || typeof value.version !== "string"
        || !Array.isArray(value.shells) || !Array.isArray(value.operations)
        || !OPERATIONS.every(operation => value.operations.includes(operation))
        || !Array.isArray(value.features) || !FEATURES.every(feature => value.features.includes(feature))) {
        throw new Error("El núcleo de MMaeTerm es incompatible o está desactualizado. Instala MMaeTerm 0.13.0 o compatible.");
    }
    return value;
}

class CoreClient {
    constructor(extensionPath, readUserPath) {
        this.extensionPath = extensionPath;
        this.readUserPath = readUserPath;
        this.cached = undefined;
    }

    async connect() {
        const configured = this.readUserPath();
        const executable = configured || path.join(this.extensionPath, "bin", "mmaeterm.exe");
        if (!path.isAbsolute(executable) || path.basename(executable).toLowerCase() !== "mmaeterm.exe") {
            throw new Error("mmaeterm.corePath debe ser la ruta absoluta a mmaeterm.exe.");
        }
        const info = await fs.stat(executable).catch(() => undefined);
        if (!info || !info.isFile()) {
            throw new Error("No se encontró el núcleo de MMaeTerm. Reinstala el VSIX o configura mmaeterm.corePath.");
        }
        const key = [executable, info.mtimeMs, info.size].join("|");
        if (this.cached?.key !== key) {
            const promise = invoke(executable, ["capabilities", "--json"])
                .then(result => ({ executable, capabilities: validateCapabilities(result.value) }))
                .catch(error => {
                    if (this.cached?.key === key) this.cached = undefined;
                    throw new Error("No se pudo verificar el protocolo del núcleo. Reinstala un MMaeTerm compatible. " + error.message);
                });
            this.cached = { key, promise };
        }
        return this.cached.promise;
    }

    async query(args, options) {
        const { executable } = await this.connect();
        return invoke(executable, [...args, "--json"], options);
    }
}

module.exports = { CoreClient, validateCapabilities, invoke };
