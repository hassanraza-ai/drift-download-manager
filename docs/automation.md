# Organize downloads

Use `drift automation list` to inspect the current configuration. To replace it, save a JSON document and run `drift automation apply settings.json`. Use absolute paths for custom folders. Omit a folder to inherit the default. Applying a configuration resets its timer anchors. Keep a copy before replacing it.

```json
{
  "limits": {"global_connections": 16, "host_connections": 8, "global_kib": 0, "host_kib": 0},
  "queues": {
    "Media": {"active": 1, "fifo": false}
  },
  "categories": [
    {"name": "Video", "extensions": ["mp4", "webm"], "queue": "Media"}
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

The built-in Main queue follows global concurrency. Other queues can run 1 to 5 jobs under the same global ceiling. The first matching file extension selects a category, ignoring case. Desktop and CLI choices override automatic routing. Select a queue from the Library, or run `drift list --queue Media`.

Use `drift add URL --queue Media --priority 8 --later` to save a paused job. Priorities run from 0 to 10, highest first. Queues alternate turns. Waiting jobs gain one credit each time another job starts, equivalent to one priority level every four turns. FIFO queues use insertion order.

The desktop checks schedules about once a second while awake. A schedule can start paused jobs, including manually paused jobs. Keep the desktop running for automatic starts and pauses. With the desktop closed, missed actions are evaluated the next time it opens. The standalone foreground CLI does not run the scheduler.

Triggers accept a UTC instant such as `{"once":"2030-03-10T12:00:00Z"}`, an interval in seconds such as `{"every":3600}`, or a cron expression with seconds and an optional year. Time zones default to UTC. Nonexistent local times are skipped. Repeated times run on their first occurrence. Multiple missed intervals coalesce into one action. Omit `max_late_seconds` to run even after a long sleep. Use `disabled: true` to disable a rule. The other supported actions are `pause_all` and `resume_all`.


## HTTP transfer limits

Set `global_connections` to 1–128 and `host_connections` to 1–32. A host here means the scheme, hostname and port of the current response. Redirects acquire the limits for the new origin. To let one origin use 32 connections, set both limits to at least 32 and use `--connections 32`. A job may use fewer connections for small files and sources with limited range support.

The speed fields use KiB/s. Zero disables that level of pacing. All concurrent direct HTTP and native stream transfers share `global_kib`, and each origin shares `host_kib`. The per-job `--limit-kib` still applies across all ranges. The tightest applicable budget controls the pace. Short bursts can occur around timer boundaries. The external video downloader and site projects use separate network paths.

Pause active jobs before applying a change to shared limits. The engine rejects a change while a transfer is still using the previous limits. Applying automation replaces the full document, so retain your existing queues and schedules.
