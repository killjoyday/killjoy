// Environment helpers for killjoy-accounts.
// Reads optional OAuth secrets and runtime settings without leaking secrets.

import { normalizeEmail } from "./db";

export const DEFAULT_CONNECTOR_ORIGIN = "https://mcp.killjoy.day";

export interface AccountsConfig {
  relayUrl: string;
  connectorOrigins: string[];
  androidApp: {
    packageName: string;
    sha256CertFingerprints: string[];
  };
  webauthnRpId: string;
  emailFromAddress: string;
  emailFromName: string;
  devEmailOutbox: boolean;
  google: { clientId: string; clientSecret: string } | null;
  github: { clientId: string; clientSecret: string } | null;
  /**
   * The app directories' reviewers sign in to an ordinary account holding
   * sample data, by email address and a fixed code, with no inbox (see
   * docs/plugins.md). Set only when both secrets are, and the code is six digits.
   */
  review: { email: string; code: string } | null;
}

function reviewSignIn(env: Env): { email: string; code: string } | null {
  const email = normalizeEmail(strVar(env, "REVIEW_EMAIL"));
  const code = strVar(env, "REVIEW_CODE");
  return email && /^\d{6}$/.test(code) ? { email, code } : null;
}

function strVar(env: Env, key: string): string {
  const value = (env as unknown as Record<string, unknown>)[key];
  return typeof value === "string" ? value.trim() : "";
}

export function getConnectorOrigins(env: Env): string[] {
  const raw = strVar(env, "CONNECTOR_ORIGINS");
  const entries = (raw || DEFAULT_CONNECTOR_ORIGIN)
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  const origins: string[] = [];
  for (const entry of entries) {
    try {
      const parsed = new URL(entry);
      if ((parsed.protocol === "http:" || parsed.protocol === "https:") && !origins.includes(parsed.origin)) {
        origins.push(parsed.origin);
      }
    } catch {
      // Ignore malformed origin entries.
    }
  }
  return origins.length > 0 ? origins : [DEFAULT_CONNECTOR_ORIGIN];
}

export function getConfig(env: Env, requestUrl: URL): AccountsConfig {
  const googleClientId = strVar(env, "GOOGLE_CLIENT_ID");
  const googleClientSecret = strVar(env, "GOOGLE_CLIENT_SECRET");
  const githubClientId = strVar(env, "GITHUB_CLIENT_ID");
  const githubClientSecret = strVar(env, "GITHUB_CLIENT_SECRET");
  const configuredRpId = strVar(env, "WEBAUTHN_RP_ID");
  const relayUrl = strVar(env, "RELAY_URL") || "https://relay.killjoy.day";
  const androidPackage = strVar(env, "ANDROID_APP_PACKAGE") || "day.killjoy";
  const androidFingerprints = strVar(env, "ANDROID_APP_SHA256_FINGERPRINTS")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);

  return {
    relayUrl: relayUrl.replace(/\/+$/, ""),
    connectorOrigins: getConnectorOrigins(env),
    androidApp: {
      packageName: androidPackage,
      sha256CertFingerprints: androidFingerprints,
    },
    webauthnRpId: configuredRpId || requestUrl.hostname,
    emailFromAddress: strVar(env, "EMAIL_FROM_ADDRESS") || "sign-in@killjoy.day",
    emailFromName: strVar(env, "EMAIL_FROM_NAME") || "Killjoy",
    devEmailOutbox: strVar(env, "DEV_EMAIL_OUTBOX") === "1",
    // A provider whose client id is not configured is not offered.
    google: googleClientId ? { clientId: googleClientId, clientSecret: googleClientSecret } : null,
    github: githubClientId ? { clientId: githubClientId, clientSecret: githubClientSecret } : null,
    review: reviewSignIn(env),
  };
}
