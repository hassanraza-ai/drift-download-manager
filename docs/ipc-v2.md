# Drift browser and engine IPC v2

This draft defines the contract for the v2 implementation in sections 6.4 and 6.6 of the parity plan. Drift 0.4 extensions continue using their existing request and reply shapes.

## Connection and framing

Every v2 message consists of a 32-bit little-endian byte length followed by a UTF-8 JSON object. Accept payloads of 1 byte through 1 MiB. Read the length before allocating a buffer. A truncated frame, invalid UTF-8, or invalid JSON closes the connection. A well-framed unsupported message receives an error.

The first frame selects the protocol. A legacy `action` request receives its existing one-shot response. A v2 client sends `hello` and waits for the server's reply before making requests.

```json
{"t":"hello","id":"1","versions":[2]}
{"t":"hello","id":"1","proto":2,"app":"0.5.0","caps":["reserve"]}
```

The server advertises capabilities it implements. Clients send operations whose capabilities the server advertised. Servers use the highest common supported version. If no version is shared, the server sends `unsupported_version` and closes the connection.

## Correlation and reservations

A caller supplies a unique `id` for each outstanding request on its connection. The server echoes it in the reply, including errors. Unsolicited events have an `event` and a monotonically increasing connection-local `seq`.

```json
{"t":"reserve","id":"2","url":"https://example.test/file.zip","filename":"file.zip","size":123456}
{"t":"reserved","id":"2","job":"0d242f78101144dc90d9d7e5232d6bcf","action":"accepted"}
{"t":"accept","id":"3","job":"0d242f78101144dc90d9d7e5232d6bcf"}
{"t":"ok","id":"3"}
```

A reservation is durably saved in a paused state before the host acknowledges it. The browser sends `accept` after it cancels its own copy, or `release` if it leaves the browser copy running. Either message includes a new request ID and the reserved job ID. Repeating the same disposition is idempotent. The server rejects a contradictory disposition or one from a different caller. A declined reservation replies with `action:"declined"` and a machine-readable `reason`.

## Media and engine subscriptions

The `media`, `refresh`, and `batch` capability names are reserved for the message families in section 6.4. A media report includes candidates linked to a page URL. A refresh request exchanges an existing job ID and the corresponding refreshed source metadata.

A subscriber uses `subscribe` and observes an initial snapshot followed by state changes and coalesced progress events. A sequence gap prompts the client to request a fresh snapshot. Requests and events share framing, with request IDs providing correlation and event sequences ordering updates.

## Transport boundaries

Browser extensions connect to the native host over standard input and output. The installed manifests constrain the allowed browser origins and extension IDs. The host validates URL scheme, length, and user information, header names and values, and job ID syntax. It accepts metadata from the browser and assigns the destination using local settings.

The native host and desktop use a same-user Unix socket on Linux and macOS, and a same-user named pipe on Windows. Implementations authenticate peers before processing commands. Captured URLs and request headers can contain credentials. Logs and error replies omit sensitive header values and full signed URLs.
