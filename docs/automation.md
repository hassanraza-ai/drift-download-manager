# Organize downloads

## Edit rules on the desktop

Open **Queues and schedules** in the sidebar. Changes stay in a draft until you choose **Save changes**. Use **Cancel** to discard all four tabs.

- In **Queues**, add a name, choose the number of simultaneous jobs and optionally set a folder. Move existing jobs and change rules that reference a queue before removing it.
- In **Categories**, enter comma-separated extensions, a MIME prefix or both, then pick a queue. Use **Move up** to give a rule precedence.
- In **Schedules**, choose an interval, a cron expression with a time zone or a single timestamp with its UTC offset. Choose the action and turn on **Enabled** when ready. New schedules start disabled.
- In **Speed profiles**, set the days, start and end times, time zone and global rate. Put the most specific rules first.

Editing one rule preserves the next run of other schedules. If someone changes the saved rules or a one-time schedule finishes while the editor is open, reopen the editor to review the current rules before saving.

## Inspect and change local preferences

Run `drift settings show` for a JSON object containing the 31 supported preferences. Keep this output private. It can include download paths and site filters. Use `drift settings apply preferences.json` to change only the fields you supply, including when the desktop is already running. If a CLI change conflicts with an open Settings draft, the desktop asks you to reopen it before saving.

For example, save this as `preferences.json`.

```json
{
  "active": 3,
  "connections": 8,
  "global_kib": 2048,
  "theme": "system",
  "watch_clipboard": false
}
```

Use an absolute path for `folder`, 1–50 active downloads (five in new profiles), 1–32 connections per download or host, and 1–128 connections globally. Rates are in KiB/s with zero for unlimited. Pause active jobs before editing shared connection and host limits. Choose `dark`, `light`, `system` or `contrast` for the theme, `mint`, `blue` or `amber` for the accent, and 100–200 for zoom. For `close`, choose `exit`, `minimize` or `tray`. Set `tray` to true for the last option.

The patch must be a nonempty JSON object up to 64 KiB. Unknown names, invalid values or incompatible combinations reject the entire edit. The CLI returns the saved preferences. Use the separate `browser-capture`, `startup`, `video-helper`, `login` and `automation` commands for their respective settings. These local preferences are outside the remote API.

### Change language, shortcuts and history

Use `drift settings choices` to list the exact language codes, keyboard command names, defaults, view names and column numbers supported by your build. Column numbering starts at zero.

This example selects French, maps **New download** to Ctrl+Shift+D and adds the site column to the All view. It sorts by site in ascending order.

```json
{
  "language": "fr",
  "shortcuts": {"New download": "Ctrl+Shift+D"},
  "history_views": {"all": {"site": true, "sort": [12, false]}}
}
```

Save the example as `preferences.json` and run `drift settings apply preferences.json`. Use the English command names even with another desktop language. Ctrl maps to Command on macOS. Duplicate or reserved bindings reject the edit. To restore this shortcut and return the All view to the shared layout, apply `{"shortcuts":{"New download":null},"history_views":{"all":null}}`.

Use `history` for the shared layout. The six optional entries under `history_views` are `all`, `active`, `paused`, `completed`, `failed` and `cancelled`. A new entry starts from the shared layout. Subsequent edits preserve the fields you leave out. Set `group` to `none`, `queue`, `category`, `site` or `status`. For `sort`, use a visible column number and a boolean that selects descending order, or `null` to clear sorting. The optional `order` array must contain all 16 column numbers once each.

## Replace the configuration from the CLI

Use `drift automation list` to inspect the current configuration. To replace it, save a JSON document and run `drift automation apply settings.json`. Use absolute paths for custom folders. Omit a folder to inherit the default. Applying a configuration resets its timer anchors. Keep a copy before replacing it.

```json
{
  "limits": {"global_connections": 16, "host_connections": 8, "global_kib": 0, "host_kib": 0},
  "queues": {
    "Media": {"active": 1, "fifo": false, "limit_kib": 2048}
  },
  "categories": [
    {"name": "Video", "extensions": ["mp4", "webm"], "mime_prefix": "video/", "queue": "Media"}
  ],
  "schedules": {
    "Weekday start": {
      "trigger": {"cron": "0 0 8 * * MON-FRI"},
      "timezone": "America/New_York",
      "action": "start_queue",
      "queue": "Media",
      "max_late_seconds": 3600
    },
    "Pause at night": {
      "trigger": {"cron": "0 0 22 * * *"},
      "timezone": "America/New_York",
      "action": "pause_queue",
      "queue": "Media"
    }
  }
}
```

The built-in Main queue follows global concurrency. Other queues can run 1 to 50 jobs under the same global ceiling. The first rule with a matching file extension or MIME prefix selects a category, ignoring case. Extensions may include several parts such as `tar.gz`. A prefix like `video/` matches any video type. When a browser reports a media type, the extension passes the type without parameters to compatible hosts. For a direct link, supply a known type with `drift add URL --mime video/mp4`. Without that hint a direct link uses the filename. The rule engine does not contact the site to determine its type. Desktop and CLI choices override automatic routing. Select a queue from the Library, or run `drift list --queue Media`.

Use **Queue actions** under Library to pause active and queued jobs or resume paused downloads. These commands apply to every job in the selected queue, including jobs hidden by the search and status filters. Select **All queues** for a global action. Automatic resume skips browser reservations and jobs waiting for disk space.

Run `drift pause-all --queue Media` or `drift resume-all --queue Media` from the command line. Omit the queue option for every queue. An unknown queue name stops the command without changing any jobs.

Use `drift add URL --queue Media --priority 8 --later` to save a paused job. Priorities run from 0 to 10, highest first. Queues alternate turns. Waiting jobs gain one credit each time another job starts, equivalent to one priority level every four turns. FIFO queues use insertion order.

The desktop checks schedules about once a second while awake. A schedule can start paused jobs, including manually paused jobs. Keep the desktop running for automatic starts and pauses. With the desktop closed, missed actions are evaluated the next time it opens. The standalone foreground CLI does not run the scheduler.

Triggers accept a UTC instant such as `{"once":"2030-03-10T12:00:00Z"}`, an interval in seconds such as `{"every":3600}`, or a cron expression with seconds and an optional year. Time zones default to UTC. Nonexistent local times are skipped. Repeated times run on their first occurrence. Multiple missed intervals coalesce into one action. For a recurring rule, Drift measures lateness from the first missed deadline. If that deadline exceeds the limit, it skips the whole group and resumes at the next future deadline. Omit `max_late_seconds` to run even after a long sleep. Use `disabled: true` to disable a rule. The other supported actions are `pause_all` and `resume_all`.


## HTTP transfer limits

Set `global_connections` to 1–128 and `host_connections` to 1–32. A host here means the scheme, hostname and port of the current response. Redirects acquire the limits for the new origin. To let one origin use 32 connections, set both limits to at least 32 and use `--connections 32`. A job may use fewer connections for small files and sources with limited range support.

The speed fields use KiB/s. Zero disables that level of pacing. All concurrent direct HTTP and native stream transfers share `global_kib`, and each origin shares `host_kib`. Each named queue can set **Combined speed** (`limit_kib`) for all its transfers together across origins. The example allows Media 2 MiB/s in total. Older queue definitions default to unlimited. Pause that queue before changing its limit. The per-job `--limit-kib` still applies across all ranges. The tightest applicable budget controls the pace. Short bursts can occur around timer boundaries. The external video downloader and site projects use separate network paths.

Pause active jobs before applying a change to shared limits. The engine rejects a change while a transfer is still using the previous limits. Applying automation replaces the full document, so retain your existing queues and schedules.

## Scheduled bandwidth

Add a `rate_profiles` array alongside `limits` in the automation file. For example, this configuration sets a weekday cap of 2 MiB/s and removes the global cap overnight on Friday and Saturday.

```json
{
  "limits": {"global_kib": 8192},
  "rate_profiles": [
    {"name":"Work hours","days":["Mon","Tue","Wed","Thu","Fri"],"from":"09:00","to":"18:00","timezone":"America/New_York","global_kib":2048},
    {"name":"Weekend nights","days":["Fri","Sat"],"from":"22:00","to":"06:00","timezone":"America/New_York","global_kib":0}
  ]
}
```

The first match overrides the global rate. Host and individual job caps still apply. Times are local to the named zone and default to UTC. The start minute is included and the end minute is excluded. Overnight windows belong to their starting day. Repeated wall times use the same profile on both occurrences. On wake, active transfers use the current wall clock for new reservations. No missed changes are replayed.

Up to 64 profiles are supported, with 1 to 1,048,576 KiB/s or zero for unlimited. Pause active jobs before replacing the profile definitions. Existing profiles take effect during transfers without a restart. The external video provider and site projects have separate controls.

## Completion actions

Choose a queue in the desktop and open **When finished…**. The action covers the current queued and downloading jobs in that queue, independent of search or status filters. With **All queues** it covers every queue. Include paused jobs to wait for a scheduled start. Unconfirmed browser requests are excluded. Review the job count, choose one action, check the permission box and select **Enable once**.

- Drift waits until every included job completes successfully. A pause delays the action. Cancellation, removal, failure or a skipped file cancels it. New jobs are outside the original batch.
- Choose a notification, quit Drift, sleep, hibernate, shut down or run a trusted native program. Hibernation is unavailable on macOS. Power requests can fail under OS policy, unsupported hardware or a restricted sandbox.
- Apart from notifications, Drift waits for other transfers and the site grabber, brings the desktop forward and shows a 60-second countdown. Minimizing Drift or opening another Drift dialog resets the countdown. Drift checks the queue again before sending a request. A failed or missing job cancels the action. Use **Cancel finish action** while waiting or **Cancel action** during the countdown. Save other work before authorizing any power request.
- For a program, enter an absolute path and optional literal arguments, one per line. Approve only a trusted executable in a directory you control. Drift records the executable hash in memory and verifies it again before launch. Drift clears the inherited environment except for SystemRoot and LOCALAPPDATA on Windows. Scripts, shell expansion, URL substitution and interactive terminal input are unsupported. The desktop shows the path and outcome. No arguments are written to a log.

### Linux program isolation

Use a trusted, self-contained executable. Install Bubblewrap at `/usr/bin/bwrap` with support for `--ro-bind-fd`, `--disable-userns` and unprivileged user namespaces. Drift passes the executable it checked to the sandbox as a read-only file. The program sees system library directories, `/dev/null` and an empty 16 MiB temporary working directory. The temporary files disappear on exit. The program has no access to downloads, home directories, desktop services or the host network. Commands that depend on those resources may fail.

Before approval, Drift runs a fixed system test program inside the sandbox. If Bubblewrap is missing or the host forbids isolated networking, Drift refuses the action. It never retries outside the sandbox. On other platforms, the restrictions differ.

### Windows and macOS program isolation

- Windows launches the program in a fresh [AppContainer](https://learn.microsoft.com/windows/win32/secauthz/implementing-an-appcontainer) without added capabilities, inherited handles or permission to start child processes. Choose a program that already allows packaged applications to read and execute it. Drift does not change file permissions for you. It requests removal of the temporary profile when the program exits. An interrupted launch can leave a profile behind.
- macOS uses [sandbox-exec](https://manp.gs/mac/1/sandbox-exec) with a restrictive profile. It allows reading the selected executable and system libraries. It denies access to personal files, network connections and subprocesses. This utility is deprecated. If the OS removes it or the policy fails, the action will fail.

Use only trusted programs. Isolation does not limit CPU or memory consumption. An unavailable sandbox never triggers an unrestricted retry.

### Repeat after a schedule

Save and enable a recurring **Start queue** or **Resume all** schedule. In **When finished… → Apply after**, choose the saved schedule instead of **Current jobs**. Review the timing, queue and action. Confirm the permission and choose **Enable for this session**. You can approve one finish action at a time.

Only jobs actually resumed by the chosen schedule count. A skipped occurrence, a schedule that finds no paused jobs or a manual start does nothing. Overlapping starts join the current batch and reset any countdown to 60 seconds. After a successful batch the permission stays active for the next start, unless Drift exits. A program is checked again before every launch. An action error, failed job, rule change, disabling or deleting the schedule, closing Drift or cancelling the action ends the permission. Use **Cancel finish action** even while waiting for the next run.

Approvals stay in memory. An automation import cannot authorize a program or a power action. After restarting Drift, review and approve any recurring action again.

## Edit one schedule

Save a single rule in `start.json`, for example the following hourly start.

```json
{"trigger":{"every":3600},"action":"start_queue","queue":"Main","max_late_seconds":600}
```

```sh
drift schedule add Hourly start.json
drift schedule list --json
drift schedule remove Hourly
```

Adding a duplicate name fails. Removing a missing rule fails. Other schedules keep their next run times, including missed occurrences that are due for evaluation. The standalone command saves the rule. Leave the desktop open to run schedules automatically.

## Change a speed while downloading

```sh
drift speed --global 2MiB
drift speed --job JOB_ID 500KiB
drift speed --job JOB_ID 0
drift speed --global 0
```

The command accepts whole KiB/s values up to 1,048,576 or explicit KiB and MiB units. Zero removes that cap. Direct transfers use the new limit for the next pacing reservation after a successful save. Bytes already in flight can briefly exceed it. The desktop's session cap and host limits still apply. A matching scheduled profile overrides the saved global baseline. External video tools and site projects use separate controls.
