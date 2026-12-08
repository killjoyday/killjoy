# `killjoy-store`

Local SQLite storage for a Killjoy device node.

Each device keeps one SQLite database (created with mode `0600` on Unix) holding:

- Decrypted events (`killjoy_model::Decoded`) indexed for local queries and paged startup replay, with slot-based replacement and idempotent delivery updates.
- An outbox of sealed envelopes created locally and waiting for relay delivery.
- The sync cursor (`seq`) and a small key-value table for node state such as engine snapshots.
- Account configuration, registered grants and revocations, and stream key records.

## Secret storage

Sensitive key material — this device's identity key bytes, the account secret, and stream private keys — is kept behind the `SecretStore` trait as opaque byte strings (`killjoy-crypto` owns their format and meaning).

This crate ships one implementation, `SqliteSecretStore`, which stores secrets in the `secrets` table of the same mode-`0600` SQLite database. On each platform, an OS keystore implementation of `SecretStore` (Android Keystore, macOS Keychain, Linux Secret Service, Windows Credential Manager) is the planned replacement and can be passed via `Store::open_with_secrets`.
