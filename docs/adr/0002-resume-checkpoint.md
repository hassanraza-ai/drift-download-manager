# ADR 0002 · Durable transfer checkpoints

**Status:** Phase 0 contract. Integration and platform durability tests are pending.

The 0.4 downloader writes one temporary file per segment and imports partials from the Python release. The new path uses a known-length payload and a bitmap. It must support a crash between any pair of file and SQLite writes without trusting bytes that were never made durable. [Parity plan §§4.7, 11, 14 and 19](../idm-parity-plan.md)

## Identity and writes

- Every staged generation belongs to one job and one verified representation. The engine binds the generation to the effective URL, known length and strong ETag within the same request profile. Two unrelated URLs can reuse an ETag. Mirror compatibility requires independent evidence.
- The engine requests nonempty half-open ranges and validates status, exact bounds, total, encoding and validator before passing bytes to a writer. Unexpected 200, changed identity or an incompatible redirect disqualifies reuse. Unknown or zero lengths use the single-stream path.
- A range writer takes an exclusive claim on aligned blocks. One payload owner accepts full 64 KiB blocks at explicit offsets, plus exactly the expected length of the final short block. It rejects out-of-bounds and overlapping writes. Incomplete blocks remain eligible for refetch. Bounded range requests let the engine verify the response length before marking its blocks ready to commit.
- The downloader can retry a failed range from verified durable coverage. A changed source starts a new generation only after the user or compatible recovery policy selects it. Keep previous bytes available for repair when the new source identity is uncertain.

## Durable ordering

1. Write payload bytes and collect the blocks eligible for checkpoint. Progress can show work in flight separately from durable coverage.
2. Synchronize the payload, write the new bitmap to a temporary sibling, synchronize that file, atomically replace the committed bitmap and synchronize the directory on filesystems that support it.
3. Persist status and the latest observed checkpoint generation in SQLite. Progress rows can lag. On recovery, use the validated bitmap as the authority for downloaded bytes, and report missing, corrupt or mismatched artifacts as repairable.
4. Pause first cancels producers and drains their writes. A paused acknowledgment comes after the durable checkpoint and job-state commit. A fully downloaded job verifies required checksums before publication. Publication has a separate recoverable intent, so retries can distinguish a previously published file from an unrelated destination collision.
5. Cross-volume publication writes and synchronizes a temporary destination sibling before the atomic publish operation. Keep the original filename collision policy and existing completed files under every retry.

A successful checkpoint requires synchronization of the payload **before** the coverage map. The plan's proposed two-second loss window is a benchmark target. The durable prefix may lag farther when disk synchronization fails or when the filesystem lacks the required guarantees. Keep filesystem-specific behavior visible in platform test evidence.

## Upgrade and verification

- Use the 0.4 queue lock to take a stable migration snapshot. Preserve an exact backup before committing the migration record. Leave old staging content in place until an independently validated transfer maps it to the new generation. Storage tests must cover a repeated import, malformed input and an interrupted job.
- Legacy `parts.json` includes effective URL, total, validator and partition count. 0.4 accepts some Last-Modified validators after checking the response Date. The new path defaults to a strong ETag. Preserve the existing adapter during cutover so a compatible legacy job can still resume or be kept for repair.
- Test process termination after payload writes, after synchronization, after bitmap rename, before the SQLite update and during publication. Reopen against the same representation and verify the published hash and absence of unintended duplicate files. Repeat for an interrupted migration and for a changed representation.
