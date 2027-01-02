# Your first download

Start with a direct link to a file you have permission to save. The development build supports multiple queues, scheduled transfers, checksum verification and browser capture. The published 0.4.0 package has an earlier feature set.

## Set up a new profile

The first desktop launch with an empty new profile offers setup. Choose your download folder and whether Drift should offer to review links copied to your clipboard. **Later** leaves your preferences unchanged. Open **Setup and import** in the sidebar to return at any time.

The [browser guide](browser.md) covers extension installation and recent browser downloads. Drift checks local paths for FFmpeg, ffprobe and yt-dlp without running them. Direct file downloads work without these tools. The [optional video helper](streams.md#optional-video-helper) is off until you enable it. [Stream capture](streams.md) uses FFmpeg and ffprobe.

To import links, drop a list into the setup window or paste its full path. Choose **Read list** and **Save and review links**. Review the URLs in the add dialog. **Save paused for later** starts checked. Nothing is added until you confirm. Drift accepts text, a JSON array of URLs, CSV, HTML and best-effort IDM or EF2 lists. Use the CLI for lists over 1 MiB of extracted links.

## Filter automatic clipboard suggestions

Open **Settings → All downloads** and enable **Detect links on the clipboard**. Under **Clipboard filters**, choose whether to suggest only HTTPS links or skip URLs with a query or fragment. Enter comma-separated extensions such as `pdf, tar.gz` or site names such as `example.org`. Empty allow lists accept any extension or site. Ignored sites take precedence. Both site lists include subdomains. **Minimum matching links** applies after the other filters.

For suggestions from one site, **Ignore** adds that host to the saved exclusion list. Remove it in Settings to see suggestions again. Copying a URL from Drift does not trigger a new suggestion.

Drift reads clipboard text locally to apply these filters. It only suggests links when the copied text contains one supported URL per nonblank line. Changing the rules or turning monitoring off clears the current suggestion. Manual paste bypasses the filters and still opens review.

## Find a setting

Open **Settings** and choose a page. You can switch pages without losing your draft. Use **Save settings** to apply it. If another command saved different preferences in the meantime, reopen the dialog to review the new values. **Cancel** discards the draft. Start at login, the browser capture switch and clearing reports take effect immediately.

| Page | What you can change |
|---|---|
| Desktop integration | Language, appearance, tray, closing the window, floating window, start at login and keeping the computer awake |
| All downloads | Simultaneous jobs, the optional video helper and clipboard rules |
| Connections | Per-file, global and per-origin connection limits |
| Proxy | Manual proxy, proxy login, exceptions or a PAC rule for the next download |
| Site logins | HTTPS and SFTP profile names for the next download. Manage secrets in the [system keyring](logins.md) |
| Category | Review file types and open the [category editor](automation.md) |
| Save to | Default download folder |
| Schedules | Review active and disabled schedule names and open the schedule editor |
| Site grabber | Choose page, byte, delay and parallel request limits for the project wizard |
| Browser capture | Turn automatic capture on or off across browsers. [Per-browser rules](browser.md) stay in the extension |
| Notifications and sounds | Completion and failure alerts and their sounds |
| Shared limits | Set global and per-origin speed limits |
| Advanced | History layout, grouping and keyboard shortcuts |
| About and updates | Version information and updates for supported installations |
| Privacy and diagnostics | Local panic reports, review and removal |

When the save button names another editor, it opens that editor after saving. Save from **Proxy** or **Site logins** to carry both sets of fields into one **Add download** form. The next form starts empty. Save from **Site grabber** to pass limits to the project wizard. No download or crawl starts automatically. For local scripting, see [CLI preferences](automation.md#inspect-and-change-local-preferences).

## Save a file

1. Open Drift and choose **Add download**. Paste one URL per line. On the main window you can also press Ctrl+V, or Command+V on macOS.
2. Pick a folder with enough free space for the file. Use a local folder that supports hard links. Leave the collision setting at **Number** to keep an existing file.
3. If the publisher supplied a SHA-256 digest, enter it in the checksum field. Start the transfer or save it for later.
4. Select the job to pause or resume it. Open the destination folder when the download finishes. Check the status before opening the file.

If the source changes or stops accepting ranges, Drift may have to start again. **Cancel** discards partial data. **Remove** clears the history entry and any partial files. Already completed files remain on disk.

When an HTTP server supplies a valid modification date, Drift tries to preserve it on the saved file. The date comes from the server. Use the publisher’s checksum to verify the contents.

## Handle a checksum mismatch

Select the job marked **Needs repair**. Compare the expected and received digests in the status details. Drift keeps the mismatched bytes in the partial folder and leaves the final filename unused. Do not open or run the partial file.

If you need to retain the partial data, leave the job in place. In the cancellation dialog, **Keep downloads** closes the dialog without removing the bytes. Once you have confirmed the source and checksum, choose **Cancel**, confirm **Cancel downloads**, then choose **Resume / Retry** to fetch a fresh copy with the same expected digest. If the original digest was entered incorrectly, add a new job with the corrected value.

## Check a saved file

Select one completed download and open **Properties**. If you supplied a checksum, choose **Verify checksum** to compare the file on disk against that original value. Otherwise use **Calculate SHA-256** and compare it with a digest from the publisher. **Copy checksum** copies the algorithm and digest.

The check runs in the background. Choose **Stop checking** or close the dialog to stop. Drift reads the file without changing it or the download history. A mismatch after completion means you should avoid opening the file. If the path is missing, linked, or changes during the check, resolve the file issue and check again.

## Set connections and mirrors

For direct HTTP and HTTPS files, expand **Connection and proxy** to choose 1–32 connections. A zero uses the app default. The global and per-origin ceilings still apply. If the server lacks safe byte ranges, Drift uses one stream.

To add fallback sources, enter one original link, its trusted `sha256:` checksum and one mirror URL per line under **Alternate download links**. Mirrors cannot use a saved site login. Checksum verification applies to every source. Drift keeps the original site’s referrer and custom user agent off mirrors at other origins.

By default Drift tries the primary link first, then uses mirrors if transient retries run out. To compare the primary with up to seven mirrors, select **Compare source speeds before downloading** or pass `--fastest-mirror` with `--mirror` and `--checksum`. Only enable this for trusted mirrors of the same HTTP or HTTPS file. Each mirror receives a request even when the primary works.

Drift asks for the first 128 KiB of each source with up to four simultaneous requests and a five-second timeout per source. The samples consume network data and are discarded. A server that ignores ranges can send extra data before Drift closes the response. The first valid range response in input order establishes the comparison length. Matching samples are ranked by bytes per second, including connection time. Other sources stay at the end in input order. Short samples cannot guarantee sustained speed.

Open **Properties** to see the saved order. Pausing during comparison discards incomplete results. Once the comparison finishes, the order survives a pause or restart. Cancel the job and retry to measure again.

To change the priority, connection count, timeout, proxy or login for an existing direct download, pause it and right-click **Transfer settings**. Save and resume. Use **Limit speed** to change the speed while running.

## When a drive fills up

If the download drive fills up, Drift pauses active and queued jobs. It checks every 30 seconds for at least 16 MiB of free space in each affected destination. Free enough space to finish your downloads. Manually paused jobs stay paused.

A queue save warning can also mean the drive holding your Drift profile is full. Free space on that drive and leave the desktop open. It retries failed job saves every five seconds. If the file already appears in the destination, avoid adding it again while Drift finishes saving its history.

## When a server asks Drift to wait

A temporary HTTP failure returns the download to the queue and frees its slot. Select the job or use `drift list` to see the next eligible time and attempt number. Drift saves the deadline and source along with the retry count. Closing and reopening the app during that wait keeps the deadline. Pausing stops automatic dispatch. Resuming a paused job still honors any remaining wait.

The queue allows up to ten attempts per source for transient network errors, five for retryable server errors and three for interrupted bodies. Server delays take precedence up to one day. Without one, HTTP 429 waits 30 seconds and retryable 5xx responses wait five seconds. When five queued downloads from the same source origin are waiting after HTTP 429 responses, Drift holds new starts for that origin. Downloads from other origins can continue. The hold ends when fewer than five of the waits are still pending. If the budget runs out, a configured mirror gets its own attempts. Drift checks the trusted SHA-256 before publishing.

## Find a job

Filter by queue or status in the sidebar. Use Ctrl+F or Command+F to search filenames, descriptions, site addresses, queues and categories. The search leaves out URL queries and fragments.

Under **Settings → Advanced → History columns and grouping**, group downloads by status, site, queue or category. To keep a layout just for the selected status view, enable **Customize only**. Otherwise changes apply to all views that share the default layout. Click a column heading to sort within each group, reverse the order, then restore the original order. Choose **Default sort** to save an ordering. Under **Column order**, use the arrows to move visible columns. **Restore column order** restores the original sequence.

The six default columns can be expanded with queue, category, priority, bytes received, job speed limit, folder, site, description and added and completed times in UTC. Older jobs with unknown timestamps show a dash. Add a single-line description of up to 256 characters in the Add dialog or pass `--description "January report"` on the command line. The grouping column stays visible. Scroll sideways in a narrow window to see the additional columns. Press **F1** to see the current keyboard shortcuts. Change them under **Settings → Keyboard shortcuts**.

## Use the keyboard in the download list

Use **Up** and **Down** to choose a download. Hold **Shift** and press an arrow to extend or shrink the selection. **Home** and **End** jump to the first and last visible matches. **Page Up** and **Page Down** move one screen at a time. **Ctrl+A** selects all matches. Use **Command** in place of Ctrl on macOS.

Press **Space** to pause or resume the selection, **F2** to rename a single pending file, or **Delete** to review removal. **Ctrl+F** moves focus to search. While editing the search field, arrow keys and Delete edit the query. Press **Escape** to leave the field.

Right-click the filename to view properties, change its speed limit, rename a pending file or [refresh an expired address](troubleshooting.md#a-signed-link-expired). Pause a transfer before moving it to another queue. The destination and staged data stay in their original folder. **Copy URL** includes the full query, which may contain private data.

## Inspect transfer activity

Open **Statistics** in the sidebar. The graph shows the combined speed across all queues during the last minute of the current session. Expand an active HTTP transfer to see the byte range and progress of each connection. The ranges change as the engine splits work. Single-stream downloads and video captures use the main list's progress indicator.

Switch between **Site** and **File type** to group the saved history, including partial downloads. Choose **Refresh** to recalculate the totals. Received bytes reflect the progress saved for each job. They exclude removed jobs and network overhead.

## Try the command line

In **Add**, paste multiple direct HTTP or HTTPS links or choose **Expand batch** to expand ranges. Select **Check links** to request just the response headers with the current connection settings. This contacts the sites before adding downloads. Skip this step for single-use URLs or if you prefer to stay offline. Each row corresponds to a line in the list. Check the HTTP status, advertised size and any existing filename in the destination folder. A server may reject HEAD or supply different metadata when you download. Drift checks up to eight links at once, gives each HTTP check five seconds and stops on a 429 or 503. **Stop checks** leaves the input list intact.

Preview a batch before adding it. These example addresses illustrate the syntax. Substitute a working URL before resuming a job.

```sh
drift batch 'https://example.org/report[01-03].pdf' --dry-run
drift add https://example.org/report01.pdf --later
drift list
drift resume JOB_ID
```

With the desktop open, the CLI sends commands to that instance. Otherwise a foreground transfer runs until it finishes or stops. Use `--later` to save a paused job. Run `drift --help` for the complete list of flags.

## Move a portable profile

Extract the full portable archive into a writable folder. Leave `drift.portable` beside the executable. Downloads default to `data/Downloads`. Keep custom folders, partials and exports under `data`. Close the desktop and any foreground transfers before moving the entire directory. In a normal build, `drift --portable` selects the current folder's `data` directory instead.

See [queues and schedules](automation.md) for automatic starts and bandwidth caps. If a transfer stops unexpectedly, start with [troubleshooting](troubleshooting.md).

## Keep the computer awake

In **Settings → Desktop integration**, turn on **Keep the computer awake during downloads** and save. This option starts off. The desktop app requests an idle sleep delay while a download is running, including while minimized. Pausing all active transfers or closing Drift releases the request. The screen can still turn off.

Windows uses a thread power request, macOS uses `caffeinate` and Linux uses `systemd-inhibit` for idle handling. Your desktop environment or administrator can override these requests. Check the main window for a warning if the helper is unavailable. Standalone CLI sessions use your usual system settings.
