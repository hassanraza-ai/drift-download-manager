# ADR 0001 — Recoverable download state

The source build keeps the original destination-local staging folder. A payload in the destination filesystem can be published with a no-clobber hard link. The download directory remains private to the job.

SQLite in WAL mode owns the queue. The settings row marks successful import. On first open, Drift validates the old queue, copies it through a writable handle, flushes the backup and atomically imports all rows. Interrupted transactions can be retried. Original JSON is left untouched. Old clients should not run concurrently with a migrated profile. Completed file recovery checks actual file identity against the publication marker before cleaning staging data.

A single coordinator polls range futures. Each starts at a block boundary. The coordinator may shrink a slow range at another block boundary and immediately reassign its tail. No other task can write the file between reading the current range end and accounting for a successful write. Never hold the sink borrow across an await.

Resume requires the same final URL, size and strong validator. An identity change moves the previous files aside within staging before restarting. A missing identity or inconsistent bitmap requires repair. CRC32 detects accidental bitmap corruption. It does not authenticate the downloaded content. Users can provide a trusted SHA-256 for that. Only complete 64 KiB blocks and a complete final tail are checkpointed. Payload sync precedes bitmap sync, rename and directory sync on Unix. Windows flushes writable handles. An abrupt termination can discard progress since the last checkpoint.

The HTTP pool shares connection limits. Proxy and timeout overrides create a job-specific client. The user agent and referrer are restricted to the initial origin. Embedded proxy credentials are rejected. No credential vault is implemented yet. The native browser host retains its anonymous HEAD check.

The existing GUI queue lock and job worker threads remain during migration. Each network worker drives asynchronous requests on the same Tokio runtime. The CLI exchanges typed commands with the owner over a private Unix socket. Windows still needs the named-pipe transport. Large-scale scheduling, signed updates and release qualification remain separate work.
