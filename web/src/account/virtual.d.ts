// Provided by the app build (see vite.config.ts).

declare module 'virtual:killjoy-wasm' {
  /** Where the core's WebAssembly is served from. */
  export const url: string;
  /** Its subresource integrity hash, `sha384-…`. */
  export const integrity: string;
}

declare module 'virtual:killjoy-build' {
  /** The version from package.json and the git commit the page was built from. */
  export const version: string;
  export const commit: string;
  /** The relays this build may talk to; the page's CSP allows only these. The first is the default. */
  export const relays: string[];
  /** The accounts service base URL this build uses for sign-in links. */
  export const accountsUrl: string;
}
