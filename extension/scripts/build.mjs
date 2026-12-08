#!/usr/bin/env node
// Builds Manifest V3 extension bundles for Chromium and Firefox into
// dist/chromium and dist/firefox (plus dist/chromium-store when --store is set).
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as esbuild from "esbuild";

const here = path.dirname(fileURLToPath(import.meta.url));
export const extRoot = path.resolve(here, "..");
export const distRoot = path.join(extRoot, "dist");
export const pkg = JSON.parse(fs.readFileSync(path.join(extRoot, "package.json"), "utf8"));

// Deterministic RSA-2048 SPKI public key pinning the unpacked Chromium
// development extension ID to `fcpddjdedcmfnjfmnoobmnnpjonodbjp` (matching
// DEV_CHROMIUM_EXTENSION_ID in crates/mast-cli/src/browser.rs).
//
// Store packages MUST omit `key` (Chrome Web Store rejects uploads containing a
// manifest `key`). After the first Chrome Web Store upload, replace this value
// with the store's public key (printed by `node extension/scripts/publish-chrome.mjs --status`,
// or under Developer Dashboard -> Package -> "View public key") so unpacked
// development builds share the store ID.
const CHROMIUM_PUBLIC_KEY =
  "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAu24PFM5qWQcVw8wi0DoJZbzTuA+7N7eBfY6IdGqn1TkM+yuWHIR53Vw3/4wB/u7eiL383y+sJqzsNX58OxD3qIR8/2RnbmeElXroLtNxKnXHU/vMd82wMPtVT3SjVIaZXKFrniwCbySRA0aKi7Tl8zuBgQ5UB1McBB2V8V4T7+kNHKyAbT8ay+eldRVEhRA+zSZodYKoRHMTNpK3rlgYljVP/OXAZz6eSXUBWiPwUqBouRmyk/5WVR5yOUrnpsF4tnxzdUND42C8rxJNtiOPnZIC+iISRdKiiV9uUVcC+PoTZF0Frvwvpx8GmRH2mqXJE10pOj/dcOiVk7A5OF/aCwIDAQAB";

const FIREFOX_GECKO_ID = "mast-extension@mast.dev";
const EXPECTED_CSP = "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'";

// Every permission is actively used by background.ts:
// - nativeMessaging: probes and talks to `dev.mast.native_host` when mastd is installed
// - tabs: active tab URL/title/audible state, redirect to blocked.html, restore on lift
// - webNavigation: early navigation & SPA route detection, frame cleanup for video watching
// - idle: OS active/idle/locked state for Mast's tracker
// - alarms: periodic MV3 worker wake-up for ticks, heartbeats, and service probe
// - storage: persisted mode state, cached restrictions in service mode, settings
const COMMON_PERMISSIONS = [
  "nativeMessaging",
  "tabs",
  "webNavigation",
  "idle",
  "alarms",
  "storage",
];

// The icons and mark.svg are written by scripts/icons.mjs at the top of the
// repository. CSS for app, popup, and blocked is emitted by esbuild from the
// entry points' imports so shared styles and the local font travel together.
export const ICON_SIZES = [16, 32, 48, 128];
const STATIC_FILES = [
  "app.html",
  "popup.html",
  "blocked.html",
  "mark.svg",
  ...ICON_SIZES.map((size) => `icon-${size}.png`),
];

export function makeManifest(target, { store = false } = {}) {
  const base = {
    manifest_version: 3,
    name: "Mast Screen Time",
    version: pkg.version,
    // 130 characters (Chrome Web Store limit is 132), matching design/extension/store/listing.md.
    description:
      "Set screen time limits, schedules, and website rules you can't impulsively bypass, on this browser alone or synced across devices.",
    homepage_url: "https://mast.day",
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
    // Extension pages (`app.html`, `blocked.html`, `popup.html`) are intentionally
    // NOT listed in `web_accessible_resources`: redirects from background.ts use
    // `tabs.update`, and web pages must never be able to frame or probe them.
    content_security_policy: {
      extension_pages: EXPECTED_CSP,
    },
  };

  if (target === "chromium") {
    return {
      ...base,
      ...(store ? {} : { key: CHROMIUM_PUBLIC_KEY }),
      minimum_chrome_version: "120",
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
        // Mozilla's built-in data collection consent schema treats any data
        // transmitted outside the local browser as data collection, even when
        // end-to-end encrypted (`extensionworkshop.com`, Firefox 140+).
        // When the person links a Mast account, this extension transmits:
        // - `authenticationInfo`: sealed account key bundles during pairing or
        //   `accounts.mast.day` sign-in/attach (never website passwords or PINs);
        // - `browsingActivity`: encrypted usage intervals (domains, catalogue
        //   sections, and page titles stripped in private windows);
        // - `locationInfo`: user-typed place definitions (point/radius or Wi-Fi
        //   SSID on the Places screen) synced as encrypted rule events; the
        //   extension itself never reads GPS, IP geolocation, or Wi-Fi SSIDs;
        // - `websiteActivity`: audible/visible video playback state and
        //   user-entered intent or unlock notes.
        // In standalone browser-only mode nothing leaves the browser (except an
        // optional unauthenticated time check if turned on), and in desktop-
        // service mode data goes only to the local native host over stdio.
        // Declaring all four under `required` matches the Chrome Web Store
        // privacy form (`design/extension/store/privacy-practices.md`) and
        // ensures upfront consent for cross-device sync.
        data_collection_permissions: {
          required: [
            "authenticationInfo",
            "browsingActivity",
            "locationInfo",
            "websiteActivity",
          ],
        },
      },
    },
  };
}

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

/**
 * Verifies that a built extension directory satisfies store & security
 * invariants: no remote scripts/styles/fonts/WASM, exact CSP, no
 * `web_accessible_resources`, no source maps, and `key` omitted in store builds.
 */
export function auditBuiltBundle(dir, { target, store = false } = {}) {
  const errors = [];
  const manifestPath = path.join(dir, "manifest.json");
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));

  if (manifest.manifest_version !== 3) {
    errors.push(`manifest_version must be 3, got ${manifest.manifest_version}`);
  }
  if (typeof manifest.description !== "string" || manifest.description.length > 132) {
    errors.push(`manifest description exceeds 132 chars (${manifest.description?.length})`);
  }
  if (manifest.content_security_policy?.extension_pages !== EXPECTED_CSP) {
    errors.push(
      `unexpected CSP: ${manifest.content_security_policy?.extension_pages} (expected ${EXPECTED_CSP})`
    );
  }
  if (manifest.web_accessible_resources && manifest.web_accessible_resources.length > 0) {
    errors.push("web_accessible_resources must be absent/empty so web pages cannot frame extension pages");
  }
  if (target === "chromium") {
    if (store && "key" in manifest) {
      errors.push("Chromium store manifest must omit `key`");
    }
    if (!store && !manifest.key) {
      errors.push("Chromium unpacked dev manifest should include pinned `key`");
    }
    if (!manifest.minimum_chrome_version) {
      errors.push("Chromium manifest must set minimum_chrome_version");
    }
  }
  if (target === "firefox") {
    const req = manifest.browser_specific_settings?.gecko?.data_collection_permissions?.required;
    if (!Array.isArray(req) || req.length === 0 || req.includes("none")) {
      errors.push("Firefox data_collection_permissions.required must accurately declare synced data");
    }
  }
  for (const size of ICON_SIZES) {
    const iconFile = manifest.icons?.[String(size)];
    if (!iconFile || !fs.existsSync(path.join(dir, iconFile))) {
      errors.push(`missing icon ${size}: ${iconFile}`);
    }
  }

  const walk = (base) => {
    const out = [];
    for (const entry of fs.readdirSync(base, { withFileTypes: true })) {
      const full = path.join(base, entry.name);
      if (entry.isDirectory()) out.push(...walk(full));
      else out.push(full);
    }
    return out;
  };

  for (const full of walk(dir)) {
    const rel = path.relative(dir, full);
    if (rel.endsWith(".map") || rel.includes(".test.") || rel.includes("standin")) {
      errors.push(`disallowed build artifact in bundle: ${rel}`);
    }
    const ext = path.extname(rel).toLowerCase();
    if (ext === ".html") {
      const html = fs.readFileSync(full, "utf8");
      if (/<script\b[^>]*\bsrc\s*=\s*["']?(?:https?:)?\/\//i.test(html)) {
        errors.push(`remote script reference in ${rel}`);
      }
      if (/<script\b(?![^>]*\bsrc\s*=)/i.test(html)) {
        errors.push(`inline <script> block in ${rel}`);
      }
      if (/<link\b[^>]*\bhref\s*=\s*["']?(?:https?:)?\/\//i.test(html)) {
        errors.push(`remote <link> stylesheet/font reference in ${rel}`);
      }
      if (/\bsrc\s*=\s*["']?(?:https?:)?\/\//i.test(html)) {
        errors.push(`remote src attribute in ${rel}`);
      }
    } else if (ext === ".css") {
      const css = fs.readFileSync(full, "utf8");
      if (/@import\b[^;]*(?:https?:)?\/\//i.test(css)) {
        errors.push(`remote @import in ${rel}`);
      }
      if (/url\(\s*["']?(?:https?:)?\/\//i.test(css)) {
        errors.push(`remote url() asset in ${rel}`);
      }
    } else if (ext === ".js") {
      const js = fs.readFileSync(full, "utf8");
      if (/\bimport\s*\(\s*["'`](?:https?:)?\/\//i.test(js)) {
        errors.push(`remote dynamic import() in ${rel}`);
      }
      if (/\bimportScripts\s*\(\s*["'`](?:https?:)?\/\//i.test(js)) {
        errors.push(`remote importScripts() in ${rel}`);
      }
      if (/https?:\/\/[^\s"'`]+\.wasm\b/i.test(js)) {
        errors.push(`remote .wasm URL in ${rel}`);
      }
      if (/\beval\s*\(/.test(js)) {
        errors.push(`eval() call in ${rel}`);
      }
    }
  }

  if (errors.length > 0) {
    throw new Error(`Bundle audit failed for ${path.relative(extRoot, dir)}:\n- ${errors.join("\n- ")}`);
  }
  return manifest;
}

export async function buildTarget(target, { store = false, outDirName = null } = {}) {
  const dirName = outDirName ?? (target === "chromium" && store ? "chromium-store" : target);
  const outDir = path.join(distRoot, dirName);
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

  const manifest = makeManifest(target, { store });
  fs.writeFileSync(
    path.join(outDir, "manifest.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
    "utf8"
  );

  auditBuiltBundle(outDir, { target, store });
  console.log(`Built ${target}${store ? " (store)" : ""} extension in ${path.relative(extRoot, outDir)}`);
  return outDir;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const store = process.argv.includes("--store");
  if (store) {
    await Promise.all([
      buildTarget("chromium", { store: true }),
      buildTarget("firefox", { store: true }),
    ]);
  } else {
    await Promise.all([buildTarget("chromium"), buildTarget("firefox")]);
  }
}
