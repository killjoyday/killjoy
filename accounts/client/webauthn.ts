// Browser WebAuthn helpers for passkey sign-in, registration and PRF key derivation.

import { b64, fromB64, randomBytes } from "./crypto.ts";

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy.buffer;
}

interface PrfExtensionResults {
  prf?: {
    enabled?: boolean;
    results?: {
      first?: ArrayBuffer;
      second?: ArrayBuffer;
    };
  };
}

export function webauthnAvailable(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.PublicKeyCredential !== "undefined" &&
    typeof navigator !== "undefined" &&
    typeof navigator.credentials !== "undefined"
  );
}

export async function signInWithPasskey(nextUrl: string): Promise<string> {
  if (!webauthnAvailable()) {
    throw new Error("Passkeys are not supported in this browser.");
  }

  const optRes = await fetch("/api/passkeys/auth/options", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  const opts = (await optRes.json()) as {
    challenge_id?: string;
    publicKey?: { challenge: string; rpId: string; timeout?: number; userVerification?: UserVerificationRequirement };
    error?: { message?: string };
  };
  if (!optRes.ok || !opts.challenge_id || !opts.publicKey) {
    throw new Error(opts.error?.message ?? "Could not start passkey sign-in.");
  }

  const cred = (await navigator.credentials.get({
    publicKey: {
      challenge: toArrayBuffer(fromB64(opts.publicKey.challenge)),
      rpId: opts.publicKey.rpId,
      timeout: opts.publicKey.timeout ?? 300_000,
      userVerification: "required",
    },
  })) as PublicKeyCredential | null;

  if (!cred) throw new Error("Passkey sign-in was cancelled.");
  const assertion = cred.response as AuthenticatorAssertionResponse;

  const verifyRes = await fetch("/api/passkeys/auth/verify", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      challenge_id: opts.challenge_id,
      credential_id: b64(new Uint8Array(cred.rawId)),
      clientDataJSON: b64(new Uint8Array(assertion.clientDataJSON)),
      authenticatorData: b64(new Uint8Array(assertion.authenticatorData)),
      signature: b64(new Uint8Array(assertion.signature)),
      next: nextUrl,
    }),
  });
  const verified = (await verifyRes.json()) as { ok?: boolean; redirect?: string; error?: { message?: string } };
  if (!verifyRes.ok || !verified.ok) {
    throw new Error(verified.error?.message ?? "Passkey sign-in failed.");
  }
  return verified.redirect ?? "/account";
}

export async function registerPasskey(name?: string): Promise<{
  credential_id: string;
  name: string;
  prf_supported: boolean;
}> {
  if (!webauthnAvailable()) {
    throw new Error("Passkeys are not supported in this browser.");
  }

  const optRes = await fetch("/api/passkeys/register/options", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  const opts = (await optRes.json()) as {
    challenge_id?: string;
    publicKey?: {
      rp: PublicKeyCredentialRpEntity;
      user: { id: string; name: string; displayName: string };
      challenge: string;
      pubKeyCredParams: PublicKeyCredentialParameters[];
      timeout?: number;
      authenticatorSelection?: AuthenticatorSelectionCriteria;
      excludeCredentials?: Array<{ type: "public-key"; id: string }>;
      attestation?: AttestationConveyancePreference;
    };
    error?: { message?: string };
  };
  if (!optRes.ok || !opts.challenge_id || !opts.publicKey) {
    throw new Error(opts.error?.message ?? "Could not start passkey registration.");
  }

  const pk = opts.publicKey;
  const cred = (await navigator.credentials.create({
    publicKey: {
      rp: pk.rp,
      user: {
        id: toArrayBuffer(fromB64(pk.user.id)),
        name: pk.user.name,
        displayName: pk.user.displayName,
      },
      challenge: toArrayBuffer(fromB64(pk.challenge)),
      pubKeyCredParams: pk.pubKeyCredParams,
      timeout: pk.timeout ?? 300_000,
      authenticatorSelection: pk.authenticatorSelection ?? {
        residentKey: "required",
        requireResidentKey: true,
        userVerification: "required",
      },
      excludeCredentials: (pk.excludeCredentials ?? []).map((c) => ({
        type: "public-key",
        id: toArrayBuffer(fromB64(c.id)),
      })),
      attestation: "none",
      extensions: { prf: {} } as AuthenticationExtensionsClientInputs,
    },
  })) as PublicKeyCredential | null;

  if (!cred) throw new Error("Passkey registration was cancelled.");
  const attestation = cred.response as AuthenticatorAttestationResponse;
  const ext = cred.getClientExtensionResults() as PrfExtensionResults;
  const prfSupported = ext.prf?.enabled === true || Boolean(ext.prf?.results?.first);
  const transports =
    typeof attestation.getTransports === "function" ? attestation.getTransports() : undefined;

  const verifyRes = await fetch("/api/passkeys/register/verify", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      challenge_id: opts.challenge_id,
      rawId: b64(new Uint8Array(cred.rawId)),
      clientDataJSON: b64(new Uint8Array(attestation.clientDataJSON)),
      attestationObject: b64(new Uint8Array(attestation.attestationObject)),
      transports,
      prf_supported: prfSupported,
      name: name ?? "Passkey",
    }),
  });
  const saved = (await verifyRes.json()) as {
    credential_id?: string;
    name?: string;
    prf_supported?: boolean;
    error?: { message?: string };
  };
  if (!verifyRes.ok || !saved.credential_id) {
    throw new Error(saved.error?.message ?? "Could not save passkey.");
  }
  return {
    credential_id: saved.credential_id,
    name: saved.name ?? "Passkey",
    prf_supported: saved.prf_supported === true,
  };
}

/**
 * Derives a 32-byte PRF output from the chosen passkey for `salt`.
 * Throws a clear message if the passkey or browser does not support WebAuthn PRF.
 */
export async function evalPasskeyPrf(credentialIdB64: string, salt: Uint8Array): Promise<Uint8Array> {
  if (!webauthnAvailable()) {
    throw new Error("Passkeys are not supported in this browser. Use sign-in mode instead.");
  }

  const cred = (await navigator.credentials.get({
    publicKey: {
      challenge: toArrayBuffer(randomBytes(32)),
      allowCredentials: [
        {
          type: "public-key",
          id: toArrayBuffer(fromB64(credentialIdB64)),
        },
      ],
      timeout: 300_000,
      userVerification: "required",
      extensions: {
        prf: {
          eval: {
            first: toArrayBuffer(salt),
          },
        },
      } as AuthenticationExtensionsClientInputs,
    },
  })) as PublicKeyCredential | null;

  if (!cred) throw new Error("Passkey verification was cancelled.");
  const ext = cred.getClientExtensionResults() as PrfExtensionResults;
  const output = ext.prf?.results?.first;
  if (!output || output.byteLength === 0) {
    throw new Error(
      "This passkey did not return a PRF key. Your browser or authenticator does not support passkey lock; use sign-in mode instead.",
    );
  }
  return new Uint8Array(output);
}
