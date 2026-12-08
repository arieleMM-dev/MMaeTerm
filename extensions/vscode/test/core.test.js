"use strict";
const assert = require("node:assert/strict");
const { test } = require("node:test");
const path = require("node:path");
const { CoreClient, validateCapabilities } = require("../core");

test("el protocolo rechaza núcleos antiguos y respuestas inválidas", () => {
    assert.throws(() => validateCapabilities({ protocol: 2, version: "0.9.0" }), /incompatible/);
    assert.throws(() => validateCapabilities({ protocol: 1, version: "0.9.0", shells: [], operations: [] }), /incompatible/);
    assert.throws(() => validateCapabilities({ protocol: 1, version: "0.9.0", shells: [], operations: ["ports", "doctor", "project", "tasks", "workspace", "git", "docker"] }), /desactualizado/);
});

test("la ruta de usuario debe ser una ruta absoluta al ejecutable", async () => {
    const client = new CoreClient(__dirname, () => "mmaeterm.exe");
    await assert.rejects(client.connect(), /ruta absoluta/);
});

test("un núcleo ausente devuelve un error recuperable", async () => {
    const client = new CoreClient(path.join(__dirname, "missing-core"), () => "");
    await assert.rejects(client.connect(), /No se encontró el núcleo/);
});
