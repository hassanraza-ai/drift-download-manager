# Local API

Close the desktop before starting the foreground server. Use a private, writable profile. The server opens that profile's queue, starts queued transfers and runs schedules. Ordinary CLI commands can still reach it through the local socket or named pipe.

```sh
drift serve --port 0
```

The server binds to IPv4 loopback. Port zero selects an available port. The first line on standard output is JSON with `schema`, `endpoint` and `token_file`. The endpoint includes the port and the `/v1` prefix. Read the token from the file, without printing it. The default file lives in the profile. A custom `--token-file PATH` must name a new file in a private location. Use a local filesystem with owner-only permissions. The API is off until this command starts.

A token holder can control jobs, edit routing rules and schedules, change shared limits, remove partial data, read file names and start requests to addresses accessible from this computer. Do not share the file or forward the port. Every request needs the exact loopback Host and an `Authorization` header containing `Bearer ` followed by the token. Query parameters, cookies, browser origins and cross-origin access are refused. Native clients should disable proxies for this connection.

## Try a paused download

Save this Python example as `client.py` and run it in a shell with Drift on PATH and the desktop closed. It starts a temporary server process for the current profile. It adds a paused example, prints its ID and leaves the entry in the queue. The example uses Ctrl+C shutdown on Linux or macOS.

```python
import http.client
import json
from pathlib import Path
import signal
import subprocess
from urllib.parse import urlsplit

with subprocess.Popen(
    ["drift", "serve"], stdout=subprocess.PIPE, text=True
) as server:
    try:
        config = json.loads(server.stdout.readline())
        url = urlsplit(config["endpoint"])
        token = Path(config["token_file"]).read_text()
        conn = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
        conn.request(
            "POST", url.path + "/jobs",
            body=json.dumps({"url": "https://example.org/file", "later": True}),
            headers={"Authorization": "Bearer " + token,
                     "Content-Type": "application/json"},
        )
        result = conn.getresponse()
        print(result.status, json.load(result))
        conn.close()
    finally:
        if server.poll() is None:
            server.send_signal(signal.SIGINT)
```

## Routes

Use the paths below after the endpoint prefix. The JSON envelope uses schema version 1. See the [request and response schema](local-api.schema.json). A successful create returns 201. Asynchronous project actions return 202. Other successful calls return 200.

| Method | Path | Result |
|---|---|---|
| GET | `/health` | Listener status |
| GET | `/jobs`, `/jobs/{id}` | Job list or one job, excluding source URLs, headers and filesystem paths. The optional `retry` object includes the UTC deadline `at`, `rate_limited` flag for HTTP 429, zero-based `attempt` and `source` (0 for primary, 1 for first mirror). |
| POST | `/jobs` | Add one HTTP(S) link with optional `queue`, `later` and `checksum`. The configured routing rules choose the destination. |
| POST | `/jobs/{id}/pause`, `/resume`, `/retry`, `/cancel`, `/finish-recording` | Append the action to the job path. Send an empty body. Cancel discards partial data. Finish recording saves complete segments of a running live HLS job. |
| DELETE | `/jobs/{id}` | Remove an inactive job and partial data. Published files remain. |
| POST | `/media/probe` | Send only `{"url":"https://example.org/master.m3u8"}` to inspect one anonymous HLS or DASH root manifest. Returns `format`, `heights` and `live_playlist`. The live flag applies to an HLS media playlist. Drift skips child playlists, keys and media. Two simultaneous probes are allowed. Protected or unreadable roots return 422. |
| GET | `/grabber/projects` | IDs for API projects in this profile |
| POST | `/grabber/projects` | Create an anonymous, paused project and return its ID |
| GET | `/grabber/projects/{id}` | Counts and execution status without URLs, paths or error text |
| POST | `/grabber/projects/{id}/resume`, `/pause` | Start or resume a project, or request a pause. Send an empty body. |
| GET | `/queues`, `/categories`, `/schedules` | Queue names and rules, categories in routing order and scheduled operations |
| PUT, DELETE | `/queues/{name}`, `/categories/{name}`, `/schedules/{name}` | Save or delete one rule |
| POST | `/queues/{name}/start`, `/queues/{name}/pause` | Start or pause existing jobs in one queue and return their IDs. Send an empty body. |
| PATCH | `/settings` | Change one or more shared limit fields |
| GET | `/settings` | Concurrency and configured shared limits |
| GET | `/stats` | Job count, completed count and active transfer summaries |
| GET | `/events` | Server-sent `progress` events using the stats object |

Each event is a current snapshot. Delivery coalesces rapid changes. An idle connection repeats the snapshot about every 15 seconds. Reconnect for fresh state after an interruption. There is no event replay or automatic deduplication for POST requests. Check the job list before retrying a request with an uncertain outcome.

The service caps bodies at 1 MiB, processes at most 100 requests in a rolling second and accepts up to 32 simultaneous connections, including event streams. Expect standard HTTP errors for missing authorization (401), forbidden browser or Host headers (403), missing jobs (404), conflicting actions (409), excess payload (413), unsupported content type (415) and request throttling (429).

## Edit routing and schedules

These endpoints require the native bearer token. They are unavailable to dashboard sessions. Encode each name as one UTF-8 path segment, using `%20` for spaces. The maximum name length is 80 bytes. Keep application data and credentials out of names. Send JSON with `Content-Type: application/json`. A PUT replaces the named rule and returns 201 for a new rule or 200 for an update. Omitted optional properties return to their defaults. The desktop manages folder paths. The API hides them, preserves existing overrides and rejects folder input.

For example, to create a queue that accepts two simultaneous transfers, route new PDF files into it and pause the queue every hour, send these requests in order.

| Method and path | JSON body |
|---|---|
| PUT `/queues/Reading%20list` | `{"active":2,"fifo":true,"limit_kib":0}` |
| PUT `/categories/Documents` | `{"extensions":["pdf"],"mime_prefix":"application/pdf","queue":"Reading list"}` |
| PUT `/schedules/Hourly` | `{"action":"pause_queue","queue":"Reading list","trigger":{"every":3600}}` |
| PATCH `/settings` | `{"host_connections":4}` |

The built-in Main queue cannot be replaced or deleted. New categories go last. Supply one or both of `extensions` and `mime_prefix`. The first matching extension or MIME prefix wins. Use `video/` for the whole family. Parameters and wildcards are rejected. Editing a category preserves its position. Resolve duplicate category names in the desktop editor before changing them through the API. The first matching extension rule applies to incoming jobs. See [automation](automation.md) for trigger formats. Omit the computed `next` field when saving a schedule. Unrelated edits preserve its next run.

A settings patch accepts any nonempty subset of `global_connections`, `host_connections`, `global_kib` and `host_kib`. A zero speed means unlimited. Pause active transfers before changing shared limits. Conflicts return 409, including a queue with unfinished jobs or dependent rules. Before deleting a queue, move or finish those jobs and remove or revise its categories and schedules. After any conflict, read the current state again before resubmitting changes.

## Manage offline projects

Send a [project configuration](grabber.md) such as `{"start_urls":["https://example.org/manual/"],"levels":2,"max_pages":20,"zip":true}`. Omit `output_dir` and `auth_profile`. The API assigns a new directory under `projects/{id}` inside Drift's data directory. Only save documentation you have permission to copy. URLs and response bodies can contain sensitive information. Keep the project directory private.

Creation stores the frontier without accessing the network. Use the returned ID with the resume route to start. One API project can run at a time. A 202 response acknowledges the action. Poll the project until `running` becomes false. Check `pending`, `failed`, `skipped`, `done` and `bytes` for saved progress. The `run_error` flag records a fatal error for the latest run in the current API session. It clears on the next start. A pause takes effect between requests, and shutdown waits for any current request or export. After a restart the saved project remains paused until resumed. Use the desktop to review saved project settings.

## Stop the server

Press Ctrl+C in the foreground terminal. The server stops accepting requests, removes its token file on graceful shutdown and pauses transfers before releasing the queue. A forced exit can leave a token file behind. A fresh session uses a different token. Check that an old process has exited before removing any stale file.

## Optional web controls

The web preview shows job names, queues, progress and speeds. You can filter the list and pause, resume or retry existing downloads. Resuming can use a job's saved credentials and network permissions. Give access only to someone you trust with those operations. The dashboard has no add, delete, file browsing or settings routes. Use the desktop or CLI for authenticated media and projects.

### Enroll one operator

1. Keep the profile on a private disk. Close Drift and run `drift web-init`. For a portable installation, include `--portable` before both commands.
2. Open the printed `web-pair.json` path privately. Save the generated password in a password manager. Set up the separate `totp_secret` in an authenticator that supports **SHA-256**, **six digits** and a **30-second** interval. Select the algorithm explicitly. Keep the device clocks synchronized.
3. Remove `web-pair.json` before starting the server. Never share this file or put it in a backup. Protect the profile's `web-auth` file, which contains a password digest, authenticator seed and last accepted counter.
4. Provide a PEM certificate chain valid for the dedicated host and trusted by your browser, plus the matching private key. Restrict the key and profile to the account running Drift. Unix rejects group or world permissions on the key and verifier. Use a private ACL on Windows.

```sh
drift serve --remote --web-host drift.example.org --web-port 8443 --tls-cert chain.pem --tls-key key.pem
```

The startup JSON now includes a `web` URL. The optional host sets the expected Host and Origin. The separate HTTPS listener always binds to 127.0.0.1. Defaults are 127.0.0.1 and an ephemeral port. Use a certificate with the matching IP subject alternative name if using the default. Do not bypass certificate warnings.

For another device, use a private tunnel over Tailscale or WireGuard with TLS passthrough to the **web port only**. Preserve the name and port in the browser URL. Keep the API port and native socket private. Do not expose either listener publicly. Give the dashboard its own host name because browsers share cookies across ports.

### Verify a local tunnel

On Linux, run `python tools/web_probe.py --tunnel` after building the debug binary and installing the test dependency `asyncssh==2.25.0`. The probe uses disposable SSH keys, a temporary profile and a test TLS certificate. It forwards HTTPS between two loopback addresses, checks the gateway refuses the API port, signs in, starts and pauses a local sample, signs out and tests a restart. The gateway enforces the forwarding restriction. Configure your own tunnel to permit only the web port. This test stays on one machine.

### Sign in and rotate keys

Enter the generated password and a fresh authenticator code. Five login attempts per minute are allowed. One sign-in replaces the previous session. A separate request token stays in page memory. Reloading requires signing in again. The session ends on sign-out, server restart, 15 minutes of inactivity or eight hours of use. The dashboard refreshes every five seconds while visible. Sign out before leaving the computer.

To rotate both factors, stop the server, remove the old `web-auth` and any remaining `web-pair.json` from the profile and repeat enrollment. Rotate after restoring a backup. Starting without `--remote` keeps the dashboard off.
