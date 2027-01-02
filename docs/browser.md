# Capture browser downloads

The extension sends eligible downloads to the installed Drift native host. Use a matching extension, host and desktop build. The host must be registered for the current browser and installation path.

## Connect a browser

The development DEB, RPM and per-user MSI include native messaging registrations. For a per-user source installation on Linux or macOS, build the workspace first. From the checkout run the following commands with the absolute path to the installed Drift executable.

```sh
python3 browser/package.py install-user /absolute/path/to/drift
python3 browser/package.py extensions dist
```

In Chrome or Chromium, extract the Chrome ZIP and select **Load unpacked** from the extensions page in developer mode if your administrator permits it. In Firefox, load the XPI through **This Firefox** in the debugging page. A temporary extension is removed when Firefox restarts. Development builds have no store approval.

For a source install, remove the browser registrations before moving Drift. Use the original path and the same user profile. Then register the new executable.

```sh
python3 browser/package.py uninstall-user /absolute/path/to/drift
```

Both commands can be repeated. They check all six manifests and the launcher first. If any file differs, or a registration path includes a symbolic link, check the reported path before retrying. Uninstalling leaves other browser settings, directories, extensions and the Drift executable in place. For packaged installations use your package manager.

A sandboxed browser may require a native messaging portal. A temporary AppImage mount cannot provide a stable path for a registered host.

The extension checks host capabilities before sending a new URL. A 0.4 host with the original ping reply can still handle ordinary downloads. Update the native host to send batches or media manifests. If the versions are incompatible, automatic capture leaves the download in the browser.

## Optional video button

The YouTube button sends a single video link to Drift when you click it. Before using it, enable the [external video helper](streams.md#optional-video-helper) in Drift’s settings. Site terms apply. Use this only for videos you have permission to save.

## Choose what to capture

Use **Open Drift** to launch or bring the desktop to the front. **Check transfers** takes a snapshot without launching the app. Each running transfer shows the percentage or bytes received and current speed. The desktop leaves out filenames, IDs, paths and URLs. These buttons appear with a compatible native host.

In the desktop app, open **Settings → Browser capture** and clear **Browser capture** to stop automatic takeover in every browser using this profile. This change takes effect immediately, even if you cancel the settings dialog. You can also run `drift browser-capture disable`, `drift browser-capture enable` or `drift browser-capture status`. Manual commands stay available. Turning capture back on leaves each browser’s own settings intact.

Install the matching host and extension. With the desktop switch off, the extension does not send new automatic download addresses to the host. The current host also refuses automatic checks and reservations from older extensions. Existing handoffs can still finish. The default is enabled for existing and new profiles. An empty `browser-capture.disabled` directory in the profile records an opt-out so the host can check it before making a network request or starting Drift.

Under **Automatic capture rules**, turn on **Ask before capture** and save to review each eligible download in a separate tab. The browser keeps downloading during the 20-second window. Choose **Use Drift** to authorize the full URL, including hidden query values. Closing the tab, choosing **Keep in browser**, timing out or starting another download while one prompt is open leaves those downloads in the browser. If the file has already finished, Drift skips the transfer. By default, eligible downloads use automatic capture without a prompt.

For **Only sites** and **Skip sites**, use domains such as `example.org` or `*.example.org` to include the domain and its subdomains. Other globs match the whole host. For example, `cdn-?.example.*` allows a single character after the hyphen and any suffix. Prefix a regular expression with `re:`, as in `re:^cdn[0-9]+\.example\.org$`. These patterns always match the whole hostname, ignoring case. They support literal letters, digits, hyphens, underscores, escaped dots, single-character wildcards (`.`), positive character classes and `?`, `*`, `+` repetitions. Use separate entries for alternatives. Use ASCII or punycode hostnames and up to 4,096 characters per list. Invalid patterns prevent saving. An invalid stored rule disables automatic capture until corrected.

Use the extension popup to pause capture or exclude a site, file type or small file. Under **Automatic capture rules**, use **Only sites** and **Only types** for a narrower selection. When both lists have entries a download must match both. Site names include subdomains. File types support compound extensions such as `tar.gz`. Separate entries with commas. Skip lists take precedence. Drift rechecks the rules before requesting cancellation. Turn off **Capture downloads** to use only manual commands. The extension ignores private downloads, unsafe items and unsupported URLs. For a single target, right-click and choose the Drift command for the link, media or page. On a linked image the media command downloads the image and the link command downloads the target. The page command downloads the document. Use Site grabber for an offline site. Open **Page links** or **Media** to inspect the active tab on demand. Select **Captions & posters** to review public HTTP or HTTPS links for video posters, subtitle tracks and captions on the current page. It can also find recently loaded VTT, SRT and TTML resources. Choose the files to save separately. Drift does not embed these in a movie.

Use **Show media panel** to place a temporary picker on the current page. Choose a file or playlist, open Drift’s extension again and select **Media**. Review the selected host and path, choose the stream quality if offered and press the send button. Your choice expires on navigation or if the source disappears from the scan. Choose **Close** or press Escape inside the panel to discard the choice. Open the panel again to refresh the list. The panel works on demand in the main document and does not send anything to the desktop by itself.

A `blob:` address is local to the browser. Drift never sends it to the download manager. If the player only exposes this type of address, use the site's download button or start playback and choose **Media** again. The extension checks the current page for ordinary HTTP or HTTPS media files and playlists, including lazy-loaded sources. Review the host and path before selecting a result. A page can load several unrelated videos.

To review a whole page, right-click the page or a link and choose **Download all links with Drift…**. Drift opens a review tab with up to 500 direct links. The list starts with nothing selected. Filter by site, filename or extension, then choose **Select visible links**. Changing the filter keeps earlier selections and shows how many are hidden. **Clear all** clears hidden selections too. **Save paused** starts checked. Leave the original page open and unchanged until you send the links.

The review tab gets a single-use reference valid for 15 seconds while the tab opens. The review itself has no countdown. If you reload it or navigate away from the original page, open a fresh review from that page. This menu action skips private tabs.

Choose **Recent** to review up to 100 completed browser downloads. Drift excludes flagged items and private downloads. Selecting a recent URL creates a new download and leaves the browser's copy intact.

Filter by site, filename or a comma-separated extension list such as `pdf, zip`. The site field includes subdomains. Query strings stay hidden and are preserved when you send the link. **Select visible links** affects only the filtered list. Check the hidden selection count before sending or use **Clear all** to start over. **Save paused** lets you inspect jobs in the desktop before starting them.

For a media manifest, check [stream compatibility](streams.md).

## Review with a saved site login

In a normal HTTPS tab, select one visible direct file link from the same origin. Choose **Review with a site login…**. This sends the full file URL, the browser user agent and the site origin as the referrer. The extension leaves browser cookies and the current page path in the browser. The option is unavailable for private tabs, recent downloads and media manifests.

In Drift, check the destination, referrer and user agent, then enter a [saved HTTPS login](logins.md) if needed. The profile can supply cookies from your system keyring. Editing the link clears these fields. Nothing is queued until you confirm in Drift. Choose whether to start or save paused in the desktop dialog.

## Review a link in a private window

Automatic capture, the context menu, the media panel and recent-download import skip private tabs. To review links manually, first allow the extension in private windows in your browser’s extension settings. The extension uses the [Chromium](https://developer.chrome.com/docs/extensions/reference/manifest/incognito) and [Firefox](https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/incognito) spanning mode. It keeps the private review state in the popup and does not write private links or confirmations to extension storage.

1. In the private tab, open Drift’s extension and enable **Review links in this private tab**.
2. Choose **Page links**, **Media** or **Captions & posters**. Select what you want.
3. Confirm that Drift can save the selection, then press **Send**. Changing the selection requires a fresh confirmation. Closing the popup ends review.

**A transfer to the desktop leaves private browsing.** Drift stores the full URL, including query values hidden during review, in its normal queue. The record and any downloaded files remain after the private window closes. Leave the selection unsent to avoid this.

## Recover an interrupted handoff

Before reserving an automatic download, Drift makes an anonymous HEAD request. If the server explicitly reports that HEAD is unavailable (405 or 501), Drift requests the first byte and checks the returned headers within the same four-second deadline. A server can ignore the range and start a full response. Drift drops that response after inspecting the headers. A refused login, HTML response, invalid range or conflicting size leaves the browser in control. For single-use URLs, exclude the site before starting the download.

When the browser reports a file type, compatible hosts receive its MIME type without parameters for [category routing](automation.md). Older hosts still receive just the link for the reservation. The desktop reserves a paused job before the extension cancels a browser download. The extension checks the item again before cancellation. If the browser finished first, Drift discards the reservation. If cancellation succeeded and the browser history entry disappeared, Drift keeps the reserved copy. A lost acknowledgement can be retried after the browser restarts. A short-lived reservation can remain in the desktop for manual review.

If a job appears twice, pause it and check the browser's download history and destination folder before resuming. A completed browser download should stay intact. Avoid removing a partial transfer until you know which copy to keep.
