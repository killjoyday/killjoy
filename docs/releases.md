# Releasing Killjoy

[Release status](https://github.com/killjoyday/killjoy/actions/workflows/status.yml) runs daily and on demand.
Open the summary for the live dashboard commit, website, service probes, Android and browser tags,
Alpha version codes and Chrome review state. The attached JSON includes previous Worker versions and
recent failed or pending runs. The website reports download links until its first deployment with a build manifest.

## Ordinary changes

Open a pull request against main. The required **Killjoy CI** check rejects failed or cancelled jobs
and skips that the path filters cannot explain. Windows is experimental. The branch must be current.
An administrator can bypass protection in an emergency. A bypass does not authorize a release.

CI also runs nightly at 15:17 UTC. To reproduce it run
`gh workflow run ci.yml --ref main -f nightly=true`. This adds the desktop demo, Firefox
for the hosted app, Chromium extension suites and an Android upgrade test. The regular Rust
suite covers reconnect, grants and expiry. The browser suites cover standalone and paired use,
shared limits, revocation, withheld events and recovery. The emulator runs both sides of an
upgrade from the last Android tag using one disposable debug certificate. Physical device
checks for permissions, power management and enforcement still belong in release testing.

## Windows and Linux beta

For the next patch run `npm --prefix desktop version patch --no-git-tag-version` and merge the two version files. From the [Release workflow](https://github.com/killjoyday/killjoy/actions/workflows/release.yml) on main, select **desktop** and supply notes. This includes a website refresh. The desktop workflow on its own only builds and tests.

Full CI must pass on the same commit. The installer jobs build release binaries and exercise the installed Windows and Debian packages. The Linux job also checks the RPM architecture and extracts the AppImage update configuration. Promotion publishes those four files in a GitHub pre-release named `desktop-v<version>` with checksums and a manifest. Treat versions as immutable.

The site points `/download/windows`, `/download/linux`, `/download/deb` and `/download/rpm` at the highest published desktop version. It also serves electron-updater feeds with SHA-512 hashes from the same release. Verify each redirect and both feeds under `/desktop/` after promotion. If the website step fails after publishing, rerun Release with just **site**. For a bad build, ship a higher patch version. Installed apps do not downgrade.

## Linux native host

The extension pre-release also carries `killjoy-native-linux-x86_64-<version>.tar.gz`.
Full CI builds the embedded dashboard, `killjoy` and `killjoyd`, then tests both browser
modes with Chromium. The three browser ZIPs and the native archive share one checksum
file and release manifest. The version on the archive identifies the matching extension.

For a separate Linux service, verify the archive against `SHA256SUMS`, extract it and
install both executables together as in [Linux installation](linux.md#install).
Run `killjoy service install` and `killjoy browser install` from the updated installation,
then restart the browser so it launches the new host. A browser store update alone
cannot replace the local executables.

## Prepare a patch

1. From a clean branch run `python3 scripts/ci/release.py bump android extension`.
   Omit either product if unchanged. Review and merge the version changes through a PR.
   Android increments the version code too. Download links are resolved from published
   releases at site deployment time.
2. For Android, check out the merged main commit on the signing machine. Run
   `python3 scripts/ci/release.py stage` with Python 3.11 or later. This builds the full APK
   and Play bundle locally and uploads them to the unpublished draft named
   `signed-<commit>`. Never publish that draft. The key stays on the signing machine.
3. Open [Release](https://github.com/killjoyday/killjoy/actions/workflows/release.yml)
   on main. Choose the channels and enter up to 500 characters of notes. Play includes the
   Android GitHub pre-release. Chrome includes the extension GitHub pre-release. Select site
   to refresh the links after the GitHub releases succeed. Dashboard is independent.
   Leaving all channels unchecked runs verification only.

For example, to publish both GitHub pre-releases and submit to the stores after staging Android:

```sh
gh workflow run release.yml --ref main -f play=true -f chrome=true -f site=true -f notes="Release notes"
```

Release starts full CI if necessary and verifies the exact commit on main. The APK and AAB must
match the expected certificate. Chrome gets the store ZIP from the GitHub pre-release. The
unpacked ZIP has a pinned key. Each pre-release includes SHA256SUMS and release.json.
The run summary and manifest collect channel outcomes, checksums and deployment reports.
A Chrome submission can remain under review after a successful run.

Retry failed jobs on the same commit. Published packages must match their original manifest.
If a different Chrome review is pending, wait until it clears. Check Release status before
retrying a timed-out store operation. The two store workflows require direct dispatch for
Google identity federation. The coordinator dispatches them and waits for their reports.
Running either store workflow without inputs only checks status.

Keep the signing draft until Alpha is verified. Then delete just the draft with
`gh release delete "signed-$(git rev-parse HEAD)" --yes` from the release commit.
Do not delete a public tag. Store fixes require a new version.

## Cloudflare

The GitHub environments dashboard-production, site-production, connector-production,
accounts-production and relay-production accept main only. Accounts and relay require
review by the repository owner. Configure CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN
as secrets in each environment. Use dedicated tokens scoped to the deployment and
Worker version reads. Set the repository variable AUTO_DEPLOY to true once the dashboard
and site environments are ready. Clearing it pauses automatic deployments.

For the two static Workers, grant Individual Workers Editor on `killjoy-site`
and `killjoy-web-app`. CI uploads and promotes Worker versions. It leaves existing
custom domains in place. Configure any domain changes separately.

Green main pushes with dashboard or website artifacts deploy those targets automatically.
A newer main commit supersedes an older run. If the newer commit did not touch the same
target, use Release to catch up. Connector, accounts and relay are manual. For a manual
deployment run full CI on main and choose the target in
[Deploy](https://github.com/killjoyday/killjoy/actions/workflows/deploy.yml).
The dashboard package includes production relay settings. Local browser tests use a local
relay. The live check compares the deployed HTML and build manifest to the production package.

For a failed smoke check, inspect the deployment artifact. Select the same target and enter
the previous **version** UUID in the rollback field. Check the active deployment and service
health afterwards. Rollback skips the CI prerequisite and retains environment approval.
It does not undo migrations or stored data changes. Check compatibility before rolling back
stateful Workers. A partial rollout requires manual review.
