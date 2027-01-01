# Privacy and diagnostics

Drift works without an account. This page describes development builds and the files to check when sharing a bug report. It is a technical guide. A formal privacy review is pending.

## What stays on the computer

- The queue database contains full download addresses, destination paths, names, settings, login profile references and transfer history. URLs and filenames can reveal sensitive information. Keep the database, SQLite journal files, migration backups and partial directories private.
- For HTTPS logins Drift uses the operating system keyring. With explicit form sign-in, Drift sends the two fields to the selected HTTPS action once. It stores the action, field names, selected session cookie and expiry there. The submitted username and password are discarded. To remove an entry, pause transfers using it and run `drift login forget NAME`. To revoke a credential, use the service that issued it.
- The browser extension stores capture preferences and pending handoff decisions in browser storage. Capture sends eligible download URLs to the installed native host. Page inspection runs when requested. The extension skips private downloads. Browser history and local extension data have separate controls in the browser.
- Clipboard monitoring can identify copied links. Disable it in Settings if you do not want Drift to prompt you. Turn off system notifications if their appearance on a lock screen is a concern.
- A grabber project can contain full addresses, response bodies and offline page copies. Keep archives private and review content before redistribution.

## What crosses the network

Requests go to the download source, redirects, configured mirrors and any proxies in use. Sites can see normal network metadata and request headers. The browser host can check a URL before handing over a download. Stream capture may contact several media servers. External tools use their own network and configuration. Publisher-configured portable builds can request [an update manifest](updates.md). The source checkout has no update feed or crash collection endpoint.

## Review a crash report

Local panic reporting is off by default. Choose **Settings → Privacy and diagnostics**, enable local reports and save. Expand **Example report** to inspect the fields even before opting in. The desktop applies the saved preference before starting its window. From then on, the first Rust panic in the desktop or a worker thread can write a small `last-panic.json` in the profile. A caught panic can also create a record. Power loss, forced termination and native crashes may leave no report.

The report contains a schema number, event type, component category, Drift version, operating system and CPU architecture. It omits the panic message, stack trace, source path, usernames, file names, URLs and request headers. Drift never submits this file automatically.

Use **Refresh saved report** to see a new report while Settings is open, or use these commands. Saving creates a new file. In portable mode choose an output under `data`.

```sh
drift diagnostics preview
drift diagnostics save report.json
drift diagnostics clear
```

A new panic cannot overwrite the stored record. Disabling reports stops future recording. Clear a prior report separately. A report from another version or a modified file can be rejected. Inspect it locally and clear it if no longer needed. Saved copies remain where you put them.

## Sharing download lists

Exports and CLI dry runs omit query strings and fragments by default. This can remove the part of a URL needed to access a file. Use `--include-private-urls` only when you need an exact local copy. URL paths can also contain personal information or access tokens. Inspect every export before sharing it. A URL list does not back up partial downloads.

**Remove** deletes the selected history entries and partial data. Completed files stay on disk. Retain backups before changing versions or clearing a queue. Deleting a history entry does not securely erase earlier database pages, backups, exports, browser records or the content on a remote server.
