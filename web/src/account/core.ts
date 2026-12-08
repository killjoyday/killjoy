// Loads the account's core: the Rust model compiled to WebAssembly
// (crates/killjoy-web). The module is fetched with its hash checked, like the
// page's scripts, so a host can't swap it for another without the page
// noticing. `virtual:killjoy-wasm` is provided by the app build (vite.config.ts).

import init, { Account } from '../core/generated/killjoy_web.js';
import { integrity, url } from 'virtual:killjoy-wasm';

let loading: Promise<void> | null = null;

/** Loads the module once. */
export function loadCore(): Promise<void> {
  loading ??= init({ module_or_path: fetch(url, { integrity, credentials: 'omit' }) }).then(() => undefined);
  return loading;
}

export { Account };
