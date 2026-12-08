# Drift Download Manager

Drift is a Rust desktop app for downloading files from direct HTTP and HTTPS links. Paste several links, choose where to save them, and manage their progress from one window.

- Run up to five downloads at once and use up to eight connections per file when the server supports validated byte ranges.
- Pause, resume, cancel, and retry transfers. Drift saves the queue and compatible partial downloads locally.
- See transfer speed, progress, and time remaining. Filter the queue and open completed files or their folders.
- Keep existing files. Drift adds a numbered suffix when a filename is already taken.

## Install on Linux

Download `drift_0.3.0_amd64.deb` from the [latest release](https://github.com/hassanraza-ai/drift-download-manager/releases/latest). From the download folder, run:

```sh
sudo apt install ./drift_0.3.0_amd64.deb
```

The package targets 64-bit Intel and AMD systems running Debian 12, Ubuntu 22.04, or newer compatible distributions. It includes the compiled Rust app. APT installs any missing desktop libraries, and Drift needs no Python, Tkinter, or Rust toolchain at runtime.

Open **Drift** from your application menu or run `drift` in a terminal. The app opens existing Drift queues, including compatible partial downloads from v0.1.0.

## Capture browser downloads

Install the Drift 0.3.0 DEB first. It registers the native messaging host used by the Chrome, Chromium, and Firefox extensions on Linux.

- **Chrome or Chromium.** Download and extract `drift-chrome.zip`. Open `chrome://extensions`, turn on **Developer mode**, select **Load unpacked**, and choose the extracted folder containing `manifest.json`. Keep that folder in place.
- **Firefox.** Download `drift-firefox.xpi`. Open `about:debugging#/runtime/this-firefox`, select **Load Temporary Add-on**, and choose the XPI. The GitHub build is unsigned, so Firefox requires loading it again after a browser restart. [Firefox installation and signing](https://extensionworkshop.com/documentation/publish/signing-and-distribution-overview/)

Capture starts enabled. Use the extension popup to turn it off. Eligible downloads open Drift if needed and go to its configured download folder. Drift checks direct HTTP and HTTPS links with an anonymous request before taking over. The browser handles private, flagged, session-dependent, unsupported, and already finished downloads. The browser continues until Drift has saved a queue entry. If the browser finishes first or blocks cancellation, the extension discards the reserved entry. If Drift closes before it can start an accepted transfer, resume the saved entry when you reopen it.

Firefox packaged as a Snap or Flatpak needs a working native-messaging portal or proxy. If Firefox prompts for permission to connect to Drift, allow it to use the integration. [Firefox native messaging on confined installations](https://firefox-source-docs.mozilla.org/toolkit/components/extensions/webextensions/native-messaging-portal-design.html)

## Use Drift

1. Select **Add download** or press **Ctrl+L** (**⌘L** on macOS).
2. Paste one direct file URL per line, choose a folder, and select **Start downloads**.
3. Select a filename to pause, resume, cancel, or open its download. Hold **Ctrl** (**⌘** on macOS) to select multiple items. **Remove** clears history entries and any partial data while keeping completed files.

The destination filesystem needs hard-link support so Drift can publish finished files atomically. Segmented downloads temporarily need space for both the parts and the assembled file. Servers with limited range support may require starting over when you resume. Signed URLs can be used as direct links, and those URLs are saved in the local queue file.

## Build from source

Requires Rust 1.95 or later and a desktop environment with OpenGL support.

```sh
cargo run --locked -j 1
cargo test --locked -j 1 -- --test-threads=1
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
