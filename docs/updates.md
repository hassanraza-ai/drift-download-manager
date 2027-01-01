# Software updates

The source checkout has no configured publisher or feed. A standard build makes no update requests. Linux system packages should be updated through their original package source. AppImage, Flatpak and portable Windows installations have no built-in updater yet. The Windows MSI update path requires a publisher-signed build. Development packages cannot use it.

## Using a publisher build

Use **Settings → About and updates → Check now** or `drift update check`. A configured desktop schedules a background check 30–299 seconds after launch and every 24 hours while open. It requests the same HTTPS manifest for every installation of that build. No identifiers, job history or profile settings are sent. The provider sees ordinary connection metadata, including the IP address.

Review the release notes and minimum OS. The minimum OS is informational. Back up the data directory before an upgrade. Close the desktop and any active CLI transfers. Updates take the queue lock.

## Windows per-user MSI

Close Drift and the browser host. From PowerShell, run the installed script for an online upgrade. For an offline upgrade provide both the signed envelope and the matching MSI. Use only one command.

```powershell
& "$env:LOCALAPPDATA\DriftApp\Update-Drift.ps1"
& "$env:LOCALAPPDATA\DriftApp\Update-Drift.ps1" -Manifest .\release.signed -Installer .\Drift-x64.msi
```

The script checks [Authenticode signatures](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.security/get-authenticodesignature) on itself and the installed executable. The application verifies the signed manifest, starting binary, target, release window and incoming package. The application exits before the script rechecks the MSI digest and signing certificate and calls [Windows Installer](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/msiexec) with no UI or automatic reboot. The script checks the installed signer and version before relaunching Drift.

Retain the installation packages in `%LOCALAPPDATA%\Drift\updates`. The `last-good` marker records the most recently verified installed MSI. The Windows helper has no automatic downgrade path. If the installer reports a restart or an error, check the installed version before trying again. For a signing certificate change, obtain a new installer through the original distribution channel.

## Linux portable installation

Only a Linux executable named `drift` beside `drift.portable` can use this update path. The app itself is replaced. The browser host, helper programs and registrations stay in place. Release engineering must distribute a complete compatible bundle when any of those change.

To install the authenticated release or revert to the exact previous binary, run one of these commands from the portable installation folder.

```sh
./drift update apply
./drift update apply /path/to/signed-manifest /path/to/new-drift
./drift update rollback
```

The second command works offline with the same trust checks. Restart Drift after success. Rollback restores the program only. It does not revert downloads or database changes. Confirm backward schema compatibility before shipping. Preserve the `data/updates` directory to retain offline recovery. Each installed binary's SHA-256 names its backup directory, containing the prior executable and a signed `last-good` record. Older records are retained.

## macOS app bundle

Publisher builds can use [Sparkle 2](https://sparkle-project.org/documentation/). Use **Settings → About and updates → Check now**. The app starts Sparkle on the main thread after a short delay or on the first manual check. The appcast replaces the Linux and Windows manifest on this platform. Sparkle manages the update dialog and schedule. The portable CLI commands do not apply.

To build with Sparkle, verify and extract the [2.11.2 release archive](https://github.com/sparkle-project/Sparkle/releases/tag/2.11.2). The macOS test in the repository workflow records the archive hash. Use the same environment for Cargo and `packaging/build-dmg.sh`.

- `DRIFT_SPARKLE_DIR` points to the folder containing `Sparkle.framework` and its license.
- `DRIFT_SPARKLE_FEED` contains the public HTTPS appcast URL without credentials or query parameters.
- `DRIFT_SPARKLE_KEY` contains the base64 public key generated for Sparkle. Keep the private key outside the source tree.

The [updater settings](https://sparkle-project.org/documentation/customization/) require a signed feed bound to this app identifier. The default check interval is one day. Automatic installation and system profile reporting are off. The installer test bundles an unreachable feed and a disposable public key. It exercises packaging and executable loading only. A release still needs a signed and notarized application and disk image, a signed appcast and release notes, and an actual upgrade trial. Test the main app and the separate Finder helper together.

## Linux and Windows publisher contract

Compile the raw 32-byte Ed25519 verifying key into both versions using `DRIFT_UPDATE_KEY` as 64 hexadecimal characters. Optionally set `DRIFT_UPDATE_FEED` at build time to a dedicated HTTPS URL for this platform, architecture and channel. Neither setting can be changed through an imported queue or a runtime environment variable. Keep private signing material outside the checkout and CI test jobs.

The envelope starts with the detached 64-byte Ed25519 signature encoded as 128 hexadecimal characters, followed by one LF and the exact signed UTF-8 JSON bytes. The entire envelope is limited to 32 KiB. The signed payload includes the following fields.

| Field | Required value |
|---|---|
| format, channel | `drift-release-v1`, `stable` |
| target | `linux-x86_64-portable` or `windows-x86_64-msi` with the corresponding Rust architecture |
| previous_version, version | Exact current version and a higher stable semantic version |
| previous_sha256, sha256 | Lowercase SHA-256 of the installed executable and the new artifact (MSI on Windows, executable on Linux) |
| size | New artifact’s exact length, up to 512 MiB |
| expires | Unix timestamp in seconds, in the future by at most 31 days |
| url, notes | HTTPS artifact and notes URLs |
| min_os | Readable minimum operating system |

A feed publishes a single upgrade pair. A different starting version needs its own signed path. The downloader refuses redirects. On Linux it verifies the installed file and stages the incoming file inside the installation folder. It verifies the new file and stores a synced backup before the final atomic rename. Offline rollback verifies the publisher signature and both hashes again. Expiry only applies to forward upgrades. The previous version must trust the same key.

For Windows, sign the application, native host and PowerShell script before building the MSI. Sign the final MSI before computing its hash. The script, application and MSI must have the same trusted signing certificate. Verify the pinned updater key across builds, review OS compatibility and test an upgrade on a disposable Windows account before distributing it.

## Verification

Run `cargo test --locked -p drift-update` for signature, compatibility and staging checks. To test a two-version installation on Linux, run `python3 tools/update_probe.py` with Python 3.11+, OpenSSL 3 and space for a fresh debug build. The probe builds two versions of the checkout with a disposable key and no online feed. It checks both versions' queue and automation output. It is independent of publisher keys and release channels.

A production rollout still requires publisher key custody, code signing, feed hosting, recovery and key rotation procedures, platform-specific installers, host compatibility, OS checks and real upgrade trials. No release has been issued by this work.
