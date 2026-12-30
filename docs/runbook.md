# Support and recovery runbook

This runbook is for the development branch. Record each rehearsal against a commit, platform, package digest and date. Use disposable test profiles and synthetic content. Keep customer files and signing keys outside test environments.

## Triage

| Priority | Examples | First action |
|---|---|---|
| P0 | Published corrupt file, lost user data, exposed credential, untrusted update accepted | Stop rollout and preserve evidence. Assign incident and release owners. |
| P1 | Repeated startup crash, upgrade failure, stuck queue with no safe workaround | Block promotion and reproduce on the previous and current builds. |
| P2 | Transfer or browser regression with a safe workaround | Document the workaround and add a failing test. |
| P3 | Presentation or documentation problem | Record the affected version, screen and language. |

Use a private intake path for sensitive findings. Do not ask for credentials or a complete profile. Record affected versions, the first known failure, scope, reproduction, containment and next review time. Use UTC for the incident timeline. The plan targets an initial reply within 24 hours. Confirm staffing before announcing any response commitment.

## Protect a damaged queue

1. Stop new browser transfers and pause scheduling. Close Drift and foreground transfers. Preserve the entire profile, including SQLite sidecars and any legacy backup. Copy relevant partial directories with sparse-file support.
2. Reproduce on a separate profile with network access disabled or a local synthetic source. Identify the latest successful database commit, destination and publication state. Do not remove a partial directory while investigating.
3. Compare a trusted source hash and the published file. For a changed validator, keep the previous partial aside and restart from the new source. For inconsistent metadata, retain the original copy for repair.
4. Reopen the recovered copy twice. Check the job count, paths, schedules, pause states and SHA-256 of completed files. Document what changed before returning control to the owner.

## Stop or reverse an update

1. Suspend promotion and pause the affected feed at its provider. Preserve signed metadata, checksums, inventories and build logs. Identify affected platform and starting version. Verify the publisher key independently.
2. If a signing key may have been exposed, stop using that key. Coordinate recovery through a separately trusted distribution channel. Do not bypass signature verification.
3. Test the last known good version against a copy of the profile. A Linux portable build with a matching signed record can use `drift update rollback`. Other installations need a trusted previous package. If schemas are incompatible, recover from a matched profile backup.
4. Run the transfer, migration, update and rollback suites. Verify checksums, host registration, successful launch and uninstall on clean systems. Record residual risk, reviewer approval and the next observation window.

## Rehearse before promotion

Use [portable update verification](updates.md#verification) and the [verification records](implementation-status.md) to establish a baseline. Rehearse a full volume, an interrupted handoff, a killed transfer, altered update metadata and damaged rollback bytes. Record elapsed recovery time, integrity results and unresolved defects.

Release requires two reviewers, the acceptance catalog, signed artifacts and the independent reviews in the plan. Check the P0/P1 log for two full weeks and record the denominator for any beta crash-rate estimate. Missing telemetry is not evidence of a crash-free session. Keep launch on hold when the evidence is incomplete.
