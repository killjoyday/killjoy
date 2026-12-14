#!/usr/bin/env node
// Uploads (and optionally submits for review) Killjoy's packaged Chromium extension
// to the Chrome Web Store using Chrome Web Store API v2.
//
// API documentation (checked against developer.chrome.com):
//   - Overview & OAuth2 flow: https://developer.chrome.com/docs/webstore/using-api
//   - Upload & publish v2 reference:
//     https://developer.chrome.com/docs/webstore/api/reference/rest/v2/media/upload
//     https://developer.chrome.com/docs/webstore/api/reference/rest/v2/publishers.items/fetchStatus
//     https://developer.chrome.com/docs/webstore/api/reference/rest/v2/publishers.items/publish
//
// Required environment variables (never printed or logged):
//   CWS_PUBLISHER_ID   Chrome Web Store publisher ID (Developer Dashboard -> Publisher -> Settings)
//   CWS_EXTENSION_ID   32-character Chrome Web Store item / extension ID
// Supply CWS_ACCESS_TOKEN (short-lived token) or all three OAuth values below.
//   CWS_CLIENT_ID      Google OAuth2 client ID
//   CWS_CLIENT_SECRET  Google OAuth2 client secret
//   CWS_REFRESH_TOKEN  Google OAuth2 refresh token scoped to chromewebstore
//
// Usage:
//   node extension/scripts/publish-chrome.mjs [--zip path/to/zip] [--publish]
//   node extension/scripts/publish-chrome.mjs --status
//
// Without `--publish`, uploads a draft only and stops. With `--publish`, submits
// the uploaded draft for Chrome Web Store review (`DEFAULT_PUBLISH`).
// With `--status`, calls `fetchStatus` and prints the item's state, version,
// and public key (not a secret) so it can be copied into `CHROMIUM_PUBLIC_KEY`.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const extRoot = path.resolve(here, "..");
const pkg = JSON.parse(fs.readFileSync(path.join(extRoot, "package.json"), "utf8"));

const OAUTH_TOKEN_URL = "https://oauth2.googleapis.com/token";
const CWS_API_BASE = "https://chromewebstore.googleapis.com";
const POLL_INTERVAL_MS = 2_000;
const POLL_TIMEOUT_MS = 120_000;

const OAUTH_ENV = [
  "CWS_CLIENT_ID",
  "CWS_CLIENT_SECRET",
  "CWS_REFRESH_TOKEN",
];

export function parseArgs(argv) {
  let zipPath = path.join(extRoot, "dist", `killjoy-chromium-${pkg.version}.zip`);
  let publish = false;
  let status = false;
  let zipExplicit = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--publish") {
      publish = true;
    } else if (arg === "--status") {
      status = true;
    } else if (arg === "--zip") {
      const next = argv[i + 1];
      if (!next) {
        throw new Error("--zip requires a path argument.");
      }
      zipPath = path.resolve(next);
      zipExplicit = true;
      i += 1;
    } else if (arg === "-h" || arg === "--help") {
      console.log(
        "Usage:\n" +
          "  node extension/scripts/publish-chrome.mjs [--zip <path>] [--publish]\n" +
          "  node extension/scripts/publish-chrome.mjs --status\n" +
          "Required env: " +
          REQUIRED_ENV.join(", ")
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (status && publish) {
    throw new Error("--status cannot be combined with --publish.");
  }
  if (status && zipExplicit) {
    throw new Error("--status cannot be combined with --zip.");
  }
  return { zipPath, publish, status };
}

function formatRevision(rev) {
  if (!rev || typeof rev !== "object") return "none";
  const state = typeof rev.state === "string" && rev.state ? rev.state : "unknown";
  const channels = Array.isArray(rev.distributionChannels) ? rev.distributionChannels : [];
  const versions = channels
    .map((ch) => {
      if (!ch || typeof ch !== "object") return null;
      const v = typeof ch.crxVersion === "string" && ch.crxVersion ? ch.crxVersion : null;
      const pct = typeof ch.deployPercentage === "number" ? `${ch.deployPercentage}%` : null;
      if (v && pct) return `${v} (${pct})`;
      return v ?? pct;
    })
    .filter(Boolean);
  return versions.length > 0 ? `${state} (version ${versions.join(", ")})` : state;
}

export function formatStatusOutput(data, fallbackExtensionId = "") {
  const itemId = typeof data?.itemId === "string" && data.itemId ? data.itemId : fallbackExtensionId;
  const published = formatRevision(data?.publishedItemRevisionStatus);
  const submitted = formatRevision(data?.submittedItemRevisionStatus);
  const lines = [
    `Item ID:          ${itemId || "unknown"}`,
    `Published:        ${published}`,
    `Submitted/draft:  ${submitted}`,
  ];
  if (typeof data?.lastAsyncUploadState === "string" && data.lastAsyncUploadState) {
    lines.push(`Last upload:      ${data.lastAsyncUploadState}`);
  }
  if (typeof data?.publicKey === "string" && data.publicKey.trim()) {
    lines.push(`Public key:       ${data.publicKey.trim()}`);
  } else {
    lines.push("Public key:       (not returned by fetchStatus)");
  }
  return lines.join("\n");
}

function readConfig(env) {
  const required = ["CWS_PUBLISHER_ID", "CWS_EXTENSION_ID"];
  const accessToken = env.CWS_ACCESS_TOKEN?.trim();
  if (!accessToken) required.push(...OAUTH_ENV);
  const missing = required.filter((name) => !env[name] || !env[name].trim());
  if (missing.length > 0) {
    throw new Error(
      `Missing required Chrome Web Store environment variable(s): ${missing.join(", ")}.\n` +
        "Set them in the environment or GitHub Actions environment secrets (never commit them)."
    );
  }
  return {
    publisherId: env.CWS_PUBLISHER_ID.trim(),
    extensionId: env.CWS_EXTENSION_ID.trim(),
    accessToken,
    clientId: env.CWS_CLIENT_ID?.trim(),
    clientSecret: env.CWS_CLIENT_SECRET?.trim(),
    refreshToken: env.CWS_REFRESH_TOKEN?.trim(),
  };
}

async function exchangeRefreshToken(cfg) {
  const body = new URLSearchParams({
    client_id: cfg.clientId,
    client_secret: cfg.clientSecret,
    refresh_token: cfg.refreshToken,
    grant_type: "refresh_token",
  });
  const res = await fetch(OAUTH_TOKEN_URL, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok || typeof data.access_token !== "string") {
    const code = typeof data.error === "string" ? data.error : `HTTP ${res.status}`;
    throw new Error(`OAuth2 token exchange failed (${code}). Check CWS_CLIENT_ID, CWS_CLIENT_SECRET, and CWS_REFRESH_TOKEN.`);
  }
  return data.access_token;
}

async function uploadZip(cfg, accessToken, zipBytes) {
  const url = `${CWS_API_BASE}/upload/v2/publishers/${encodeURIComponent(cfg.publisherId)}/items/${encodeURIComponent(cfg.extensionId)}:upload`;
  const res = await fetch(url, {
    method: "POST",
    headers: {
      authorization: `Bearer ${accessToken}`,
      "content-type": "application/zip",
    },
    body: zipBytes,
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const msg = data?.error?.message ?? JSON.stringify(data);
    throw new Error(`Chrome Web Store upload failed (HTTP ${res.status}): ${msg}`);
  }
  return data;
}

async function fetchStatus(cfg, accessToken) {
  const url = `${CWS_API_BASE}/v2/publishers/${encodeURIComponent(cfg.publisherId)}/items/${encodeURIComponent(cfg.extensionId)}:fetchStatus`;
  const res = await fetch(url, {
    method: "GET",
    headers: { authorization: `Bearer ${accessToken}` },
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const msg = data?.error?.message ?? JSON.stringify(data);
    throw new Error(`Chrome Web Store fetchStatus failed (HTTP ${res.status}): ${msg}`);
  }
  return data;
}

async function waitForUpload(cfg, accessToken, initial) {
  let state = initial.uploadState;
  if (state === "SUCCEEDED") return initial;
  if (state === "FAILED") {
    throw new Error(`Chrome Web Store rejected upload: ${JSON.stringify(initial)}`);
  }
  const deadline = Date.now() + POLL_TIMEOUT_MS;
  while (Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, POLL_INTERVAL_MS));
    const status = await fetchStatus(cfg, accessToken);
    state = status.lastAsyncUploadState ?? status.uploadState;
    if (state === "SUCCEEDED") return status;
    if (state === "FAILED") {
      throw new Error(`Chrome Web Store async upload failed: ${JSON.stringify(status)}`);
    }
  }
  throw new Error(`Timed out waiting for Chrome Web Store upload to complete (last state: ${state})`);
}

async function publishDraft(cfg, accessToken) {
  const url = `${CWS_API_BASE}/v2/publishers/${encodeURIComponent(cfg.publisherId)}/items/${encodeURIComponent(cfg.extensionId)}:publish`;
  const res = await fetch(url, {
    method: "POST",
    headers: {
      authorization: `Bearer ${accessToken}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({ publishType: "DEFAULT_PUBLISH" }),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) {
    const msg = data?.error?.message ?? JSON.stringify(data);
    throw new Error(`Chrome Web Store publish failed (HTTP ${res.status}): ${msg}`);
  }
  return data;
}

function report(data) {
  if (process.env.GITHUB_ACTIONS) {
    const { publishedItemRevisionStatus, submittedItemRevisionStatus, lastAsyncUploadState } = data;
    fs.writeFileSync("chrome.json", JSON.stringify({
      publishedItemRevisionStatus, submittedItemRevisionStatus, lastAsyncUploadState,
    }));
  }
}

export function alreadySubmitted(status, version) {
  const matches = (revision) => revision?.distributionChannels?.some(ch => ch.crxVersion === version);
  if (matches(status.publishedItemRevisionStatus)) return true;
  const pending = status.submittedItemRevisionStatus;
  if (!pending || ["REJECTED", "CANCELLED"].includes(pending.state)) return false;
  if (matches(pending) && ["PENDING_REVIEW", "STAGED"].includes(pending.state)) return true;
  throw new Error("Another Chrome review is pending. Retry after it clears.");
}

async function main() {
  const { zipPath, publish, status } = parseArgs(process.argv.slice(2));
  const cfg = readConfig(process.env);

  if (status) {
    const accessToken = cfg.accessToken ?? await exchangeRefreshToken(cfg);
    const itemStatus = await fetchStatus(cfg, accessToken);
    report(itemStatus);
    console.log(formatStatusOutput(itemStatus, cfg.extensionId));
    return;
  }

  if (!fs.existsSync(zipPath)) {
    throw new Error(
      `Extension package not found at ${zipPath}. Run \`pnpm --dir extension run package\` first.`
    );
  }
  const zipBytes = fs.readFileSync(zipPath);
  if (zipBytes.length < 22 || zipBytes.readUInt32LE(0) !== 0x04034b50) {
    throw new Error(`File at ${zipPath} is not a valid ZIP archive.`);
  }

  console.log(
    `Uploading ${path.basename(zipPath)} (${zipBytes.length} bytes) to Chrome Web Store item ${cfg.extensionId}…`
  );
  const accessToken = cfg.accessToken ?? await exchangeRefreshToken(cfg);
  if (publish) {
    const before = await fetchStatus(cfg, accessToken);
    report(before);
    if (alreadySubmitted(before, pkg.version)) {
      console.log("This version is already published or submitted.");
      return;
    }
  }
  const uploaded = await uploadZip(cfg, accessToken, zipBytes);
  const finalUpload = await waitForUpload(cfg, accessToken, uploaded);
  console.log(
    `Upload succeeded (crxVersion=${finalUpload.crxVersion ?? uploaded.crxVersion ?? "unknown"}, state=${finalUpload.uploadState ?? finalUpload.lastAsyncUploadState ?? "SUCCEEDED"}).`
  );

  if (!publish) {
    console.log("Draft uploaded only (--publish was not passed). Review and submit in the Chrome Web Store Developer Dashboard, or re-run with --publish.");
    return;
  }

  console.log(`Submitting item ${cfg.extensionId} for Chrome Web Store review…`);
  const published = await publishDraft(cfg, accessToken);
  report(await fetchStatus(cfg, accessToken));
  if (!["PENDING_REVIEW", "STAGED", "PUBLISHED"].includes(published.state)) {
    throw new Error(`Unexpected Chrome publish state: ${published.state}`);
  }
  console.log(`Publish request accepted (state=${published.state ?? "submitted"}).`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  });
}
