#!/usr/bin/env node
// Generates src/generated/catalog.ts from crates/killjoy-catalog/data/catalog.json.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const extRoot = path.resolve(here, "..");
const catalogJsonPath = path.resolve(extRoot, "../crates/killjoy-catalog/data/catalog.json");
const outDir = path.join(extRoot, "src", "generated");
const outPath = path.join(outDir, "catalog.ts");

const raw = JSON.parse(fs.readFileSync(catalogJsonPath, "utf8"));

/** @type {Record<string, string>} */
const domainToService = {};
/** @type {Record<string, string>} */
const serviceCategory = {};

for (const [service, entry] of Object.entries(raw.services ?? {})) {
  serviceCategory[service] = entry.category;
  for (const domain of entry.domains ?? []) {
    domainToService[domain.toLowerCase()] = service;
  }
}

/** @type {Record<string, Record<string, { paths: string[]; hideSelectors: string[] }>>} */
const sectionPatterns = {};
for (const [service, sections] of Object.entries(raw.section_patterns ?? {})) {
  sectionPatterns[service] = {};
  for (const [section, pattern] of Object.entries(sections)) {
    sectionPatterns[service][section] = {
      paths: pattern.paths ?? [],
      hideSelectors: pattern.hide_selectors ?? [],
    };
  }
}

const source = `// AUTO-GENERATED from crates/killjoy-catalog/data/catalog.json. Do not edit by hand.

export interface SectionPatternData {
  readonly paths: readonly string[];
  readonly hideSelectors: readonly string[];
}

export const CATALOG_VERSION: number = ${JSON.stringify(raw.version)};

export const DOMAIN_TO_SERVICE: Readonly<Record<string, string>> = ${JSON.stringify(domainToService, null, 2)};

export const SERVICE_CATEGORY: Readonly<Record<string, string>> = ${JSON.stringify(serviceCategory, null, 2)};

export const SECTION_PATTERNS: Readonly<Record<string, Readonly<Record<string, SectionPatternData>>>> = ${JSON.stringify(sectionPatterns, null, 2)};
`;

fs.mkdirSync(outDir, { recursive: true });
fs.writeFileSync(outPath, source, "utf8");
console.log(`Generated ${path.relative(extRoot, outPath)} (catalog v${raw.version})`);
