import { execFileSync } from "node:child_process";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { extRoot } from "../scripts/build.mjs";

const scriptPath = path.join(extRoot, "scripts", "publish-chrome.mjs");

describe("publish-chrome.mjs CLI safety", () => {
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
});
