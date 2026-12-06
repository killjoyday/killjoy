# Core stream ids are derived from an account secret

The spec draft kept stream names in an encrypted directory. Instead, the ids of the core streams (`summary`, `rules`, `state` and each device's `detail`) are an HMAC of the stream's class and owner under a secret shared by the account's devices.

A new device can find every core stream from the secret alone, with no directory to fetch, decrypt and keep consistent. The relay still can't tell which stream is which. Only `ext` streams, whose ids are random, need the `core/directory` event.
