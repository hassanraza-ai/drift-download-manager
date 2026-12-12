# Local Drift API

Run `drift serve` with the desktop app closed to run the download engine and local API in the foreground. Use Ctrl+C to stop the server and save active download checkpoints. The server also accepts the regular Drift CLI commands for the same profile.

```sh
drift serve --port 8765
```

The command prints a JSON object with `address` and `token_file`. The default port is assigned by the operating system. To choose a bearer token filename, pass `--token-file PATH` and use a new file in an existing directory. Drift restricts access to the token file and removes it on a normal exit.

Send the token in the `Authorization` request header. The API accepts connections on IPv4 loopback and rejects browser-origin requests. Requests are limited to 1 MiB and 100 per second.

```sh
curl -H "Authorization: Bearer $(cat "$TOKEN_FILE")" http://127.0.0.1:8765/v1/jobs
```

| Method | Path | Response |
| --- | --- | --- |
| GET | `/v1/health` | Engine and storage status in `ok`, plus the Drift `version` |
| GET | `/v1/jobs` | `jobs`, an array of download summaries |
| POST | `/v1/jobs` | `ids` of the newly queued downloads, with HTTP 201 |
| GET | `/v1/jobs/{id}` | A single download summary in `job` |
| POST | `/v1/jobs/{id}/pause` | Pause the download |
| POST | `/v1/jobs/{id}/resume` | Resume the download |
| POST | `/v1/jobs/{id}/retry` | Resume a failed download |
| DELETE | `/v1/jobs/{id}` | Remove the download from the queue |
| GET | `/v1/queues` | Saved download `queues` |
| GET | `/v1/schedules` | Saved `schedules` |
| GET | `/v1/settings` | Saved engine `settings` |
| GET | `/v1/stats` | `downloads`, `active`, and `bytes_per_second` |
| GET | `/v1/events` | Server-sent events for download progress |

Each JSON object includes `schema: 1`. Download summaries contain `id`, `name`, `queue_id`, `status`, `received`, `total`, and `bytes_per_second`. A server-sent `jobs` event uses the same JSON object as `GET /v1/jobs`. It sends the current queue when the stream opens and after the engine publishes an update.

Download requests and responses are defined by the [download message schema](local-api.schema.json).

To enqueue downloads, send `Content-Type: application/json` and a body such as the following. The engine uses the configured download folder and category rules. You can also specify `queue`, `mirrors`, or `checksum`.

```json
{"links":["https://example.test/archive.zip"],"later":true}
```
