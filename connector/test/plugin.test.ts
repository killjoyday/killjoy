// The plugin (plugins/killjoy for Claude, plus plugins/killjoy-openai for
// OpenAI; docs/plugins.md) against the connector it wraps: the two manifests
// and the two MCP files agree, the skill covers exactly the tools the connector
// registers, and the listing and tools meet the directories' rules.

import { describe, expect, it } from "vitest";
import type { Access } from "../../sdk/ts/src/client.ts";
import claudeManifest from "../../plugins/killjoy/.claude-plugin/plugin.json";
import claudeMcp from "../../plugins/killjoy/.mcp.json";
import readme from "../../plugins/killjoy/README.md?raw";
import openaiMcp from "../../plugins/killjoy-openai/mcp.json";
import manifest from "../../plugins/killjoy-openai/plugin.json";
import { listToolsForGrant } from "../src/mcp.ts";

const MCP_URL = "https://mcp.killjoy.day/mcp";

// Anthropic's directory reads plugins/killjoy and refuses images and fonts, so
// the OpenAI icons live in design/icons/export and are added when packaging.
const images = import.meta.glob("../../plugins/killjoy/**/*.{png,jpg,jpeg,gif,webp,svg,ico,woff,woff2,ttf,otf}", {
  eager: false,
});

// It also refuses another tool's MCP file with OAuth settings from an
// unverified organization, so OpenAI's files live in plugins/killjoy-openai.
// Apart from dotfiles and folders, it holds only the README.
const claudeTopLevel = import.meta.glob("../../plugins/killjoy/*", { eager: false });

const skills = import.meta.glob<string>("../../plugins/killjoy/skills/**/*.md", {
  query: "?raw",
  import: "default",
  eager: true,
});

// The widest grant a connection can have, so every tool the connector can
// register is listed.
const everything = {
  ownStream: "s_own",
  streams: [
    ...(["summary", "rules", "state", "detail"] as const).map((c) => ({ class: c, read: true, append: c === "rules", own: false })),
    { class: "ext", read: true, append: true, own: true },
    { class: "ext", read: true, append: false, own: false },
  ],
  rules: { addBlock: { maxRetireMs: 30 * 86_400_000 }, addAllow: true, retire: true },
} as unknown as Access;
const tools = listToolsForGrant(everything);
const registered = new Set(tools.map((t) => t.name));

// A tool name in backticks. One-word tools are listed; the rest are verb_noun.
const TOOL_NAME =
  /`((?:list|add|answer|grant|change|explain|get|retire|cancel|usage|lookup|delete|remove|create|update|set|open|search|read)_[a-z_]+|status|decide|propose)`/g;

describe("Killjoy plugin", () => {
  it("names one plugin, at one version, in both manifests", () => {
    expect(claudeManifest.name).toBe(manifest.name);
    expect(claudeManifest.version).toBe(manifest.version);
    expect(claudeManifest.author).toEqual(manifest.author);
    expect(claudeManifest.homepage).toBe(manifest.homepage);
    expect(claudeManifest.repository).toBe(manifest.repository);
    expect(claudeManifest.license).toBe("MIT");
    expect(manifest.license).toBe("MIT");
  });

  it("points both MCP files at the hosted connector", () => {
    expect(openaiMcp.mcpServers.killjoy.type).toBe("streamable-http");
    expect(openaiMcp.mcpServers.killjoy.url).toBe(MCP_URL);
    expect(claudeMcp.mcpServers.killjoy).toEqual({ type: "http", url: MCP_URL });
    const auth = openaiMcp.mcpServers.killjoy.extensions["com.openai"].auth;
    expect(auth.type).toBe("oauth");
    expect(auth.client).toEqual({ mode: "dcr" });
    for (const url of [auth.authorizationUrl, auth.tokenUrl, auth.registrationUrl]) {
      expect(new URL(url).origin).toBe(new URL(MCP_URL).origin);
    }
  });

  it("teaches exactly the tools the connector registers", () => {
    const mentioned = new Set<string>();
    expect(Object.keys(skills).length).toBeGreaterThan(0);
    for (const text of Object.values(skills)) {
      for (const match of text.matchAll(TOOL_NAME)) mentioned.add(match[1]!);
    }
    expect([...mentioned].filter((name) => !registered.has(name)), "named in a skill, not registered").toEqual([]);
    expect([...registered].filter((name) => !mentioned.has(name)), "registered, in no skill").toEqual([]);
  });

  it("gives every tool a title and explicit hints", () => {
    for (const tool of tools) {
      expect(tool.name).toMatch(/^[a-z][a-z0-9_]{0,63}$/);
      expect(tool.description.trim(), tool.name).not.toBe("");
      expect(tool.title.trim(), tool.name).not.toBe("");
      const a = tool.annotations;
      expect(a.title, tool.name).toBe(tool.title);
      expect(typeof a.readOnlyHint, tool.name).toBe("boolean");
      expect(typeof a.destructiveHint, tool.name).toBe("boolean");
      expect(typeof a.openWorldHint, tool.name).toBe("boolean");
      if (a.readOnlyHint) expect(a.destructiveHint, tool.name).toBe(false);
      // Anthropic's directory refuses a parameter whose schema has no `type`.
      for (const [name, schema] of Object.entries(tool.inputSchema.properties ?? {})) {
        expect((schema as { type?: unknown }).type, `${tool.name}.${name}`).toBeDefined();
      }
    }
  });

  it("has the listing and review cases OpenAI asks for", () => {
    const extension = manifest.extensions["com.openai"];
    const listing = extension.interface;
    expect(listing.displayName.length).toBeLessThanOrEqual(30);
    expect(listing.shortDescription.length).toBeLessThanOrEqual(30);
    expect(listing.longDescription.length).toBeLessThanOrEqual(4_000);
    expect(listing.defaultPrompt.length).toBeLessThanOrEqual(3);
    for (const prompt of listing.defaultPrompt) expect(prompt.length).toBeLessThanOrEqual(128);
    for (const field of ["websiteURL", "supportURL", "privacyPolicyURL", "termsOfServiceURL"] as const) {
      expect(new URL(listing[field]).protocol).toBe("https:");
    }
    const { positive, negative } = extension.review.test_cases;
    expect(positive).toHaveLength(5);
    expect(negative).toHaveLength(3);
    for (const c of [...positive, ...negative]) {
      expect(c.description.trim()).not.toBe("");
      expect(c.prompt.trim()).not.toBe("");
      expect(c.expected_behavior.trim()).not.toBe("");
    }
    for (const c of positive) {
      const named = c.tools_triggered.split(",").map((name) => name.trim());
      expect(named.filter((name) => !registered.has(name)), c.prompt).toEqual([]);
    }
    expect(extension.review).not.toHaveProperty("test_credentials");
    expect(extension.review).not.toHaveProperty("reviewer_instructions");
  });

  it("keeps images out of the plugin and the icon field out of the Claude manifest, and has a README", () => {
    // The Claude listing icon is uploaded in Anthropic's portal instead.
    expect(Object.keys(images)).toEqual([]);
    expect(claudeManifest).not.toHaveProperty("icon");
    for (const field of ["documentationUrl", "supportUrl", "privacyPolicyUrl", "termsOfServiceUrl"] as const) {
      expect(new URL(claudeManifest[field]).protocol).toBe("https:");
    }
    expect(readme.split(/\s+/).filter(Boolean).length).toBeGreaterThanOrEqual(40);
  });

  it("keeps OpenAI's files out of the folder Anthropic's directory reads", () => {
    expect(Object.keys(claudeTopLevel)).toEqual(["../../plugins/killjoy/README.md"]);
  });
});
