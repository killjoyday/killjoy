// Maps browser URLs to registrable domains (using the bundled Public Suffix
// List via `tldts`) and catalogue services/sections generated from
// `crates/killjoy-catalog/data/catalog.json`.

import { parse as parseTld } from "tldts";
import {
  DOMAIN_TO_SERVICE,
  SECTION_PATTERNS,
  SERVICE_CATEGORY,
} from "./generated/catalog";

export interface ClassifiedUrl {
  /** Registrable domain (or a more specific catalogued host like `mail.google.com`). */
  domain: string | null;
  /** Catalogue service id if known (for example `"youtube"`). */
  service: string | null;
  /** Catalogue category id if known (for example `"video"`). */
  category: string | null;
  /** Catalogue section id within `service` if the URL path matches (for example `"shorts"`). */
  section: string | null;
}

const EMPTY: ClassifiedUrl = {
  domain: null,
  service: null,
  category: null,
  section: null,
};

/**
 * Classifies a tab URL into `{ domain, service, category, section }`.
 * Non-HTTP(S) URLs, IP literals, and `localhost` return all-null.
 */
export function classifyUrl(rawUrl: string | null | undefined): ClassifiedUrl {
  if (!rawUrl) return EMPTY;

  let parsedUrl: URL;
  try {
    parsedUrl = new URL(rawUrl);
  } catch {
    return EMPTY;
  }

  if (parsedUrl.protocol !== "http:" && parsedUrl.protocol !== "https:") {
    return EMPTY;
  }

  const hostname = parsedUrl.hostname.replace(/\.+$/, "").toLowerCase();
  if (!hostname) return EMPTY;

  const tld = parseTld(hostname, { allowPrivateDomains: true });
  if (tld.isIp || !tld.domain) {
    return EMPTY;
  }

  // Prefer a more-specific catalogued subdomain (e.g. `mail.google.com`,
  // `news.ycombinator.com`, `web.whatsapp.com`) over collapsing to the
  // registrable apex so the service identity is preserved.
  const catalogMatch = lookupCatalogHost(hostname, tld.domain);
  const domain = catalogMatch ? catalogMatch.matchedDomain : tld.domain;
  const service = catalogMatch ? catalogMatch.service : null;
  const category = service ? (SERVICE_CATEGORY[service] ?? null) : null;
  const section = service ? matchSection(service, parsedUrl.pathname) : null;

  return { domain, service, category, section };
}

function lookupCatalogHost(
  hostname: string,
  registrable: string
): { matchedDomain: string; service: string } | null {
  let rest = hostname;
  while (rest.length >= registrable.length) {
    const svc = DOMAIN_TO_SERVICE[rest];
    if (svc) {
      return { matchedDomain: rest, service: svc };
    }
    const dot = rest.indexOf(".");
    if (dot === -1) break;
    rest = rest.slice(dot + 1);
  }
  const direct = DOMAIN_TO_SERVICE[registrable];
  if (direct) {
    return { matchedDomain: registrable, service: direct };
  }
  return null;
}

/**
 * Matches a URL pathname against the generated catalogue section patterns for
 * a service. More specific paths are checked before root (`"/"`) so a home
 * feed pattern only matches the root path.
 */
export function matchSection(service: string, pathname: string): string | null {
  const serviceSections = SECTION_PATTERNS[service];
  if (!serviceSections) return null;

  const normalized = normalizePathname(pathname);
  let rootMatch: string | null = null;

  for (const [sectionId, data] of Object.entries(serviceSections)) {
    for (const pattern of data.paths) {
      if (pattern === "/") {
        if (normalized === "/") {
          rootMatch = sectionId;
        }
        continue;
      }
      if (pathMatchesPattern(normalized, pattern)) {
        return sectionId;
      }
    }
  }

  return rootMatch;
}

function normalizePathname(pathname: string): string {
  if (!pathname || pathname === "/") return "/";
  const lower = pathname.toLowerCase();
  const stripped = lower.replace(/\/+$/, "");
  return stripped.length === 0 ? "/" : stripped;
}

function pathMatchesPattern(normalizedPath: string, rawPattern: string): boolean {
  const pattern = rawPattern.toLowerCase();
  if (pattern.endsWith("/*")) {
    const prefix = pattern.slice(0, -1); // keep trailing `/`
    return normalizedPath.startsWith(prefix) && normalizedPath.length > prefix.length;
  }
  const exact = pattern.replace(/\/+$/, "") || "/";
  return normalizedPath === exact;
}

/**
 * Returns the deduplicated CSS selectors to hide for `hiddenSections` of
 * `service` (using `hide_selectors` from `catalog.json`).
 */
export function hideSelectorsFor(
  service: string | null,
  hiddenSections: readonly string[]
): string[] {
  if (!service || hiddenSections.length === 0) return [];
  const patterns = SECTION_PATTERNS[service];
  if (!patterns) return [];
  const seen = new Set<string>();
  const selectors: string[] = [];
  for (const section of hiddenSections) {
    const entry = patterns[section];
    if (!entry) continue;
    for (const selector of entry.hideSelectors) {
      if (!seen.has(selector)) {
        seen.add(selector);
        selectors.push(selector);
      }
    }
  }
  return selectors;
}

/**
 * Builds a CSS stylesheet hiding all given selectors.
 */
export function buildHideCss(selectors: readonly string[]): string {
  if (selectors.length === 0) return "";
  return `${selectors.join(",\n")} {\n  display: none !important;\n}\n`;
}
