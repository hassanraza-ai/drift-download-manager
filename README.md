# Drift Download Manager

Drift is a Rust desktop app for downloading files from direct HTTP and HTTPS links and individual YouTube video addresses. Paste several links, choose where to save them, and manage their progress from one window.

- Run up to five downloads at once and configure 1–32 connections per file (default limits of eight per origin and 16 globally, configurable in automation) when the server supports validated byte ranges.
- Pause, resume, cancel, and retry transfers. Drift saves the queue and compatible partial downloads locally.
- See transfer speed, progress, and time remaining. Filter the queue and open completed files or their folders.
- Keep existing files. Drift adds a numbered suffix when a filename is already taken.

## Contributing to the parity plan

Check [active assignments](docs/idm-parity-plan.md#active-assignments) before starting. The [feature checklist](docs/parity-checklist.md) links completed work to evidence and describes the remaining gaps.

## Development manual

Start with [your first download](docs/start.md), [browser setup](docs/browser.md) or [troubleshooting](docs/troubleshooting.md). The [support runbook](docs/runbook.md) covers recovery and release triage.

To build the offline manual, install Pandoc 3 and Python 3.11+ and run `python3 tools/build_docs.py`. Open `dist/manual/index.html` with the rest of the directory alongside it. Internal guides work offline. Repository links and external references require a connection. Run `python3 tools/test_docs.py` with Playwright and its Chromium build to check phone and desktop layouts in both color schemes.

## Install on Linux

Download `drift_0.4.0_amd64.deb` from the [latest release](https://github.com/hassanraza-ai/drift-download-manager/releases/latest). From the download folder, run:

```sh
sudo apt install ./drift_0.4.0_amd64.deb
```

The package targets 64-bit Intel and AMD systems running Debian 12, Ubuntu 22.04, or newer compatible distributions. It includes the compiled Rust app. APT installs any missing desktop libraries, and Drift needs no Python, Tkinter, or Rust toolchain at runtime.

Open **Drift** from your application menu or run `drift` in a terminal. The app opens existing Drift queues, including compatible partial downloads from v0.1.0.

## Capture browser downloads

Install the Drift 0.4.0 DEB first. It registers the native messaging host used by the Chrome, Chromium, and Firefox extensions on Linux.

- **Chrome or Chromium.** Download and extract `drift-chrome.zip`. Open `chrome://extensions`, turn on **Developer mode**, select **Load unpacked**, and choose the extracted folder containing `manifest.json`. Keep that folder in place.
- **Firefox.** Download `drift-firefox.xpi`. Open `about:debugging#/runtime/this-firefox`, select **Load Temporary Add-on**, and choose the XPI. The GitHub build is unsigned, so Firefox requires loading it again after a browser restart. [Firefox installation and signing](https://extensionworkshop.com/documentation/publish/signing-and-distribution-overview/)

Capture starts enabled. Use the extension popup to turn it off. Eligible downloads open Drift if needed and go to its configured download folder. Drift checks direct HTTP and HTTPS links with an anonymous request before taking over. The browser handles private, flagged, session-dependent, unsupported, and already finished downloads. The browser continues until Drift has saved a queue entry. If the browser finishes first or blocks cancellation, the extension discards the reserved entry. If Drift closes before it can start an accepted transfer, resume the saved entry when you reopen it.

Firefox packaged as a Snap or Flatpak needs a working native-messaging portal or proxy. If Firefox prompts for permission to connect to Drift, allow it to use the integration. [Firefox native messaging on confined installations](https://firefox-source-docs.mozilla.org/toolkit/components/extensions/webextensions/native-messaging-portal-design.html)

### Recovering a handoff in source builds

Drift keeps a paused reservation across desktop restarts. If confirmation fails, the extension retries once and checks pending decisions on startup or the next eligible download. It saves only a random job ID, a timestamp and the start or discard decision locally. It ignores decisions older than a day and clears them on the next check. If confirmation is still missing after two minutes, the queue asks you to check whether the browser kept a copy. Resume the individual entry to take over or remove it to keep the browser copy. Scheduled starts and `resume-all` skip these reservations.

### Additional capture tools in source builds

Use the extension popup to exclude sites, file extensions, or downloads under a minimum size. Choose **Page links** or **Media** to inspect the active tab on demand. **Recent** lists completed, safe browser downloads for re-queuing. Choose up to 500 items and review the **Save paused** setting. Lists are sent to the desktop only after confirmation. The context menu sends a direct URL immediately. These commands send URLs without session cookies. Private tabs are excluded.

For a per-user installation on Linux or macOS, run `python3 browser/package.py install-user /absolute/path/to/drift` from this checkout. This writes a launcher and native messaging registrations under your user profile for Chrome, Chromium, Edge, Brave, Opera and Firefox. Before moving the binary, remove these registrations with `python3 browser/package.py uninstall-user /absolute/path/to/drift`, then register the new path. Use `python3 browser/package.py extensions dist` to generate matching extension archives.

For the isolated Chromium test on Linux, install Python Playwright and its Chromium build. Run `cargo build --workspace --locked` followed by `python browser/smoke.py` where unpacked extensions are permitted.

## Save a documentation site

In a source build, choose **Site grabber** in the sidebar or run `drift grab PROJECT.json` or `drift grab PROJECT.toml`. See [offline projects](docs/grabber.md) for the configuration, resume behavior, limits and archive formats.

## Capture a stream

See [HLS, DASH and recording](docs/streams.md) for source-build instructions, supported formats and limitations.

## Download a YouTube video

1. Install a current [yt-dlp standalone executable](https://github.com/yt-dlp/yt-dlp/releases/latest) on your PATH, for example at `~/.local/bin/yt-dlp` on Linux. Make it executable. Drift’s DEB runs without Python, and the standalone yt-dlp executable also needs no system Python.
2. Install [Deno](https://docs.deno.com/runtime/getting_started/installation/) or [Node.js 22 or later](https://nodejs.org/en/download). Ensure it is on the desktop session’s PATH. See the [yt-dlp YouTube runtime guide](https://github.com/yt-dlp/yt-dlp/wiki/EJS).
3. In the development build, open **Settings** or **Setup and import** and select **Enable YouTube downloads with yt-dlp**. This is off by default. Only save videos you have permission to download under the site’s terms.
4. Click **Download with Drift** on a YouTube video, or paste the video address into Drift and start it.

Drift downloads one video per link and uses an available format with audio and video together, preferring MP4. Drift passes the single video URL to the external helper. The development build rejects live, protected and playlist results. It keeps raw metadata and error logs out of the profile.

Use `drift video-helper status`, `drift video-helper enable` or `drift video-helper disable` to manage the setting from a terminal. See [optional video helper](docs/streams.md#optional-video-helper) for version requirements and limits.

## Use Drift

1. Press **Ctrl+V** (**⌘V** on macOS) on the main window to review copied links. You can also select **Add download**, then **Paste from clipboard**.
2. Enter one file or YouTube video URL per line, choose a folder, and select **Start downloads**.
3. Select a filename to pause, resume, cancel, or open its download. Hold **Ctrl** (**⌘** on macOS) to select multiple items. **Remove** clears history entries and any partial data while keeping completed files.

Drift shows a **Review links** prompt when it detects copied links while running. You can turn detection off in **Settings**. The prompt does not start a download until you confirm it.

Source builds let you choose what to do if a file already exists. `--collision number` keeps both files and is the default. `--collision skip` keeps the original and discards the new payload at publication. `--collision replace --name report.pdf` replaces a regular file after a successful transfer. Replacement requires a valid, explicit filename and a single URL.

If a transfer hits a full disk or storage quota, Drift pauses active and queued downloads, keeping partial data. While the engine is running it checks affected folders every 30 seconds and retries when they each report at least 16 MiB available. A separate user quota can still prevent writes. You can also use Resume after freeing space. Jobs that were already paused are left alone.

The destination filesystem needs hard-link support so Drift can publish finished files atomically. New segmented downloads write into one sparse file. Drift records completed 64 KiB blocks after syncing the file. A changed source, fallback download or legacy conversion may need extra space. Servers with limited range support may require starting over when you resume. Signed URLs can be used as direct links, and those URLs are saved in the local queue file.

## Development branch

These changes apply to source builds. The published 0.4.0 packages still use the earlier engine.
See [implementation and verification status](docs/implementation-status.md) for tested features and the [32 release gates](docs/release-gates.md).

- On first use, Drift copies a valid legacy queue to `queue.json.bak` and imports it into `drift.db`. The SQLite database becomes authoritative. Avoid alternating old and new builds against the same download folder. The old queue is a snapshot and will become stale.
- Drift imports complete aligned blocks from matching legacy parts. Cancel or Remove discards the partial directory, including previous versions. Copy that directory first if you need to inspect a failed transfer.
- **Settings → Appearance** offers system, dark, light and high-contrast themes, three accent colors, compact rows and 100–200% interface scaling.
- Press **F1** in the history view to see shortcuts. Edit them in **Settings → Keyboard shortcuts**. Use Ctrl for Command on macOS. The system clipboard shortcuts remain available. **Ctrl+L** still opens Add unless assigned to another command.
- With a single paused, failed or cancelled file selected, **F2** changes its destination name. Renaming clears any prior permission to replace an existing file. Rename completed files in your file manager.
- Use **Ctrl+F** or **⌘F** to search file names and URLs. Click a column heading to sort, reverse, then restore newest-first order.
- In **Add download**, select **Expand batch** to preview ranges like `https://example.org/[a-c]/file[001-010].zip`. Use `*` with the start and end fields. Review the expanded list before starting.

## Command line

See [queues, routing and schedules](docs/automation.md) for automation settings. To control a dedicated foreground instance over authenticated loopback HTTP, see the [local API](docs/local-api.md).

Run `drift --help` for options. When the desktop is open, commands use a same-user Unix socket or a local Windows named pipe. With the desktop closed, downloads run in the foreground.

```sh
drift batch 'https://example.org/file[01-10].zip' --dry-run
drift add https://example.org/file.zip --folder ./downloads --later
drift add https://example.org/guide --header 'Accept: application/pdf' --header 'Accept-Language: en-GB' --later
drift list --json
drift resume JOB_ID
drift pause-all
drift export jobs.csv --status Completed
drift import jobs.csv --dry-run
```

Exports and CLI dry runs omit all query strings and fragments by default. Links that need these fields may stop working. Use `--include-private-urls` with `export` or `--dry-run` only for a private copy. Signed links can grant access to files, and even redacted URLs can contain secrets in their paths. Exports use a new file and support plain text, JSON arrays, CSV and HTML links. Import also reads plain URL tokens from IDM text lists.

Use `--header` once per public header with `add`, `batch` or `import`. Drift accepts `Accept`, `Accept-Language`, `Referer` and `User-Agent`. These values are stored with the job. Drift strips them when changing origins on a redirect or switching to a mirror on another origin. Use a [named login profile](docs/logins.md) for credentials. Command arguments may be visible in shell history and process listings.

For scripts migrating from IDM, Drift accepts a limited set of switches. This example saves a paused job without contacting the server.

```sh
drift /d https://example.org/file.zip /p ./downloads /f Example.zip /q /n
```

Use `/d` with one URL. The folder follows `/p` and the filename follows `/f`. Drift treats `/a` and `/q` as aliases for `--later`. Neither closes the desktop. The `/n` switch is accepted and has no extra effect. Switches are case-insensitive. Use Drift's native commands for other operations. Queue commands with `--json` return schema version 1. Their exit codes are 0 for success, 2 for invalid input, 3 for missing jobs, 4 for conflicts and 5 for an unavailable engine or failed operation.

### Portable profiles

Run `drift --portable` from a writable folder to use `./data`. Put the flag before any command, for example `drift --portable list`. An empty `drift.portable` beside the executable selects the adjacent `data` directory automatically when the flag is absent. The default destination is `data/Downloads`.

Keep downloads, partial files, automation destinations, grabber output and exports inside this profile. Avoid symlinks. Portable mode disables startup registration and keyring logins. Close Drift before moving the entire folder. Drift adjusts saved job paths the next time the profile opens. Older profiles pointing outside `data` may require migration. Keep the folder private.

After a release workspace build, run `python3 packaging/portable.py` to create a ZIP and test its extracted queue before and after a move. Extract the entire archive to use it. On Linux preserve the executable permissions. Optional external helpers require separate installation.

To verify a single file before publishing it, enter an expected checksum in the Add dialog or pass `--checksum sha256:HEX` with the full digest. SHA-1, MD5 and CRC32 are available for legacy lists. A mismatch retains the staged file and marks the job for repair. For failover, add `--mirror URL` with a trusted SHA-256 digest. Drift normally tries mirrors after transient retries are exhausted. Add `--fastest-mirror` to [compare source speeds](docs/start.md#set-connections-and-mirrors) before downloading.

## Build from source

Requires Rust 1.95 or later and a desktop environment with OpenGL support.

```sh
cargo run --locked -j 1
cargo test --workspace --locked -j 1 -- --test-threads=1
```

To build a DEB on Debian or Ubuntu, install `dpkg-dev` and `python3`. The packaging script uses Python to collect third-party license notices at build time.

```sh
cargo build --workspace --locked --release -j 1
packaging/build-deb.sh
python3 browser/package.py extensions dist
node --test browser/background.test.cjs
```

For RPM, Flatpak and AppImage builds, see the [Linux package guide](docs/linux-packages.md).

On Windows x64, install WiX 5, build the workspace in release mode and run `python packaging/windows.py`. The per-user MSI includes the desktop, standalone browser host and native messaging registrations. On macOS run `packaging/build-dmg.sh` after the release build. Copy both apps to the same Applications folder and use the per-user registration command above with `/Applications/Drift.app/Contents/MacOS/drift`. These development packages lack publisher signatures and notarization.

## Test recovery

Run `cargo test --workspace --locked` and `node --test browser/background.test.cjs`. The optional test below needs Python 3.11+, a non-portable debug build and at least 4 GiB of free space. It uses a temporary profile and a local range server, interrupts three processes and checks the final SHA-256.

```sh
cargo build --locked
python3 tools/crash_probe.py
python3 tools/crash_probe.py --stable --mib 512 --kills 0 --connections 4 --mbps 100
```

## License

Zero-Clause BSD (0BSD) + NO CLAUDE (see [LICENSE](LICENSE)). Third-party components retain their licenses.

## Network options in source builds

Use [HTTPS site logins](docs/logins.md) for saved Basic, Digest, bearer or manual cookie credentials. In the desktop, enter a saved profile name or supply SSH connection details for SFTP.

See [remote file transfers](docs/remote-files.md) for FTP, explicit and implicit FTPS, SFTP with an SSH agent, and WebDAV collection browsing.

Use `--proxy socks5h://proxy.example:1080 --no-proxy localhost,example.org` or an HTTP proxy URL. Embedded proxy credentials are rejected. Use [a separate proxy login](docs/logins.md#authenticate-to-an-https-proxy) with an HTTPS proxy. The optional `--user-agent` and `--referer` fields are saved in the queue and dropped on cross-origin redirects. Do not put secrets in them. Set timeouts in seconds with `--connect-timeout` and `--stall-timeout`. Use `--limit-kib 1024` for a combined 1 MiB/s cap across one job's HTTP segments. These options do not configure the external video provider.

### Desktop launch links

A second desktop launch focuses the existing window for the same profile. Use `drift --open` or pass a single link. The development MSI and DEB register the `drift` scheme. The development DMG includes the optional **Review Link in Drift** helper for the URL scheme and Finder.

```sh
drift --open 'drift://add?url=https%3A%2F%2Fexample.org%2Freport.pdf&referer=https%3A%2F%2Fexample.org%2F'
drift --open 'drift://grab?url=https%3A%2F%2Fexample.org%2Fdocs%2F'
```

Percent-encode each complete parameter value. An add link may include a referrer without a query or fragment. Both forms require review in the desktop before any network request for the link. They accept only HTTP and HTTPS addresses and never select a destination, login or overwrite policy. Avoid putting secrets in launch arguments because other local tools can record them. A foreground CLI session holds the profile lock until its transfers finish.

### Desktop integration on the development branch

**Settings → Desktop integration** controls the tray, close behavior, floating window and notifications. All are optional. Closing exits by default. With Minimize or Hide to tray selected, use **Quit Drift** or the Quit shortcut to exit. On Linux, the tray needs a StatusNotifier host. Drift minimizes if no tray is available. The tray menu shows combined speed and schedule count and can pause all active jobs. A session cap can only tighten the shared transfer limit. Select **Use configured limits** to clear it. The cap also clears when you disable the tray or restart Drift.

Notifications omit file names and addresses. Actions and sounds depend on the system notification service. **Open Drift** returns to the application. A single successful transfer also offers **Show in folder**. Desktop notification settings and Do Not Disturb may suppress delivery. At most four notifications wait for actions at once.

The optional floating window accepts pasted links and shortcut files. It hides after the active queue goes idle. Window placement depends on the desktop compositor. Drop a file on either window or run `drift --review-file PATH`. Supported inputs are a single UTF-8 Windows Internet Shortcut, a Linux Type=Link desktop entry, a simple XML Apple web location or a text file with one HTTP(S) link. Maximum size is 32 KiB. Drift reads the URL only and displays it before adding a job. The Windows installer adds **Review link in Drift** to Internet Shortcuts. The DEB offers an Open With entry for recognized shortcut MIME types. On macOS install both apps from the disk image together and choose **Review Link in Drift** from Finder.

### Start at login

Open **Settings → Desktop integration** and choose **Enable start at login** or **Disable start at login**. This button changes the current user's registration immediately. The CLI equivalents are `drift startup status`, `drift startup enable` and `drift startup disable`. Status reports registration only. System policy and login-item permissions still apply.

This setting defaults to off. It uses the Windows user Run key, a macOS user LaunchAgent or an XDG autostart desktop entry. Disable the registration before moving or deleting the app. Drift refuses to overwrite a different installation's entry. Portable mode does not manage startup. For Flatpak and AppImage use desktop startup preferences.

### Updates

[Linux portable update checks and rollback](docs/updates.md) require a publisher-configured build. This checkout has no configured publisher key or feed. For system packages, use the original installation source.

### Privacy and diagnostics

Local panic reporting is optional and off by default. Review, save or clear a local report with `drift diagnostics`. See [privacy and data controls](docs/privacy.md) before sharing any output.
