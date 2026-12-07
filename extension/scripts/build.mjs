#!/usr/bin/env node
// Builds Manifest V3 extension bundles for Chromium and Firefox into dist/chromium and dist/firefox.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as esbuild from "esbuild";

const here = path.dirname(fileURLToPath(import.meta.url));
const extRoot = path.resolve(here, "..");
const distRoot = path.join(extRoot, "dist");
const pkg = JSON.parse(fs.readFileSync(path.join(extRoot, "package.json"), "utf8"));

// Deterministic RSA-2048 SPKI public key pinning the unpacked Chromium extension
// ID to `fcpddjdedcmfnjfmnoobmnnpjonodbjp` (matching DEFAULT_CHROMIUM_EXTENSION_ID
// in crates/mast-cli/src/browser.rs).
const CHROMIUM_PUBLIC_KEY =
  "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAu24PFM5qWQcVw8wi0DoJZbzTuA+7N7eBfY6IdGqn1TkM+yuWHIR53Vw3/4wB/u7eiL383y+sJqzsNX58OxD3qIR8/2RnbmeElXroLtNxKnXHU/vMd82wMPtVT3SjVIaZXKFrniwCbySRA0aKi7Tl8zuBgQ5UB1McBB2V8V4T7+kNHKyAbT8ay+eldRVEhRA+zSZodYKoRHMTNpK3rlgYljVP/OXAZz6eSXUBWiPwUqBouRmyk/5WVR5yOUrnpsF4tnxzdUND42C8rxJNtiOPnZIC+iISRdKiiV9uUVcC+PoTZF0Frvwvpx8GmRH2mqXJE10pOj/dcOiVk7A5OF/aCwIDAQAB";

const FIREFOX_GECKO_ID = "mast-extension@mast.dev";

const COMMON_PERMISSIONS = [
  "nativeMessaging",
  "tabs",
  "webNavigation",
  "idle",
  "alarms",
  "storage",
];

function makeManifest(target) {
  const base = {
    manifest_version: 3,
    name: "Mast Screen Time",
    version: pkg.version,
    description:
      "Cross-device screen time: runs as a Mast device in this browser or reports to the local Mast desktop service.",
    permissions: COMMON_PERMISSIONS,
    icons: Object.fromEntries(ICON_SIZES.map((size) => [size, `icon-${size}.png`])),
    action: {
      default_title: "Mast Screen Time",
      default_popup: "popup.html",
      default_icon: { 16: "icon-16.png", 32: "icon-32.png" },
    },
    content_scripts: [
      {
        matches: ["http://*/*", "https://*/*"],
        js: ["content.js"],
        run_at: "document_start",
      },
      {
        // Every frame, so a video in an embedded player (a YouTube embed is
        // a cross-origin iframe) is seen. The same sites as above: no new
        // permission.
        matches: ["http://*/*", "https://*/*"],
        js: ["watch.js"],
        run_at: "document_start",
        all_frames: true,
      },
    ],
    content_security_policy: {
      extension_pages: "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'",
    },
  };

  if (target === "chromium") {
    return {
      ...base,
      key: CHROMIUM_PUBLIC_KEY,
      incognito: "spanning",
      background: {
        service_worker: "background.js",
        type: "module",
      },
    };
  }

  return {
    ...base,
    background: {
      scripts: ["background.js"],
      type: "module",
    },
    browser_specific_settings: {
      gecko: {
        id: FIREFOX_GECKO_ID,
        strict_min_version: "128.0",
        data_collection_permissions: {
          required: ["none"],
        },
      },
    },
  };
}

// The icons and mark.svg are written by scripts/icons.mjs at the top of the
// repository. CSS for app, popup, and blocked is emitted by esbuild from the
// entry points' imports so shared styles and the local font travel together.
const ICON_SIZES = [16, 32, 48, 128];
const STATIC_FILES = [
  "app.html",
  "popup.html",
  "blocked.html",
  "mark.svg",
  ...ICON_SIZES.map((size) => `icon-${size}.png`),
];

// Files imported from ../web/src would otherwise resolve preact and
// @preact/signals out of web/node_modules, bundling two runtimes.
const dedupePreactPlugin = {
  name: "dedupe-preact",
  setup(build) {
    build.onResolve({ filter: /^(preact(\/.*)?|@preact\/signals)$/ }, (args) => {
      if (args.resolveDir === extRoot) return null;
      return build.resolve(args.path, {
        kind: args.kind,
        resolveDir: extRoot,
      });
    });
  },
};

async function buildTarget(target) {
  const outDir = path.join(distRoot, target);
  fs.rmSync(outDir, { recursive: true, force: true });
  fs.mkdirSync(outDir, { recursive: true });

  await esbuild.build({
    entryPoints: {
      background: path.join(extRoot, "src", "background.ts"),
      app: path.join(extRoot, "src", "app.tsx"),
      popup: path.join(extRoot, "src", "popup.tsx"),
      blocked: path.join(extRoot, "src", "blocked.tsx"),
    },
    outdir: outDir,
    bundle: true,
    format: "esm",
    platform: "browser",
    target: target === "firefox" ? ["firefox128"] : ["chrome120"],
    jsx: "automatic",
    jsxImportSource: "preact",
    loader: { ".woff2": "file" },
    assetNames: "[name]",
    plugins: [dedupePreactPlugin],
    sourcemap: false,
    minify: false,
    define: {
      __MAST_TARGET__: JSON.stringify(target),
      __MAST_VERSION__: JSON.stringify(pkg.version),
    },
  });

  // Content scripts are not loaded as ES modules in MV3; rebuild them as IIFE.
  for (const name of ["content", "watch"]) {
  await esbuild.build({
    entryPoints: [path.join(extRoot, "src", `${name}.ts`)],
    outfile: path.join(outDir, `${name}.js`),
    bundle: true,
    format: "iife",
    platform: "browser",
    target: target === "firefox" ? ["firefox128"] : ["chrome120"],
    sourcemap: false,
    minify: false,
    define: {
      __MAST_TARGET__: JSON.stringify(target),
      __MAST_VERSION__: JSON.stringify(pkg.version),
    },
  });
  }

  for (const file of STATIC_FILES) {
    fs.copyFileSync(path.join(extRoot, "src", "ui", file), path.join(outDir, file));
  }

  const wasmSrc = path.join(extRoot, "src", "core", "generated", "mast_extension_bg.wasm");
  if (!fs.existsSync(wasmSrc)) {
    throw new Error(
      `Missing ${path.relative(extRoot, wasmSrc)}. Run \`pnpm run build:core\` (or \`bash scripts/extension-build-core.sh\`) first.`
    );
  }
  fs.copyFileSync(wasmSrc, path.join(outDir, "mast_extension_bg.wasm"));

  const manifest = makeManifest(target);
  fs.writeFileSync(
    path.join(outDir, "manifest.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
    "utf8"
  );
  console.log(`Built ${target} extension in ${path.relative(extRoot, outDir)}`);
}

await Promise.all([buildTarget("chromium"), buildTarget("firefox")]);
