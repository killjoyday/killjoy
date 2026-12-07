export const extRoot: string;
export const distRoot: string;
export const pkg: { version: string; [key: string]: unknown };
export const ICON_SIZES: number[];

export interface BuiltManifest {
  manifest_version: number;
  name: string;
  version: string;
  description: string;
  homepage_url: string;
  permissions: string[];
  icons: Record<string, string>;
  action: Record<string, unknown>;
  content_scripts: unknown[];
  content_security_policy: { extension_pages: string };
  key?: string;
  minimum_chrome_version?: string;
  incognito?: string;
  background?: Record<string, unknown>;
  web_accessible_resources?: unknown[];
  browser_specific_settings?: {
    gecko?: {
      id: string;
      strict_min_version: string;
      data_collection_permissions: {
        required: string[];
        optional?: string[];
      };
    };
  };
}

export function makeManifest(target: "chromium" | "firefox", options?: { store?: boolean }): BuiltManifest;
export function auditBuiltBundle(dir: string, options?: { target?: "chromium" | "firefox"; store?: boolean }): BuiltManifest;
export function buildTarget(target: "chromium" | "firefox", options?: { store?: boolean; outDirName?: string | null }): Promise<string>;
