# Drift Download Manager

Drift is a Rust desktop app for downloading files from direct HTTP and HTTPS links and individual YouTube video addresses. Paste several links, choose where to save them, and manage their progress from one window.

- Run up to five downloads at once and configure 1–32 connections per file (currently limited to eight per origin and 16 globally) when the server supports validated byte ranges.
- Pause, resume, cancel, and retry transfers. Drift saves the queue and compatible partial downloads locally.
- See transfer speed, progress, and time remaining. Filter the queue and open completed files or their folders.
- Keep existing files. Drift adds a numbered suffix when a filename is already taken.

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

## Download a YouTube video

1. Install a current [yt-dlp standalone executable](https://github.com/yt-dlp/yt-dlp/releases/latest) on your PATH, for example at `~/.local/bin/yt-dlp` on Linux. Make it executable. Drift’s DEB runs without Python, and the standalone yt-dlp executable also needs no system Python.
2. Install [Deno](https://docs.deno.com/runtime/getting_started/installation/) or [Node.js 22 or later](https://nodejs.org/en/download). Ensure it is on the desktop session’s PATH. See the [yt-dlp YouTube runtime guide](https://github.com/yt-dlp/yt-dlp/wiki/EJS).
3. Click **Download with Drift** on a YouTube video, or paste the video address into Drift and start it.

Drift downloads one video per link and uses an available format with audio and video together, preferring MP4. Restricted, live, or unavailable videos can fail. Drift shows the provider’s error on the queue entry.

## Use Drift

1. Press **Ctrl+V** (**⌘V** on macOS) on the main window to review copied links. You can also select **Add download**, then **Paste from clipboard**.
2. Enter one file or YouTube video URL per line, choose a folder, and select **Start downloads**.
3. Select a filename to pause, resume, cancel, or open its download. Hold **Ctrl** (**⌘** on macOS) to select multiple items. **Remove** clears history entries and any partial data while keeping completed files.

Drift shows a **Review links** prompt when it detects copied links while running. You can turn detection off in **Settings**. The prompt does not start a download until you confirm it.

The destination filesystem needs hard-link support so Drift can publish finished files atomically. New segmented downloads write into one sparse file. Drift records completed 64 KiB blocks after syncing the file. A changed source, fallback download or legacy conversion may need extra space. Servers with limited range support may require starting over when you resume. Signed URLs can be used as direct links, and those URLs are saved in the local queue file.

## Development branch

These changes apply to source builds. The published 0.4.0 packages still use the earlier engine.

- On first use, Drift copies a valid legacy queue to `queue.json.bak` and imports it into `drift.db`. The SQLite database becomes authoritative. Avoid alternating old and new builds against the same download folder. The old queue is a snapshot and will become stale.
- Drift imports complete aligned blocks from matching legacy parts. Cancel or Remove discards the partial directory, including previous versions. Copy that directory first if you need to inspect a failed transfer.
- Use **Ctrl+F** or **⌘F** to search file names and URLs. Click a column heading to sort, reverse, then restore newest-first order.
- In **Add download**, select **Expand batch** to preview ranges like `https://example.org/[a-c]/file[001-010].zip`. Use `*` with the start and end fields. Review the expanded list before starting.

## Build from source

Requires Rust 1.95 or later and a desktop environment with OpenGL support.

```sh
cargo run --locked -j 1
cargo test --workspace --locked -j 1 -- --test-threads=1
```

To build a DEB on Debian or Ubuntu, install `dpkg-dev` and `python3`. The packaging script uses Python to collect third-party license notices at build time.

```sh
cargo build --locked --release -j 1
packaging/build-deb.sh
python3 browser/package.py extensions dist
node --test browser/background.test.cjs
```

## License

Zero-Clause BSD (0BSD) + NO CLAUDE (see [LICENSE](LICENSE)). Third-party components retain their licenses.
