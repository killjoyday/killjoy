// Environment helpers for mast-accounts.
// Reads optional OAuth secrets and runtime settings without leaking secrets.

export interface AccountsConfig {
  relayUrl: string;
  webauthnRpId: string;
  emailFromAddress: string;
  emailFromName: string;
  devEmailOutbox: boolean;
  google: { clientId: string; clientSecret: string } | null;
  github: { clientId: string; clientSecret: string } | null;
}

function strVar(env: Env, key: string): string {
  const value = (env as unknown as Record<string, unknown>)[key];
  return typeof value === "string" ? value.trim() : "";
}

export function getConfig(env: Env, requestUrl: URL): AccountsConfig {
  const googleClientId = strVar(env, "GOOGLE_CLIENT_ID");
  const googleClientSecret = strVar(env, "GOOGLE_CLIENT_SECRET");
  const githubClientId = strVar(env, "GITHUB_CLIENT_ID");
  const githubClientSecret = strVar(env, "GITHUB_CLIENT_SECRET");
  const configuredRpId = strVar(env, "WEBAUTHN_RP_ID");
  const relayUrl = strVar(env, "RELAY_URL") || "https://relay.mast.day";

  return {
    relayUrl: relayUrl.replace(/\/+$/, ""),
    webauthnRpId: configuredRpId || requestUrl.hostname,
    emailFromAddress: strVar(env, "EMAIL_FROM_ADDRESS") || "sign-in@mast.day",
    emailFromName: strVar(env, "EMAIL_FROM_NAME") || "Mast",
    devEmailOutbox: strVar(env, "DEV_EMAIL_OUTBOX") === "1",
    // A provider whose client id is not configured is not offered.
    google: googleClientId ? { clientId: googleClientId, clientSecret: googleClientSecret } : null,
    github: githubClientId ? { clientId: githubClientId, clientSecret: githubClientSecret } : null,
  };
}
