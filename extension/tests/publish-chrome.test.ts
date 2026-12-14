import { execFileSync } from "node:child_process";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { extRoot } from "../scripts/build.mjs";
import { alreadySubmitted, formatStatusOutput, parseArgs } from "../scripts/publish-chrome.mjs";

const scriptPath = path.join(extRoot, "scripts", "publish-chrome.mjs");

describe("publish-chrome.mjs CLI safety and --status", () => {
  it("fails clearly naming every missing required env var and never prints secrets", () => {
    let stderr = "";
    let status = 0;
    try {
      execFileSync(process.execPath, [scriptPath], {
        env: {
          PATH: process.env.PATH ?? "",
          CWS_CLIENT_SECRET: "super-secret-value-never-print",
          CWS_REFRESH_TOKEN: "another-secret-never-print",
        },
        encoding: "utf8",
        stdio: ["ignore", "pipe", "pipe"],
      });
    } catch (err) {
      const e = err as { status?: number; stderr?: string; stdout?: string };
      status = e.status ?? 1;
      stderr = `${e.stdout ?? ""}${e.stderr ?? ""}`;
    }

    expect(status).toBe(1);
    expect(stderr).toContain("CWS_PUBLISHER_ID");
    expect(stderr).toContain("CWS_EXTENSION_ID");
    expect(stderr).toContain("CWS_CLIENT_ID");
    expect(stderr).not.toContain("super-secret-value-never-print");
    expect(stderr).not.toContain("another-secret-never-print");
  });

  it("checks status with a short-lived token without contacting OAuth or logging the token", () => {
    const mock = `
      globalThis.fetch = async (url, options) => {
        if (url !== "https://chromewebstore.googleapis.com/v2/publishers/example/items/killjoy:fetchStatus"
            || options.headers.authorization !== "Bearer test-token") throw new Error("Unexpected request");
        return Response.json({ lastAsyncUploadState: "SUCCEEDED" });
      };
    `;
    const output = execFileSync(process.execPath, [
      "--import", "data:text/javascript," + encodeURIComponent(mock), scriptPath, "--status",
    ], {
      env: { CWS_ACCESS_TOKEN: "test-token", CWS_PUBLISHER_ID: "example", CWS_EXTENSION_ID: "killjoy" },
      encoding: "utf8",
    });
    expect(output).toContain("SUCCEEDED");
    expect(output).not.toContain("test-token");
  });

  it("parses --status and rejects combining it with --publish or --zip", () => {
    expect(parseArgs(["--status"]).status).toBe(true);
    expect(parseArgs(["--status"]).publish).toBe(false);
    expect(() => parseArgs(["--status", "--publish"])).toThrow(/--status cannot be combined with --publish/);
    expect(() => parseArgs(["--status", "--zip", "foo.zip"])).toThrow(/--status cannot be combined with --zip/);
  });

  it("formats fetchStatus state, version, and publicKey cleanly", () => {
    const out = formatStatusOutput(
      {
        itemId: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        publishedItemRevisionStatus: {
          state: "PUBLISHED",
          distributionChannels: [{ crxVersion: "0.1.0", deployPercentage: 100 }],
        },
        submittedItemRevisionStatus: {
          state: "PENDING_REVIEW",
          distributionChannels: [{ crxVersion: "0.1.1" }],
        },
        lastAsyncUploadState: "SUCCEEDED",
        publicKey: "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAtestkey",
      },
      "fallback"
    );

    expect(out).toContain("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    expect(out).toContain("PUBLISHED (version 0.1.0 (100%))");
    expect(out).toContain("PENDING_REVIEW (version 0.1.1)");
    expect(out).toContain("SUCCEEDED");
    expect(out).toContain("MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAtestkey");
  });
});

describe("Chrome release retries", () => {
  it("keeps a pending review intact, including when the same job is retried", () => {
    const revision = { state: "PENDING_REVIEW", distributionChannels: [{ crxVersion: "1.2.3" }] };
    expect(alreadySubmitted({ submittedItemRevisionStatus: revision }, "1.2.3")).toBe(true);
    expect(() => alreadySubmitted({ submittedItemRevisionStatus: revision }, "1.2.4")).toThrow(/pending/);
    const published = { publishedItemRevisionStatus: { ...revision, state: "PUBLISHED" } };
    expect(alreadySubmitted(published, "1.2.3")).toBe(true);
    expect(alreadySubmitted(published, "1.2.4")).toBe(false);
  });
});
