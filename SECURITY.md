# Security Policy

## Supported versions

Killjoy is currently pre-release (`0.1.0`, nothing released yet). Security fixes are applied directly to `main`.

## Reporting a vulnerability

> **PLACEHOLDER CONTACT — replace before publishing the repository.**
>
> Until Killjoy is published and a real security address is configured, reports go to:
>
> - Email: `security@example.invalid` *(placeholder — not monitored)*
> - GitHub: Private Vulnerability Reporting on the repository's **Security** tab *(once hosted on GitHub)*

Please **do not** open a public issue, pull request, or discussion for a suspected security vulnerability.

Include as much of the following as you can:

- A description of the vulnerability and its impact.
- Affected crate, component, or commit SHA (`crates/killjoy-crypto`, `relay/`, `killjoyd`, `android/`, etc.).
- Steps to reproduce or a minimal proof of concept.

## Scope and threat model

Killjoy's security model is described in [`docs/spec.md`](docs/spec.md) and [`docs/protocol.md`](docs/protocol.md). High-priority areas include:

- **Cryptography (`crates/killjoy-crypto`):** key generation, HPKE sealing and key wrapping, Ed25519 request/event/grant signatures, stream-id derivation, zeroization of secret material, and side-channel issues.
- **Relay authentication and integrity (`relay/`):** grant chain validation, revocation enforcement, timestamp/sequence assignment, signup-token gating, and cross-account isolation in Durable Objects.
- **Zero-knowledge boundary:** any path that leaks plaintext event bodies, account secrets, or private keys to the relay or into logs.
- **Fail-closed rule enforcement (`crates/killjoy-engine`, `crates/killjoy-node`):** bugs that weaken an active block, bypass a retirement delay, or allow a spoofed/rewound device clock to shorten waits.
- **Local privilege boundaries (`crates/killjoy-api`, `killjoyd`, `android/`):** Unix socket or loopback API exposure, secret storage permissions (`0600`), and unintended command execution.

Known platform-level enforcement limits (for example, force-stopping the Android app or root access on a Linux desktop) are documented in `docs/spec.md` and `android/README.md`; bypasses that require full root/admin control of the device are generally outside Killjoy's threat model, though tamper detection gaps are still worth reporting.

## Response timeline (draft)

Once the repository is public and a monitored security contact is in place:

- **Acknowledgement:** within 72 hours.
- **Initial assessment:** within 7 days.
- **Coordinated disclosure:** we will work with the reporter on a fix and disclosure date before publishing advisories.
