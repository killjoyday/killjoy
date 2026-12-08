import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { auditBuiltBundle, extRoot, makeManifest } from "../scripts/build.mjs";

describe("extension manifest and store invariants", () => {
  it("keeps Chromium store manifest free of `key` and `web_accessible_resources`", () => {
    const dev = makeManifest("chromium", { store: false });
    const store = makeManifest("chromium", { store: true });
    expect(dev.key).toBeTruthy();
    expect("key" in store).toBe(false);
    expect(store.minimum_chrome_version).toBe("120");
    expect(store.homepage_url).toBe("https://killjoy.day");
    expect(store.description.length).toBeLessThanOrEqual(132);
    expect("web_accessible_resources" in store).toBe(false);
    expect("web_accessible_resources" in dev).toBe(false);
    expect(store.content_security_policy.extension_pages).toBe(
      "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'"
    );
  });

  it("declares synced data accurately in Firefox data_collection_permissions", () => {
    const ff = makeManifest("firefox", { store: true });
    expect("key" in ff).toBe(false);
    expect("web_accessible_resources" in ff).toBe(false);
    const required = ff.browser_specific_settings?.gecko?.data_collection_permissions.required ?? [];
    expect(required).toContain("authenticationInfo");
    expect(required).toContain("browsingActivity");
    expect(required).toContain("locationInfo");
    expect(required).toContain("websiteActivity");
    expect(required).not.toContain("none");
  });

  it("rejects remote script/style/font/wasm references and store manifest `key`", () => {
    const tmp = fs.mkdtempSync(path.join(extRoot, ".bundle-audit-test-"));
    try {
      const storeManifest = makeManifest("chromium", { store: true });
      for (const size of [16, 32, 48, 128]) {
        fs.writeFileSync(path.join(tmp, `icon-${size}.png`), Buffer.from([0x89, 0x50]));
      }
      fs.writeFileSync(path.join(tmp, "manifest.json"), JSON.stringify(storeManifest));
      fs.writeFileSync(path.join(tmp, "app.html"), '<!doctype html><script type="module" src="app.js"></script>');
      fs.writeFileSync(path.join(tmp, "app.css"), "body { color: black; }");
      fs.writeFileSync(path.join(tmp, "app.js"), "console.log('ok');");

      expect(() => auditBuiltBundle(tmp, { target: "chromium", store: true })).not.toThrow();

      // Remote script fails audit
      fs.writeFileSync(
        path.join(tmp, "app.html"),
        '<!doctype html><script src="https://cdn.example.com/x.js"></script>'
      );
      expect(() => auditBuiltBundle(tmp, { target: "chromium", store: true })).toThrow(/remote script/i);
      fs.writeFileSync(path.join(tmp, "app.html"), '<!doctype html><script type="module" src="app.js"></script>');

      // Remote CSS font/stylesheet fails audit
      fs.writeFileSync(path.join(tmp, "app.css"), "@import url('https://fonts.googleapis.com/css2');");
      expect(() => auditBuiltBundle(tmp, { target: "chromium", store: true })).toThrow(/remote @import/i);
      fs.writeFileSync(path.join(tmp, "app.css"), "body { color: black; }");

      // Manifest `key` in store build fails audit
      fs.writeFileSync(
        path.join(tmp, "manifest.json"),
        JSON.stringify(makeManifest("chromium", { store: false }))
      );
      expect(() => auditBuiltBundle(tmp, { target: "chromium", store: true })).toThrow(/must omit `key`/i);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
