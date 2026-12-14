#!/usr/bin/env node
// Builds and packages deterministic store zip archives for Chromium and Firefox:
//   dist/killjoy-chromium-<version>.zip  (no manifest `key`)
//   dist/killjoy-chromium-<version>-unpacked.zip  (pinned key)
//   dist/killjoy-firefox-<version>.zip
//
// Entries are sorted lexicographically by POSIX path with fixed timestamps
// (2026-01-01 00:00:00 UTC) and fixed file permissions (0644), so consecutive
// runs over the same inputs produce byte-identical archives.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { buildTarget, distRoot, extRoot, pkg } from "./build.mjs";

// Fixed MS-DOS date/time for 2026-01-01 00:00:00 UTC.
const FIXED_DOS_TIME = 0;
const FIXED_DOS_DATE = ((2026 - 1980) << 9) | (1 << 5) | 1;
const EXTERNAL_ATTR_0644 = (0o100644 << 16) >>> 0;

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    c = CRC_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

function collectFiles(rootDir) {
  const files = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile()) {
        const rel = path.relative(rootDir, full).split(path.sep).join("/");
        files.push({ rel, full });
      }
    }
  };
  walk(rootDir);
  files.sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
  return files;
}

function createDeterministicZip(sourceDir, outZipPath) {
  const files = collectFiles(sourceDir);
  const localParts = [];
  const centralParts = [];
  const stats = [];
  let offset = 0;

  for (const { rel, full } of files) {
    const raw = fs.readFileSync(full);
    const deflated = zlib.deflateRawSync(raw, { level: 9 });
    const useDeflate = deflated.length < raw.length;
    const payload = useDeflate ? deflated : raw;
    const method = useDeflate ? 8 : 0;
    const checksum = crc32(raw);
    const nameBuf = Buffer.from(rel, "utf8");

    const local = Buffer.alloc(30 + nameBuf.length);
    local.writeUInt32LE(0x04034b50, 0); // Local file header signature
    local.writeUInt16LE(20, 4); // Version needed to extract (2.0)
    local.writeUInt16LE(0x0800, 6); // UTF-8 filename flag
    local.writeUInt16LE(method, 8);
    local.writeUInt16LE(FIXED_DOS_TIME, 10);
    local.writeUInt16LE(FIXED_DOS_DATE, 12);
    local.writeUInt32LE(checksum, 14);
    local.writeUInt32LE(payload.length, 18);
    local.writeUInt32LE(raw.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28); // Extra field length
    nameBuf.copy(local, 30);

    const central = Buffer.alloc(46 + nameBuf.length);
    central.writeUInt32LE(0x02014b50, 0); // Central directory header signature
    central.writeUInt16LE((3 << 8) | 20, 4); // Version made by: Unix, 2.0
    central.writeUInt16LE(20, 6); // Version needed to extract
    central.writeUInt16LE(0x0800, 8); // UTF-8 filename flag
    central.writeUInt16LE(method, 10);
    central.writeUInt16LE(FIXED_DOS_TIME, 12);
    central.writeUInt16LE(FIXED_DOS_DATE, 14);
    central.writeUInt32LE(checksum, 16);
    central.writeUInt32LE(payload.length, 20);
    central.writeUInt32LE(raw.length, 24);
    central.writeUInt16LE(nameBuf.length, 28);
    central.writeUInt16LE(0, 30); // Extra length
    central.writeUInt16LE(0, 32); // Comment length
    central.writeUInt16LE(0, 34); // Disk number start
    central.writeUInt16LE(0, 36); // Internal file attributes
    central.writeUInt32LE(EXTERNAL_ATTR_0644, 38);
    central.writeUInt32LE(offset, 42);
    nameBuf.copy(central, 46);

    localParts.push(local, payload);
    centralParts.push(central);
    offset += local.length + payload.length;
    stats.push({ rel, rawSize: raw.length, compressedSize: payload.length });
  }

  const centralDir = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0); // End of central directory signature
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(files.length, 8);
  eocd.writeUInt16LE(files.length, 10);
  eocd.writeUInt32LE(centralDir.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  const zipBuf = Buffer.concat([...localParts, centralDir, eocd]);
  fs.writeFileSync(outZipPath, zipBuf);

  const sha256 = crypto.createHash("sha256").update(zipBuf).digest("hex");
  stats.sort((a, b) => b.compressedSize - a.compressedSize || b.rawSize - a.rawSize);
  return { zipPath: outZipPath, bytes: zipBuf.length, sha256, stats };
}

function fmtSize(bytes) {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MiB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
  return `${bytes} B`;
}

async function main() {
  const chromiumDir = await buildTarget("chromium", { store: true, outDirName: "chromium-store" });
  const firefoxDir = await buildTarget("firefox", { store: true, outDirName: "firefox" });

  const targets = [
    {
      label: "Chromium (unpacked)",
      dir: await buildTarget("chromium", { store: false, outDirName: "chromium" }),
      zip: path.join(distRoot, `killjoy-chromium-${pkg.version}-unpacked.zip`),
    },
    {
      label: "Chromium (store)",
      dir: chromiumDir,
      zip: path.join(distRoot, `killjoy-chromium-${pkg.version}.zip`),
    },
    {
      label: "Firefox (AMO)",
      dir: firefoxDir,
      zip: path.join(distRoot, `killjoy-firefox-${pkg.version}.zip`),
    },
  ];

  for (const t of targets) {
    const res = createDeterministicZip(t.dir, t.zip);
    console.log(
      `\n${t.label}: ${path.relative(extRoot, res.zipPath)} (${fmtSize(res.bytes)}, ${res.bytes} bytes, sha256=${res.sha256})`
    );
    console.log("  Largest files (compressed / uncompressed):");
    for (const f of res.stats.slice(0, 8)) {
      console.log(
        `    ${f.rel.padEnd(32)} ${fmtSize(f.compressedSize).padStart(10)} / ${fmtSize(f.rawSize).padStart(10)}`
      );
    }
  }
}

await main();
