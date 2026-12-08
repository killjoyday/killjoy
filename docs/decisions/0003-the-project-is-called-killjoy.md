# The project is called Killjoy

Decided 2026-12-08.

The project was called Mast. An iPhone screen time app with that name already exists (usemast.app), found when the Chrome Web Store listing was about to go public. Nothing had been published, so the name changed everywhere at once: the product, the crates, the service and command, the addresses (`mast.day` to `killjoy.day`), the Android application id and package, the native messaging host, the GitHub organisation and repository.

One thing kept the old name on purpose: the versioned labels that signatures and derived keys are computed over, such as `mast/grant/v2` and `mast/slot/v1`. Changing a label invalidates every signature and wrapped key made with it, so they stay as opaque constants. They are not shown to anyone.

The name was checked against the app and extension stores and the US, Australian and WIPO trade mark registers before it was adopted. `docs/brand.md` describes the mark, colours and wording that came with it.
