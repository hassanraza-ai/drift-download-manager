# Queue ownership and desktop events

The engine command thread owns the SQLite connection, queue lock, mutable jobs, schedule and worker list. Each profile has one owner. The public `EngineHandle` is also exported as `Queue` for compatibility. Every command runs in arrival order. Dropping the last handle requests shutdown, stops outstanding workers and joins the thread before another owner can open the profile.

CLI and native-host calls wait for replies. The desktop submits edits through `request_add`, `request_action` and `request_settings`, retains form input on failure and polls for acknowledgement. It also moves shutdown and IPC teardown off the render thread. Initial profile open, migrations and folder browsing are still synchronous.

A subscription holds the latest immutable snapshot. State changes publish immediately. Workers accumulate bytes in atomic counters, drained at 100 ms intervals and before finalization. The engine samples rates every 300 ms and clears stale rates after two seconds. A slow subscriber skips obsolete snapshots. A wake callback should only signal the UI thread, since it runs on the command thread. Read the snapshot by cloning the Arc and immediately releasing the watch borrow.

Transfers currently have one coordinator thread per active job. HTTP coordinators drive a shared Tokio runtime. The engine checks schedules once per second while the desktop is subscribed. An idle CLI inspection never starts saved jobs. The protocol and database do not store event history.

A foreground CLI transfer registers a one-shot completion request with the engine. Registration and the first idle check share a command, so a transfer that ended before registration still produces a reply. Queued retries keep the request pending. Completion reports storage errors and failures for the requested IDs. Other completed history entries are left alone. This avoids repeatedly cloning the entire history or enabling desktop scheduling for a foreground invocation.
