// Loads the killjoy-web WebAssembly core from a statically imported .wasm module.
// Cloudflare Workers cannot compile fetched Wasm bytes at runtime, so we bind
// the precompiled WebAssembly.Module synchronously via wasm-bindgen's initSync.

import { Account, initSync, lookup_catalog } from "./core/generated/killjoy_web.js";
import wasmModule from "./core/generated/killjoy_web_bg.wasm";

let initialized = false;

export function loadCore(): void {
  if (initialized) return;
  initSync({ module: wasmModule });
  initialized = true;
}

export const MODEL_VERSION = 4;

export { Account, lookup_catalog };
