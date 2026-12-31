# ADR 0001 — Recoverable download state

The source build keeps the original destination-local staging folder. A payload in the destination filesystem can be published with a no-clobber hard link. The download directory remains private to the job.

SQLite in WAL mode owns the queue. The settings row marks successful import. On first open, Drift validates the old queue, copies it through a writable handle, flushes the backup and atomically imports all rows. Interrupted transactions can be retried. Original JSON is left untouched. Old clients should not run concurrently with a migrated profile. Completed file recovery checks actual file identity against the publication marker before cleaning staging data.

A single coordinator polls range futures. Each starts at a block boundary. The coordinator may shrink a slow range at another block boundary and immediately reassign its tail. No other task can write the file between reading the current range end and accounting for a successful write. Never hold the sink borrow across an await.

Resume requires the same final URL, size and strong validator. An identity change moves the previous files aside within staging before restarting. A missing identity or inconsistent bitmap requires repair. CRC32 detects accidental bitmap corruption. It does not authenticate the downloaded content. Users can provide a trusted SHA-256 for that. Only complete 64 KiB blocks and a complete final tail are checkpointed. Payload sync precedes bitmap sync, rename and directory sync on Unix. Windows flushes writable handles. An abrupt termination can discard progress since the last checkpoint.

The HTTP pool shares connection limits. Proxy and timeout overrides create a job-specific client. The user agent and referrer are restricted to the initial origin. Embedded proxy credentials are rejected. Optional [site credentials](../logins.md) are scoped to a specific origin and supplied through the system keyring. The native browser host retains its anonymous HEAD check.

The [engine](0002-engine-commands.md) owns the queue lock. Each network worker drives asynchronous requests on the shared Tokio runtime. The CLI exchanges typed commands with the owner over a private Unix socket or a per-user named pipe on Windows.

The range scheduler samples throughput every 500 ms. The first dirty checkpoint is due after 500 ms and subsequent dirty checkpoints are due two seconds after the last flush. A timer also wakes the scheduler when a connection stalls. Explicit flushes at pause and completion bypass these deadlines.

On HTTP completion, apply a single valid Last-Modified date to the open staging file before publication. This is best effort on filesystems without timestamp support. A modification date alone never authorizes range reuse. The validator rules still require the server date to establish sufficient age when no strong ETag is available.

## File safety

Normalize incoming names to NFC after removing directional controls and replacing unsafe characters. Require a single sanitized destination component and a staging directory directly inside the resolved destination. Recovery checks both regular files before comparing their identities. A valid published pair shares an inode, while a mutable partial must have exactly one link.

On Unix, open a directory descriptor and then open the leaf relative to that descriptor, with link following disabled for both. On Windows, reject reparse points, open the leaf with FILE_FLAG_OPEN_REPARSE_POINT, and check the handle's link count. Resize only after those checks. SQLite migration backups and checkpoint metadata use private, randomly named temporary files in the target directory. The backup uses no-clobber publication.

Use a trusted download folder. These checks do not isolate external media tools or protect every ancestor from concurrent replacement by another process. Directory moves during publication and Windows junction races need independent testing.
