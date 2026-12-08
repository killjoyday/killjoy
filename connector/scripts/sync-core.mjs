#!/usr/bin/env node
// Copies the built killjoy-web WebAssembly core from web/src/core/generated into
// connector/src/core/generated so Wrangler bundles the .wasm as a static module.
// Builds it first if missing.

import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const connectorRoot = resolve(here, "..");
const repoRoot = resolve(connectorRoot, "..");
const srcDir = join(repoRoot, "web", "src", "core", "generated");
const dstDir = join(connectorRoot, "src", "core", "generated");

const files = ["killjoy_web.js", "killjoy_web.d.ts", "killjoy_web_bg.wasm", "killjoy_web_bg.wasm.d.ts"];

if (!files.every((f) => existsSync(join(srcDir, f)))) {
  execFileSync("bash", [join(repoRoot, "scripts", "web-build-core.sh")], {
    cwd: repoRoot,
    stdio: "inherit",
  });
}

mkdirSync(dstDir, { recursive: true });
for (const file of files) {
  copyFileSync(join(srcDir, file), join(dstDir, file));
}
