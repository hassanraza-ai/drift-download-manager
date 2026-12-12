# Drift Download Manager

Drift is a Rust desktop app for downloading files from direct HTTP, HTTPS, and anonymous FTP links and individual YouTube video addresses. Paste several links, choose where to save them, and manage their progress from one window.

- Run up to five downloads at once. Choose up to 32 connections per file when the server supports validated byte ranges. The defaults allow 16 simultaneous HTTP requests in total and eight per host. Both limits are adjustable in Settings. Choose the system proxy, a direct connection, or a manual HTTP, HTTPS, or SOCKS proxy with a bypass list.
- Pause, resume, cancel, and retry transfers. Drift saves the queue and compatible partial downloads locally.
- See transfer speed, progress, and time remaining. Filter the queue and open completed files or their folders.
- Keep existing files. Drift adds a numbered suffix when a filename is already taken.

## Install on Linux

Download `drift_0.4.0_amd64.deb` from the [latest release](https://github.com/hassanraza-ai/drift-download-manager/releases/latest). From the download folder, run:

```sh
sudo apt install ./drift_0.4.0_amd64.deb
```

The package targets 64-bit Intel and AMD systems running Debian 12, Ubuntu 22.04, or newer compatible distributions. It includes the compiled Rust app. APT installs any missing desktop libraries, and Drift needs no Python, Tkinter, or Rust toolchain at runtime.

Open **Drift** from your application menu or run `drift` in a terminal. Drift imports existing queues into SQLite on first launch, saves a copy as `queue.json.bak`, and keeps compatible partial downloads from v0.1.0.

## Capture browser downloads

On Linux, install the Drift DEB to register the native messaging host for Chrome, Chromium, and Firefox. On macOS, build Drift from source and register the host for your user account. Point `--app` to the executable you plan to keep installed.

```sh
cargo build --locked --release -j 1
python3 browser/package.py macos-hosts "$HOME/Library/Application Support" --app target/release/drift
```

On Windows, use PowerShell to build and register the host for your user account. Keep `drift.exe` and `drift-browser-host.exe` together at the registered location.

```powershell
cargo build --locked --release -j 1
python browser/package.py windows-hosts "$env:LOCALAPPDATA\Drift\BrowserHosts" --app target/release/drift.exe
```

- **Chrome or Chromium, and Edge on macOS or Windows.** Download and extract `drift-chrome.zip`. Open your browser’s extensions page, turn on **Developer mode**, select **Load unpacked**, and choose the extracted folder containing `manifest.json`. Keep that folder in place.
- **Firefox.** Download `drift-firefox.xpi`. Open `about:debugging#/runtime/this-firefox`, select **Load Temporary Add-on**, and choose the XPI. The GitHub build is unsigned, so Firefox requires loading it again after a browser restart. [Firefox installation and signing](https://extensionworkshop.com/documentation/publish/signing-and-distribution-overview/)

Capture starts enabled. Use the extension popup to turn it off. Eligible downloads open Drift if needed and go to its configured download folder. Drift checks direct HTTP and HTTPS links with an anonymous request before taking over. The browser handles private, flagged, session-dependent, unsupported, and already finished downloads. The browser continues until Drift has saved a queue entry. If the browser finishes first or blocks cancellation, the extension discards the reserved entry. If Drift closes before it can start an accepted transfer, resume the saved entry when you reopen it.

Open **Settings** in the extension popup to allow or block specific hosts, filter file extensions, or set a minimum size. Use `*.example.com` to match subdomains. Blocked hosts take precedence. With a minimum size configured, downloads whose size is unknown stay in the browser. The filters apply to automatic capture.

**Capture mode** can take over eligible downloads automatically, show a toolbar badge and ask while the browser download is active, or capture only links you select. In ask mode, the browser continues downloading until you choose **Move to Drift** and the desktop app saves the queue entry.

The extension popup shows active and queued Drift downloads and can open or focus the desktop app.

Firefox packaged as a Snap or Flatpak needs a working native-messaging portal or proxy. If Firefox prompts for permission to connect to Drift, allow it to use the integration. [Firefox native messaging on confined installations](https://firefox-source-docs.mozilla.org/toolkit/components/extensions/webextensions/native-messaging-portal-design.html)

Right-click an HTTP or HTTPS link and choose **Download link with Drift**. Right-click the page for **Review page links with Drift** or **Review video and audio with Drift**, or use the matching buttons in the toolbar popup. Filter by text or file extensions, select the links you want, then choose **Add to Drift**. Drift accepts up to 100 selected links per batch and uses the configured categories and queues. [Chrome temporary tab access](https://developer.chrome.com/docs/extensions/develop/concepts/activeTab), [Firefox temporary tab access](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/activeTab_permission)

## Download a YouTube video

1. Install a current [yt-dlp standalone executable](https://github.com/yt-dlp/yt-dlp/releases/latest) on your PATH, for example at `~/.local/bin/yt-dlp` on Linux. Make it executable. Drift’s DEB runs without Python, and the standalone yt-dlp executable also needs no system Python.
2. Install [Deno](https://docs.deno.com/runtime/getting_started/installation/) or [Node.js 22 or later](https://nodejs.org/en/download). Ensure it is on the desktop session’s PATH. See the [yt-dlp YouTube runtime guide](https://github.com/yt-dlp/yt-dlp/wiki/EJS).
3. Click **Download with Drift** on a YouTube video, or paste the video address into Drift and start it.

Drift downloads one video per link and uses an available format with audio and video together, preferring MP4. Restricted, live, or unavailable videos can fail. Drift shows the provider’s error on the queue entry.

Paste a direct `.m3u8` URL to download a completed HLS playlist with same-origin segments. Drift selects the highest-bandwidth compatible variant and saves MPEG-TS or fragmented MP4. MPEG-TS streams can use standard AES-128 encryption with a key served by the playlist origin. Interrupted downloads resume from the last saved segment when the playlist still matches. For a live playlist, Drift saves new segments as they appear until the stream ends or reaches two hours or 4 GiB. Select **Save recording** or run `drift save-recording ID` to publish the segments captured so far.

Paste a direct `.mpd` URL or select it in the browser extension to download a same-origin, static DASH presentation in fragmented MP4. Drift resumes from saved segments and uses FFmpeg from PATH when the manifest provides separate audio and video tracks. Install FFmpeg and resume the job if it is missing.

Use **Review media** in the extension popup to list media links from players and resources already loaded by the current tab.

## Use Drift

1. Press **Ctrl+V** (**⌘V** on macOS) on the main window to review copied links. You can also select **Add download**, then **Paste from clipboard**.
2. Enter one file or YouTube video URL per line, choose a folder, and select **Start downloads**.
3. Select a filename to pause, resume, cancel, or open its download. Hold **Ctrl** (**⌘** on macOS) to select multiple items. **Remove** clears history entries and any partial data while keeping completed files.

Use **Batch download** to preview numbered and lettered links before adding them to the queue. The dialog supports patterns such as `file[001-100].zip`, `[a-z]/index.html`, `img/{1..12}.jpg`, and numeric `*` wildcards. Select **Check URLs** to see HTTP status, reported size, and existing filenames as results arrive. You can skip or stop checks and start downloads at any time.

Use **New queue** to give a group of downloads its own folder and concurrent download limit. Select a queue from the dropdown before adding links, or pass `--queue NAME` on the command line. Select **Priority** to give urgent downloads an earlier turn while older downloads continue to advance.

Under **Categories**, assign file extensions to a queue and optionally a folder. Drift uses the first matching rule when you add a URL. You can also manage these rules with `drift category list` and `drift category save`.

Use **Schedules** to start or pause a queue after a delay, at a repeated interval, or at a local time on selected days. Calendar schedules use an IANA time zone. They skip clock times that disappear when the clock moves forward and use the first occurrence when the clock moves back. By default, an overdue schedule runs once when Drift opens or wakes. You can also skip runs that are more than five seconds late or allow runs up to an hour late. For example, use `drift schedule add Morning --at 08:00 --timezone Europe/London --days Mon,Wed,Fri --missed within-hour`.

When adding a single file, you can enter an expected SHA-256, SHA-1, MD5, or CRC32 checksum. Drift checks the completed data before publishing the file. On a mismatch, the queue entry shows both values and the data stays in the staging folder. For one direct download with a checksum, add mirror URLs in the dialog or repeat `--mirror URL` on the command line. Drift tries those URLs in order after the primary source fails.

Drift shows a **Review links** prompt when it detects copied links while running. You can turn detection off in **Settings**. The prompt does not start a download until you confirm it.

Use **Settings → Clipboard filters** to set a minimum link count, require filename extensions, or choose allowed and ignored hosts. Enter `*.example.org` to match subdomains. **Never ask for host** adds a host to the ignored list from the clipboard prompt. These choices apply to automatic prompts. You can still paste links manually.

The destination filesystem needs hard-link support so Drift can publish finished files atomically. Segmented downloads write directly into a sparse staging file and periodically checkpoint completed blocks. Servers with limited range support may require starting over when you resume. Signed URLs can be used as direct links, and those URLs are saved in the local queue file.

Anonymous FTP and FTPS links use a direct passive connection and transfer files in binary mode. Use `ftps://` for implicit TLS on port 990 or `ftpes://` for explicit TLS on port 21. Drift verifies the server certificate against the platform trust store. Use **Direct** in proxy settings when a manual proxy or an FTP proxy is configured. Drift resumes from a saved offset when the server reports the same size and modification time and supports FTP restart. Otherwise it starts from the beginning.

Select **Browse server** to open a WebDAV collection or an anonymous FTP or FTPS directory. Browse its subdirectories, select files, and add them to the queue. `drift webdav list URL --files` and `drift ftp list URL --files` print downloadable file URLs for use with `drift import`.

For an authenticated FTPS server, save the username and password under **Site login** using the server URL, for example `ftpes://example.test:21`. Then use `ftpes://user@example.test/path/file.zip` to download a file or enter its directory in **Browse server**. Use the corresponding `ftps://` scheme for implicit TLS.

Use **Site login** or `drift site-login save HTTPS_URL USERNAME` to save credentials in the operating system’s credential store. Drift uses the login for downloads and WebDAV only when that HTTPS origin issues a Basic or Digest authentication challenge. Use **Forget login** or `drift site-login forget HTTPS_URL` to remove it.

Open **Site headers** or run `drift site-headers save SITE_URL` to save headers such as `Cookie`, `Referer`, `User-Agent`, or a bearer token. Drift keeps the values in the operating system’s credential store and applies them only to the specified HTTPS origin.

Add a file with `sftp://user@host/path/file.zip` to download it over SSH. Open **SFTP host key** to inspect and save the fingerprint after verifying it with the server operator. The CLI equivalents are `drift sftp inspect SFTP_URL` and `drift sftp trust SFTP_URL SHA256:FINGERPRINT`. Drift supports SSH agent keys, standard keys in `~/.ssh`, and passwords saved under the SFTP server address with **Site login**. Resume uses the remote file size and modification time.

Open **Site grabber** or use `drift site start URL NEW_PROJECT_DIR` to mirror an HTML site into `NEW_PROJECT_DIR/files`. Open `files/index.html` to browse the saved copy. The crawler follows robots.txt, stays on the starting origin, rewrites supported HTML and CSS links, and records progress in the project directory. Use `drift site status PROJECT_DIR` to view that progress and `drift site resume PROJECT_DIR` to continue. Use `drift site export PROJECT_DIR OUTPUT.zip` for a shareable offline copy.

Enable **Record HTTP for WARC export** when creating a site project, or pass `--record-warc`, to retain original response data. Use **Export WARC** or `drift site export-warc PROJECT_DIR OUTPUT.warc` to package the recorded requests and responses.

For an authenticated HTTPS crawl, save the site credentials in **Site login** and enable **Use saved HTTPS site login** in the project, or pass `--use-site-login`. Site grabber uses the login on a Basic or Digest challenge from the starting origin. Public crawls reuse eligible robots.txt responses for up to 24 hours. [Robots Exclusion Protocol](https://www.rfc-editor.org/rfc/rfc9309.html)

Open a `drift://add?url=ENCODED_URL` link to review a download in the desktop app or a `drift://grab?url=ENCODED_URL` link to prefill Site grabber. The Linux desktop package registers the `drift` URL scheme.

To make a **Send to Drift** bookmarklet, save this as the address of a browser bookmark. Use it on the page whose address you want to review in Drift.

```javascript
javascript:void(/^https?:$/.test(location.protocol)&&(location.href="drift://add?url="+encodeURIComponent(location.href)))
```

On Windows, run `packaging/windows/build-msi.ps1` with WiX after building the release binaries. The per-user installer adds a Start menu entry, registers Drift links, and registers the native host for supported browsers. Right-click a `.url` Internet shortcut in File Explorer and choose **Download with Drift** to review its URL.

On Linux, `packaging/build-deb.sh` and `packaging/build-rpm.sh` package the release binary with browser host registrations.

Run `packaging/build-appimage.sh` with `appimagetool` installed to create a Linux AppImage. Keep the AppImage at its installed path, then run it with `--register-browser` to enable the native host for your browser account. The registration command uses Python 3. [AppImage packaging](https://docs.appimage.org/reference/appdir.html)

Run `packaging/build-flatpak.sh` after installing the Freedesktop Platform and SDK version 25.08 to create a Flatpak bundle. Install it with `flatpak install --user PATH_TO_BUNDLE` and launch it with `flatpak run io.github.hassanraza_ai.Drift`. The bundle gives Drift access to the configured Downloads folder and keeps its profile under `~/.var/app/io.github.hassanraza_ai.Drift`. Browser registration, login startup, and host keyring integration are pending for this package. [Flatpak build documentation](https://docs.flatpak.org/en/latest/first-build.html)

On macOS, `packaging/macos/build-dmg.sh target/release/drift` creates a disk image with **Drift.app**. Pass both the Apple Silicon and Intel build paths for a universal image. For distribution, set `DRIFT_MACOS_SIGNING_IDENTITY` to a Developer ID Application identity and `DRIFT_NOTARY_PROFILE` to the keychain profile used by Apple’s notary tool. [Apple’s distribution instructions](https://developer.apple.com/documentation/xcode/packaging-mac-software-for-distribution)

Run `drift --portable` from a writable folder to keep its queue, trusted SFTP hosts, and default downloads in `data/` alongside the executable. Add `--portable` before CLI commands to use the same queue. Move the executable and its `data/` folder together while Drift is closed. Portable mode disables browser handoff, and saved site passwords use the current computer’s credential store.

On Windows, `packaging/windows/build-portable.ps1` builds a ZIP with a **Drift Portable** launcher.

Select **Change address** on a paused or failed file download when its link expires. Drift verifies the replacement and keeps saved ranges when the server reports the same file size and validator.

Right-click a download and choose **Properties** to see its URL, mirrors, save path, queue, speed, and checksums. On a completed job, **Verify file** compares the saved file against the checksum you enter.

A schedule that starts a queue can notify you when those downloads settle or close Drift after a successful run. The close action gives you 60 seconds to cancel.

Right-click a paused or queued download and choose **Schedule download** to start just that file at a set time. From the CLI, run `drift schedule add NAME --in MINUTES --job ID`. The schedule follows the download if you move it to a different queue.

Select **All queues** in the schedule editor to start or pause downloads across your queues. The CLI equivalent is `drift schedule add NAME --in MINUTES --all --action start|pause`.

Turn on **Show desktop notifications when downloads finish** in Drift’s settings to receive a notification for completed or failed transfers. On Windows, desktop notifications use the Start menu shortcut created by the MSI.

Enable **Open Drift at login** in Settings to start Drift when you sign in. The setting applies as soon as you change it and is available in the regular desktop profile. On macOS, launch Drift from the installed app bundle and approve it in Login Items if prompted. [Apple login items](https://developer.apple.com/documentation/servicemanagement/smappservice)

Open **Settings → Appearance** to follow the system theme or choose light or dark mode. Choose an accent color, turn on high contrast, adjust the download list density, or set the interface scale from 100% to 200%. Save settings to apply your choices.

Search the queue by download name or category. Press **F1** to see keyboard shortcuts for adding downloads, searching, selecting, pausing, resuming, and removing entries.

Click a download column heading to sort and click it again to reverse the order. Right-click a heading to move it left or right or reset the view. Drift saves the column layout and sort order for each queue and status view.

Select downloads and use **Move to queue** to change which queue controls them. Their destination folders and partial files stay in place. You can also use `drift move QUEUE ID...`.

Choose **Import / export** or drop a TXT, CSV, JSON, or HTML link list onto the window. Internet shortcut files also open a download preview. Confirm the links, queue, and save folder before adding them. Export can filter by queue and status, and it writes to a new file.

In **Settings**, choose what Drift does when a download finishes with a filename that already exists. **Keep both** adds a numbered suffix. **Replace existing file** publishes the new file in its place. **Skip download** records the job as skipped and keeps the original file.

## Command line

Use `drift list [--status STATUS] [--json]` to read saved queue entries and `drift show ID [--json]` to look up a download. JSON output strips query strings and fragments, preserving the video ID for YouTube links.

On Linux, macOS, and Windows, the open desktop app accepts `drift add URL`, `drift pause ID`, `drift resume ID`, and `drift remove ID` from the same local user. Use `--later` to save links in a paused state while the app is closed. Add `--dry-run` to `drift batch 'https://example.test/file[01-04].zip'` to print the expanded URLs.

Use `drift import FILE --dry-run` to validate a URL list. Remove `--dry-run` to enqueue the links, or add `--later` to save them paused. `drift export FILE --status completed` writes the matching links to a new file. Drift recognizes `.json`, `.csv`, `.html`, and `.htm` extensions and uses plain text by default. CSV files need a `url` column. HTML import reads absolute HTTP, HTTPS, and anonymous FTP links from anchor elements.

Choose a preferred video resolution when adding an HLS or DASH manifest, or use `drift add URL --video-height 720`. Drift selects the highest advertised resolution at or below that preference. If all advertised resolutions are higher, it uses the lowest one.

Run `drift serve` to use the [authenticated local API](docs/local-api.md) for queue commands and live progress.

Configured release builds can check a [signed update feed](docs/update-feed.md) from **About Drift** or with `drift update check`.

## Build from source

Requires Rust 1.95 or later and a desktop environment with OpenGL support.

```sh
cargo run --locked -j 1
cargo test --workspace --locked -j 1 -- --test-threads=1
```

Run the rate-limited loopback benchmark with:

```sh
cargo test --locked -p drift-engine --lib -j 1 segmented_http_throughput -- --ignored --test-threads=1 --nocapture
```

The benchmark requests 1, 2, 4, 8, and 16 connections against the same origin. Set `DRIFT_BENCH_MIB` to change the generated file size and `DRIFT_BENCH_CHUNK_DELAY_MS` to change the per-stream delay between 64 KiB chunks.

Use **Total bandwidth limit** in Settings to cap the combined speed of active HTTP and FTP downloads. Add **Scheduled bandwidth limits** to change the cap at specified local times and on selected days. The first matching profile applies to active downloads, with the total limit used outside those hours. A profile may span midnight and uses the day on which it starts.

Right-click a paused or queued download and choose **Limit speed** to set its own cap. You can also run `drift speed ID KIB_PER_SECOND`. Set it to 0 to clear the per-download cap.

The manual CI workflow also runs a 4 GiB recovery test. It interrupts a transfer three times, checks the recovered progress, and compares SHA-256 hashes of the source and completed file. To run a smaller version locally:

```sh
DRIFT_CRASH_TRANSFER_MIB=64 cargo test --locked -p drift-engine --lib -j 1 large_file_survives_three_process_kills -- --ignored --test-threads=1 --nocapture
```

To build a DEB on Debian or Ubuntu, install `dpkg-dev` and `python3`. The packaging script uses Python to collect third-party license notices at build time.

```sh
cargo build --locked --release -j 1
packaging/build-deb.sh
python3 browser/package.py extensions dist
node --test browser/background.test.cjs
```

## License

[Zero-Clause BSD (0BSD)](LICENSE) allows use, modification, and redistribution for any purpose without attribution. Third-party components retain their licenses.
