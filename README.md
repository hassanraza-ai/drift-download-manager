# Drift Download Manager

Drift is a desktop app for downloading files from direct HTTP and HTTPS links. Paste several links at once, choose a download folder, and manage the queue from one window.

![Drift desktop showing active and completed downloads](docs/drift-desktop.png)

- **Download in parallel.** Drift can run up to five downloads at once and split a large file across up to eight connections when the server supports validated byte ranges.
- **Pause, resume, cancel, or retry.** The queue and partial data are saved locally, so compatible downloads can pick up where they left off after Drift closes.
- **Track transfers.** See the file size, progress, transfer rate, and estimated time remaining. Filter the history and open completed files or their folders.
- **Keep existing files.** Drift adds a numbered suffix if a filename is already taken.

## Run Drift

Drift uses Python 3.10 or later with Tkinter. It has no third-party Python dependencies.

1. Download `drift-0.1.0.pyz` from the [v0.1.0 release](https://github.com/hassanraza-ai/drift-download-manager/releases/tag/v0.1.0).
2. In a terminal in the folder containing the download, run:

   ```sh
   python3 drift-0.1.0.pyz
   ```

   On Windows, use `py drift-0.1.0.pyz`. On Linux, install your distribution's Tkinter package if needed (`python3-tk` on Debian or Ubuntu, `python3-tkinter` on Fedora).

To run from a source checkout, use `python3 -m drift` from the repository root. On Windows, use `py -m drift`.

## Download a file

1. Select **Add download** or press **Ctrl+L** (**⌘L** on macOS).
2. Paste one direct file URL per line, choose a folder, and select **Start downloads**.
3. Select a row to pause, resume, cancel, retry, or open it. **Remove** clears the selected history entries and any partial data. Use your file manager to delete completed files.

The settings control the default folder and concurrency. If a server ignores ranges, lacks a suitable validator, or changes the file, Drift starts the transfer from the beginning. The destination filesystem needs hard-link support so Drift can publish a finished file atomically. NTFS, APFS, and ext4 support this. Segmented downloads temporarily need space for both the parts and the assembled file.

Drift accepts direct links. This release has no browser extension or integration with signed-in browser sessions. Your queue, including pasted URLs, is stored under your local application data folder. Treat that data as private if you download using signed links.

## Test

```sh
python3 -m unittest discover -s tests -v
```

The tests start a local HTTP server to check parallel downloads, resuming, retries, file integrity, queue recovery, and filename collisions.

## License

[Zero-Clause BSD (0BSD)](LICENSE) allows use, modification, and redistribution for any purpose without attribution.
