# Linux portable updates

The source checkout has no configured publisher or feed. A standard build makes no update requests. Linux system packages should be updated through their original package source. Windows, macOS, AppImage and Flatpak installations have no built-in updater yet.

Only a Linux executable named `drift` beside `drift.portable` can use this update path. The app itself is replaced. The browser host, helper programs and registrations stay in place. Release engineering must distribute a complete compatible bundle when any of those change.

## Using a publisher build

Use **Settings → About and updates → Check now** or `drift update check`. A configured desktop schedules a background check 30–299 seconds after launch and every 24 hours while open. It requests the same HTTPS manifest for every installation of that build. No identifiers, job history or profile settings are sent. The provider sees ordinary connection metadata, including the IP address.

Review the release notes and minimum OS. The minimum OS is informational. Back up the data directory before an upgrade. Close the desktop and any active CLI transfers. Updates take the queue lock. To install the authenticated release or revert to the exact previous binary, run one of these commands from the portable installation folder.

```sh
./drift update apply
./drift update apply /path/to/signed-manifest /path/to/new-drift
./drift update rollback
```

The second command works offline with the same trust checks. Restart Drift after success. Rollback restores the program only. It does not revert downloads or database changes. Confirm backward schema compatibility before shipping. Preserve the `data/updates` directory to retain offline recovery. Each installed binary's SHA-256 names its backup directory, containing the prior executable and a signed `last-good` record. Older records are retained.

## Publisher contract

Compile the raw 32-byte Ed25519 verifying key into both versions using `DRIFT_UPDATE_KEY` as 64 hexadecimal characters. Optionally set `DRIFT_UPDATE_FEED` at build time to a dedicated HTTPS URL for this platform, architecture and channel. Neither setting can be changed through an imported queue or a runtime environment variable. Keep private signing material outside the checkout and CI test jobs.

The envelope starts with the detached 64-byte Ed25519 signature encoded as 128 hexadecimal characters, followed by one LF and the exact signed UTF-8 JSON bytes. The entire envelope is limited to 32 KiB. The signed payload includes the following fields.

| Field | Required value |
|---|---|
| format, channel | `drift-release-v1`, `stable` |
| target | `linux-x86_64-portable` or the corresponding Rust architecture |
| previous_version, version | Exact current version and a higher stable semantic version |
| previous_sha256, sha256 | Lowercase SHA-256 of each raw executable |
| size | New executable's exact length, up to 512 MiB |
| expires | Unix timestamp in seconds, in the future by at most 31 days |
| url, notes | HTTPS artifact and notes URLs |
| min_os | Readable minimum operating system |

A feed publishes a single upgrade pair. A different starting version needs its own signed path. The downloader refuses redirects, verifies the installed file and stages the incoming file inside the installation folder. It verifies the new file and stores a synced backup before the final atomic rename. Offline rollback verifies the publisher signature and both hashes again. Expiry only applies to forward upgrades. The previous version must trust the same key.

## Verification

Run `cargo test --locked -p drift-update` for signature, compatibility and staging checks. To test a two-version installation on Linux, run `python3 tools/update_probe.py` with Python 3.11+, OpenSSL 3 and space for a fresh debug build. The probe builds two versions of the checkout with a disposable key and no online feed. It checks both versions' queue and automation output. It is independent of publisher keys and release channels.

A production rollout still requires publisher key custody, code signing, feed hosting, recovery and key rotation procedures, platform-specific installers, host compatibility, OS checks and real upgrade trials. No release has been issued by this work.
