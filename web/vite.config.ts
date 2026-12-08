import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { Plugin } from 'vite';
import { defineConfig } from 'vitest/config';

// Two builds from one source:
//
// - The dashboard a device serves (`pnpm build`): `build/`, embedded into
//   killjoyd (crates/killjoy-api/build.rs), talking to the local API.
// - The web app (`pnpm build:app`): `build-app/`, static files to host
//   anywhere, reading the account through the relay. See docs/web-app.md.

// The demo server (`pnpm demo`, or the `dashboard-demo` example) listens here.
const demo = process.env.KILLJOY_DEMO_URL ?? 'http://127.0.0.1:47311';

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url));
const sha384 = (bytes: Buffer | string | Uint8Array) => `sha384-${createHash('sha384').update(bytes).digest('base64')}`;

function parseRelays(value: string): string[] {
  const list = value
    .split(',')
    .map((r) => r.trim().replace(/\/+$/, ''))
    .filter(Boolean);
  for (const r of list) new URL(r); // Fails the build on a malformed entry.
  return list;
}

/** The relays the web app offers when a browser joins. Its CSP allows these and the kept ones. */
const relays = () => parseRelays(process.env.KILLJOY_RELAYS ?? 'https://relay.killjoy.day');

/** The accounts service URL used for sign-in links. */
const accountsUrl = (): string => {
  const url = (process.env.KILLJOY_ACCOUNTS_URL ?? 'https://accounts.killjoy.day').trim().replace(/\/+$/, '');
  new URL(url); // Fails the build on a malformed entry.
  return url;
};

/**
 * Relays the page no longer offers but may still talk to (`KILLJOY_RELAYS_KEPT`),
 * so a browser that joined through an address a relay used to have keeps working.
 */
const keptRelays = () => parseRelays(process.env.KILLJOY_RELAYS_KEPT ?? '');

function commit(): string {
  if (process.env.KILLJOY_COMMIT) return process.env.KILLJOY_COMMIT;
  try {
    return execFileSync('git', ['rev-parse', 'HEAD'], { cwd: here('.'), encoding: 'utf8' }).trim();
  } catch {
    return 'unknown';
  }
}

function version(): string {
  const cargo = readFileSync(here('../Cargo.toml'), 'utf8');
  return /\[workspace\.package\][^[]*?version\s*=\s*"([^"]+)"/.exec(cargo)?.[1] ?? '0.0.0';
}

/** The page's Content Security Policy. Nothing inline, nothing from another origin but the relays and accounts service. */
function csp(relayList: string[], accounts: string, headers: boolean): string {
  const connect = [
    ...relayList.flatMap((r) => {
      const url = new URL(r);
      const ws = `${url.protocol === 'https:' ? 'wss:' : 'ws:'}//${url.host}`;
      return [url.origin, ws];
    }),
    new URL(accounts).origin,
  ];
  const uniqueConnect = [...new Set(connect)];
  return [
    "default-src 'none'",
    // WebAssembly needs 'wasm-unsafe-eval'; it allows compiling WebAssembly and nothing else.
    "script-src 'self' 'wasm-unsafe-eval'",
    "style-src 'self'",
    "img-src 'self'",
    "font-src 'self'",
    "manifest-src 'self'",
    `connect-src 'self' ${uniqueConnect.join(' ')}`,
    "base-uri 'none'",
    "form-action 'none'",
    "require-trusted-types-for 'script'",
    "trusted-types 'none'",
    // Only a header can say these; a <meta> policy ignores them.
    ...(headers ? ["frame-ancestors 'none'"] : []),
  ].join('; ');
}

/**
 * What the web app build adds: the core's WebAssembly with its hash, build
 * facts for the page to show, a strict CSP, subresource integrity on every
 * script and stylesheet, and a `_headers` file for hosts that read one.
 */
function webApp(): Plugin {
  const relayList = relays();
  const accounts = accountsUrl();
  // Every relay the page may reach: the ones it offers and the ones it keeps.
  const allowed = [...new Set([...relayList, ...keptRelays()])];
  const wasm = here('src/core/generated/killjoy_web_bg.wasm');
  return {
    name: 'killjoy-web-app',
    resolveId(id) {
      if (id === 'virtual:killjoy-wasm' || id === 'virtual:killjoy-build') return `\0${id}`;
      return null;
    },
    load(id) {
      if (id === '\0virtual:killjoy-wasm') {
        const integrity = sha384(readFileSync(wasm));
        return `import url from ${JSON.stringify(`${wasm}?url`)};\nexport { url };\nexport const integrity = ${JSON.stringify(integrity)};\n`;
      }
      if (id === '\0virtual:killjoy-build') {
        return [
          `export const version = ${JSON.stringify(version())};`,
          `export const commit = ${JSON.stringify(commit())};`,
          `export const relays = ${JSON.stringify(relayList)};`,
          `export const accountsUrl = ${JSON.stringify(accounts)};`,
        ].join('\n');
      }
      return null;
    },
    transformIndexHtml: {
      order: 'post',
      handler(html, context) {
        // The dev server injects inline scripts of its own, so only the build gets these.
        const bundle = context.bundle;
        if (!bundle) return html;
        const policy = `<meta http-equiv="Content-Security-Policy" content="${csp(allowed, accounts, false)}" />`;
        return (
          html
            .replace(/(<meta charset="utf-8" \/>)/, `$1\n    ${policy}`)
            // Every script and stylesheet the page loads gets its hash.
            .replace(/<(script|link)\b([^>]*?)\b(src|href)="\.\/([^"]+)"([^>]*)>/g, (tag, name: string, before: string, attr: string, path: string, after: string) => {
              const file = bundle[path];
              if (!file || /\bintegrity=/.test(tag)) return tag;
              const source = file.type === 'chunk' ? file.code : file.source;
              return `<${name}${before}${attr}="./${path}" integrity="${sha384(source)}"${after}>`;
            })
        );
      },
    },
    generateBundle() {
      this.emitFile({
        type: 'asset',
        fileName: '_headers',
        source: [
          '/*',
          `  Content-Security-Policy: ${csp(allowed, accounts, true)}`,
          '  X-Content-Type-Options: nosniff',
          '  Referrer-Policy: no-referrer',
          '  Cross-Origin-Opener-Policy: same-origin',
          // With COOP alone WebKit warns on every load that the page isn't
          // cross-origin isolated. Everything the page loads is its own, and
          // its fetches to the relay are CORS requests, so it can be.
          '  Cross-Origin-Embedder-Policy: require-corp',
          '  Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()',
          // `no-transform` tells whatever serves the page not to rewrite it.
          // Cloudflare, in front of a zone with Web Analytics on, otherwise
          // adds its beacon script to the HTML: the CSP stops it running,
          // but the page a browser gets no longer matches build.txt.
          '  Cache-Control: public, max-age=0, must-revalidate, no-transform',
          '',
        ].join('\n'),
      });
    },
  };
}

const app = defineConfig({
  root: here('app'),
  base: './',
  publicDir: here('app/public'),
  plugins: [webApp()],
  // Said here rather than left to tsconfig.json, which leaves the web app's
  // own code to tsconfig.app.json, so the transform wouldn't find it.
  oxc: { jsx: { runtime: 'automatic', importSource: 'preact' } },
  resolve: {
    alias: { '@killjoy/client': here('../sdk/ts/src/index.ts') },
  },
  build: {
    outDir: here('build-app'),
    emptyOutDir: true,
    target: 'es2022',
    assetsInlineLimit: 0,
    sourcemap: false,
    modulePreload: { polyfill: false },
  },
  server: {
    port: 5174,
    strictPort: true,
    fs: { allow: [here('.'), here('../sdk/ts')] },
  },
});

const dashboard = defineConfig({
  resolve: {
    alias: { '@killjoy/client': here('../sdk/ts/src/index.ts') },
  },
  build: {
    // Not `dist`: the build VM's sync skips directories named dist, and the
    // Rust build embeds this directory (see crates/killjoy-api/build.rs).
    outDir: 'build',
    emptyOutDir: true,
    target: 'es2022',
    assetsInlineLimit: 0,
    sourcemap: false,
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      // The loopback server refuses other origins, so the proxy drops the
      // development server's Origin and presents the demo's own Host.
      '/v1': {
        target: demo,
        changeOrigin: true,
        configure: (proxy) => {
          proxy.on('proxyReq', (request) => {
            request.removeHeader('origin');
            request.removeHeader('sec-fetch-site');
          });
        },
      },
    },
  },
  test: {
    include: ['src/**/*.test.ts', 'src/**/*.test.tsx'],
    environment: 'node',
  },
});

export default defineConfig(({ mode }) => (mode === 'app' ? app : dashboard));
