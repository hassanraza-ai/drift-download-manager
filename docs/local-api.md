# Local API

Close the desktop before starting the foreground server. Use a private, writable profile. The server opens that profile's queue, starts queued transfers and runs schedules. Ordinary CLI commands can still reach it through the local socket or named pipe.

```sh
drift serve --port 0
```

The server binds to IPv4 loopback. Port zero selects an available port. The first line on standard output is JSON with `schema`, `endpoint` and `token_file`. The endpoint includes the port and the `/v1` prefix. Read the token from the file, without printing it. The default file lives in the profile. A custom `--token-file PATH` must name a new file in a private location. Use a local filesystem with owner-only permissions. The API is off until this command starts.

A token holder can control jobs, remove partial data, read file names and start requests to addresses accessible from this computer. Do not share the file or forward the port. Every request needs the exact loopback Host and an `Authorization` header containing `Bearer ` followed by the token. Query parameters, cookies, browser origins and cross-origin access are refused. Native clients should disable proxies for this connection.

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

Use the paths below after the endpoint prefix. The JSON envelope uses schema version 1. See the [job request and response schema](local-api.schema.json). A successful create returns 201. Asynchronous project actions return 202. Other successful calls return 200.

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
| GET | `/queues`, `/schedules` | Queue names and scheduled operations |
| GET | `/settings` | Concurrency and configured shared limits |
| GET | `/stats` | Job count, completed count and active transfer summaries |
| GET | `/events` | Server-sent `progress` events using the stats object |

Each event is a current snapshot. Delivery coalesces rapid changes. An idle connection repeats the snapshot about every 15 seconds. Reconnect for fresh state after an interruption. There is no event replay or automatic deduplication for POST requests. Check the job list before retrying a request with an uncertain outcome.

The service caps bodies at 1 MiB, processes at most 100 requests in a rolling second and accepts up to 32 simultaneous connections, including event streams. Expect standard HTTP errors for missing authorization (401), forbidden browser or Host headers (403), missing jobs (404), conflicting actions (409), excess payload (413), unsupported content type (415) and request throttling (429).

## Manage offline projects

Send a [project configuration](grabber.md) such as `{"start_urls":["https://example.org/manual/"],"levels":2,"max_pages":20,"zip":true}`. Omit `output_dir` and `auth_profile`. The API assigns a new directory under `projects/{id}` inside Drift's data directory. Only save documentation you have permission to copy. URLs and response bodies can contain sensitive information. Keep the project directory private.

Creation stores the frontier without accessing the network. Use the returned ID with the resume route to start. One API project can run at a time. A 202 response acknowledges the action. Poll the project until `running` becomes false. Check `pending`, `failed`, `skipped`, `done` and `bytes` for saved progress. The `run_error` flag records a fatal error for the latest run in the current API session. It clears on the next start. A pause takes effect between requests, and shutdown waits for any current request or export. After a restart the saved project remains paused until resumed. Use the desktop to review saved project settings.

## Stop the server

Press Ctrl+C in the foreground terminal. The server stops accepting requests, removes its token file on graceful shutdown and pauses transfers before releasing the queue. A forced exit can leave a token file behind. A fresh session uses a different token. Check that an old process has exited before removing any stale file.

The API has no remote access mode. Use the desktop or CLI for authenticated media and projects.
