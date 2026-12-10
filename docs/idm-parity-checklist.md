# Drift parity development checklist

Source plan [Drift → IDM Parity](idm-parity-plan.md), committed at `c02dce3`. Product baseline `0ba9a07` (Drift 0.4.0). The source plan estimates 52 weeks with four engineers and includes external release approvals. This checklist tracks actual implementation and test evidence.

A checked item means the listed work landed on the integration branch and passed its stated checks. A passing component test does not satisfy a release gate that also requires platform, browser, networking, filesystem, performance, or manual evidence.

## Integration and ownership

| Order | Branch | Owned files and decisions | Starts after |
|---|---|---|---|
| 1 | `codex/drift-parity` | Checklist, root manifest and lockfile, root wiring, CI, integration and release evidence | Clean baseline at `c02dce3` |
| 1 | `codex/drift-testkit` | `crates/drift-testkit/` only, deterministic loopback HTTP fixtures | Baseline |
| 1 | `codex/drift-ipc-contract` | `docs/adr/0001-browser-ipc-v2.md` only, browser and host lifecycle review | Baseline |
| 1 | `codex/drift-core` | `crates/drift-core/` only, domain and byte-range types for review | Baseline and contract constraints below |
| 2 | `codex/drift-legacy-fixtures` | Legacy integration test fixture coverage | Baseline harness extracted or API frozen |
| 2 | Store and payload branches | SQLite legacy migration and sparse storage can proceed separately once one contract owns identity, byte ranges, commit ordering and recovery | Core and migration compatibility contract |
| 3 | HTTP and engine branches | HTTP owns transport behavior. Engine owns job lifecycle, scheduler and progress. Root branch owns wiring | Stable core and testkit, then a reviewed sink and cancellation contract before wiring |
| Later | Protocols, browser, media, grabber, platform | One owner per crate or directory. Contract changes land on the integration branch first | Gates below |

- [x] Identify the uploaded plan, confirm the 0.4.0 baseline and preserve the original plan.
- [ ] Record baseline Rust, extension, package and desktop results before attributing regressions.
- [ ] Verify each branch uses the agreed base and owns a disjoint set of files.
- [ ] Review each diff and evidence before integration. Run the full gate on the combined branch after merging related changes.
- [ ] Keep a single owner for root manifests and lockfile, engine state transitions, schema migrations, and browser protocol changes. Assign independent tasks from a verified integration commit.
- [ ] Document release and rollback runbooks, assign owners for support and release approval, and record baseline budget and milestone estimates from §§15–18. Use existing CI before adding new checks.

### Contracts to settle before replacing the engine

- [ ] Use half-open nonempty byte ranges with checked conversion to HTTP inclusive ranges. Represent empty and unknown-size streams separately. Write into a single authorized sink with bounded absolute offsets and explicit range ownership.
- [ ] Agree on cancellation and pause acknowledgment. Pause signals workers, awaits writes, flushes committed state, then publishes a paused event. Keep completed and cancelled terminal states stable across restarts.
- [ ] Enforce payload durability before persisting a completion bit. Make checkpoints generation-aware, commit complete 64 KiB blocks only, and handle the final short block explicitly. Derive received bytes from verified committed coverage during recovery.
- [ ] Define job and source identity using a strong validator where available. Treat unproven mirrors, weak validators and cross-origin redirects conservatively. Reuse partial bytes only with verified identity.
- [ ] Agree on durable browser reserve → browser cancellation → activation. Handle rejection, crashes, lost acknowledgments and replay idempotently. Tie authenticated capture and refreshed URLs to user consent and same-source validation.
- [ ] Confirm migration rules using actual 0.4 and Python-era fixture layouts. A migration is idempotent, preserves legacy bytes, and keeps a backup. Incompatible partials enter a repair state with an explicit recovery choice.
- [ ] Freeze a minimal `EngineHandle` facade and event schema that work with the existing GUI. Confirm command responses, state versus progress events, subscription backpressure and ownership of mutable state before cutting over.

## Phase 0 · foundations (§4, §11, §14, §15, §19, §21)

- [ ] Introduce a Cargo workspace while preserving the `drift` binary, DEB build, extension IDs, CLI/native host entry points and queue formats. Pin the toolchain and keep `--locked` builds.
- [ ] Extract stable domain types. Use a thin composition root, a single Tokio runtime and asynchronous commands. Keep UI I/O off the paint thread and coalesce progress independently of state transitions.
- [ ] Create `drift-testkit` with deterministic payload bytes, HTTP/1.1 HEAD/GET, exact byte ranges, validators, fault injection and request recording. Keep existing 0.4 and Python-era regression cases.
- [ ] Add ignored/wrong ranges, short reads, deceptive encodings, chunked unknown length, ETag/size change, empty bodies, redirects, 401/407, 429 and 503, delays/stalls, Unicode/percent-encoded filenames and large synthetic payloads. Expand to HTTPS/HTTP2, IPv6, proxy, and protocol fixtures as their work lands.
- [ ] Add SQLite WAL schema and forward versions for jobs, segments, settings, events, sources, host hints, queues/categories/schedules and crawl projects/frontier as their owners integrate. Enforce foreign keys, batch progress updates, persist transitions immediately and reconcile database rows with committed sidecars.
- [ ] Import `queue.json` with status, order, settings, completed paths and validator mapping. Verify legacy partial reuse and repair, repeated startup, cancellation, backup and interrupted migration.
- [ ] Add a sparse-file sink, manifest, durable bitmap, pause/complete barriers, startup repair and safe publish. Verify sparse/preallocation fallback, cross-filesystem publish, collision ownership, no orphan state, checksum mismatch retention and preserved completed user files.
- [ ] Add pooled async transport, probe, validators, cancellation, retry classification, per-host permits and stall detection behind the same interface. Preserve direct URLs, range fallback, YouTube adapter, browser takeover and clipboard behaviors.
- [ ] Gate on format, lint, dependency graph and licenses, locked tests, fuzz smoke and Linux/Windows/macOS matrix. Keep package build, extension packaging and native host smoke visible.
- [ ] Demonstrate 4 GiB byte identity over a flaky local origin with three abrupt kills, recovery under 2 s and ≥90% link throughput with eight connections. Verify all 0.4 capabilities and the plan’s 100 Mbps gate before labeling 0.5 complete.

## Phase 1 · engine, networking and automation (§3.1, §4, §8, §10)

- [ ] E1–E5. Support 1–32 connections, adaptive splitting/work stealing, fair caps and strong resume validation. Prove complete nonoverlapping coverage during split, merge, retry and cancellation. Handle ignored Range, malformed 206/416, mismatched encoding/size and unknown length without corrupting output.
- [ ] E6–E9, E18–E19. Add persisted retry policy with jitter, budgets and Retry-After, timeout and stall controls, HTTP/2 fallback and keepalive pools, scoped redirects and cross-origin secret stripping, IPv6 and Happy Eyeballs.
- [ ] E10–E12. Implement HTTP/HTTPS CONNECT, SOCKS4/4a/5, exceptions, proxy authentication and best-effort PAC. Support Basic/Digest, NTLM, Windows Negotiate, bearer and client certificates. Add consented cookies, custom headers and site login profiles backed by the OS keychain.
- [ ] E13–E17. Add mirror validation and failover, checksum expectations (MD5/SHA-1/SHA-256/CRC32), disk full/quota behavior, atomic publish on supported filesystems, explicit collision policies and scheduled global/job/host bandwidth limits.
- [ ] M1–M4. Verify HTTP/TLS. Add FTP/FTPS (passive/active, REST and modes), SFTP with host-key validation, and WebDAV listings and ranged GET over `TransferSource`.
- [ ] Q1–Q6, Q10, Q13–Q15. Add Main and custom queues, category rules and override, folder/connection constraints, priority with aging, bulk lifecycle actions, start on startup, FTS and filters, statistics and restart-persistent retry.
- [ ] Q7–Q9. Implement bounded padded, alphabetic and Cartesian batch expansion, skippable preview/probe, versioned JSON/CSV/text/HTML with dry-run, best-effort IDM import and rules for clipboard review.
- [ ] Q5, Q11–Q12. Implement timezone-aware one-shot, recurring and missed schedules, wake handling and DST dedupe. Add confirmation and cancellable countdown for power actions and an explicit allowlist for post-download programs.
- [ ] Ship documented CLI exit codes and versioned JSON. Add local command forwarding for add/list/show/pause/resume/remove/retry/import/export, then batch/speed/grab/schedule/status as capabilities land.
- [ ] Run the torture and 10k-job tests on Linux and Windows. Track E20 torrent after 1.0 per §2.

## Phase 2 · browser and media (§3.2–3.3, §5–6)

- [ ] B1–B5. Retain working Linux capture during integration. Add Chromium MV3 and Firefox builds, capture rules for site/type/size/mode, context menu, popup, overlay, start-with-app-closed and filtered all-links review.
- [ ] B6–B10. Add explicit auth/cookie consent, configurable private mode with safe defaults, history import, permission review, per-user native host registration and store-signed builds. Track Chrome/Edge/Firefox gates and Brave/Opera/Vivaldi compatibility.
- [ ] Version, bound and validate native messages. Add same-user IPC, Unix peer checks, Windows named-pipe DACL, single-instance forwarding, read/write framing, redacted diagnostics, and downgrade/fallback behavior for 0.4 hosts.
- [ ] M5–M10, M12–M13. Rank network/DOM/manifest candidates, normalize dedupe, support progressive, HLS VOD/live (including ordinary AES-128, ranges, subtitles/audio and discontinuities), DASH addressing/live/representations and quality picker. Detect and decline protected streams before requesting segments.
- [ ] M8, M11. Use optional user-installed tools. Validate mux duration, keep source tracks when unavailable, use safe argv/path and process-tree cancellation, cap runtime/output, and show provider version/terms guidance.
- [ ] Verify the 100-site corpus at ≥98% capture, 1,000 reservation races with zero orphans, playable media results and Chrome/Edge/Firefox store approval.

## Phase 3 · site grabber (§7)

- [ ] G1–G4, G6–G8. Persist resumable BFS frontier and normalized URL identity, scope/depth/MIME/size rules, robots cache, per-host delay and Retry-After. Add per-project opt-in credentials and same-origin policy.
- [ ] G5, G9–G10. Rewrite HTML, srcset, inline CSS, stylesheet URLs/imports and query collisions using stable path mapping. Keep scripts inactive during crawling, preserve external links by policy, deduplicate assets, and export report/ZIP/WARC.
- [ ] Enforce destination confinement, host/scheme/IP rules through DNS and redirects, response caps and file/path safety. Prove restart recovery, collision handling and correct offline output for ten documentation sites.
- [ ] Deliver project setup, progress, errors and offline output actions in GUI and CLI.

## Phase 4 · desktop, local control and distribution (§3.6–3.7, §9–10, §13)

- [ ] U1–U2, U7, U9. Add virtualized, sortable and persisted columns, filters, search, details, segment map, speed and error timeline; add drag/drop, rebindable shortcuts, an optional floating target and complete context menus.
- [ ] U3–U4, U10. Add tray close policy, speed and queue controls, native notification actions/sounds, autostart, shell menus, deep links, suspend/resume and metered network awareness.
- [ ] U5–U8, U16. Add theme, density, DPI, RTL, screen reader labels, keyboard flows, contrast and non-color status. Build Fluent/pseudo-locales and translated help, then verify 30 locales.
- [ ] Cover General, Downloads, Connection, Proxy/SOCKS, Site Logins, File Types/Categories, Save To, Scheduler, Site Grabber, Browser Integration, Sounds, Dial-up/Network, Advanced, Updates and Privacy. Check default, validation, migration, CLI/API override and tests for each.
- [ ] Complete add, batch, settings, scheduler, site grabber, job properties, import/export, update and onboarding dialogs. Keep initial download and migration functional without waiting on network checks.
- [ ] U11–U12. Ship DEB/RPM/Flatpak/AppImage and Windows MSI with portable mode and appropriate alternative channels. Scope macOS DMG/Sparkle after the platform decision. Verify signing, SBOM, checksums, clean install/uninstall, native messaging and portable confinement.
- [ ] Sign update manifest/artifacts, verify before execution, wire staged rollout and rollback; preserve queue and settings on N-1 upgrade. Integrate opt-in antivirus scan results, power controls and privacy-preserving diagnostics.
- [ ] U13–U15. Finish CLI/IPC, opt-in crash reporting and authenticated loopback REST/SSE with schema, body/rate limits and secure web sessions. Plan explicit remote access separately from local operation. Require HTTPS and scoped filesystem access if deployed.
- [ ] Run accessibility and keyboard audits and prove settings coverage, localization, installer and rollback gates.

## Phase 5 · hardening and beta (§12, §14, §17–20)

- [ ] Run byte-identity, pause/resume, bitmap, orphan and DST invariants. Fuzz local parsers defensively, inject disk/power/network faults, and kill during transfer, checkpoint, publish, verify, unzip and migration.
- [ ] Run the OS/arch/filesystem/browser/network/locale/scale matrix. Capture Windows 11 and Ubuntu 24.04 with Chrome/Edge/Firefox and direct, HTTP-proxy and SOCKS5 paths. Add compatibility runs for other supported configurations.
- [ ] Verify filename normalization, no unintended overwrite/escape, scoped secrets/keyring, redacted diagnostics/exports, secure update and privacy controls. Complete independent defensive review of IPC/API/update and track fixes.
- [ ] Measure ≥900 Mbps 1 Gbps LAN, ≥85 Mbps WAN simulation, CPU <3% of a core per 100 Mbps, RSS <120 MB with 5 jobs and <250 MB with 50, startup <300 ms, 10k-row frame p95 <16 ms and search <100 ms, resume first byte <500 ms, recovery <2 s, installer <25 MB and binary <15 MB.
- [ ] Complete counsel review of patent, DRM/site terms, trademark, licenses, privacy, crypto/export and consumer terms. Record store approvals, support runbooks, release freeze and disaster-recovery drill.
- [ ] Run consented 200–500 user beta and internal soak. Require ≥99.5% crash-free beta sessions, ≥99.9% internal soak, ≥99.5% resume success, zero data-loss reports and two weeks without P0/P1 issues before signing 1.0.

### Release acceptance evidence

| Plan tests | Required evidence |
|---|---|
| 1–5 | 1 MiB/4 GiB/20 GiB identity, 200 abrupt kill points, ignored Range, changed ETag, malformed/short/encoded responses |
| 6–10 | Basic/Digest/NTLM and proxy credentials redacted, HTTP/SOCKS5/best-effort PAC, 32-connection cap, bandwidth ±10%, disk-full pause and recovery |
| 11–14 | Mirror content identity, checksum mismatch retains file, reboot/upgrade resume and alternate protocol resume/publish |
| 15–22 | Capture corpus, browser races, live/VOD HLS, DASH mux, DRM refusal, batch filters, and native protocol upgrade |
| 23–26 | Ten offline mirrors, local address refusal, crash-resumable crawl and confined paths |
| 27–32 | Clean installers and portable confinement, signed update rollback, DST/wake once, 10k-row performance, manual screen-reader and locale/RTL runs |

- [ ] Link reproducible evidence with commit, platform, configuration and results for every §20 item. Record platform exceptions only when the 1.0 scope decision resolves them.

## Phase 6 · launch and operations (§15–18, §22–23)

- [ ] Resolve Windows/Linux launch order, macOS timing, egui lifetime, optional sidecars, telemetry/metrics consent, free/Pro split, licensing and torrent scope. Track §15’s macOS gate and the post-1.0 recommendation as an explicit decision. Resolve when the local headless command path and remote UI become supported.
- [ ] Resolve scheduling conflicts in the plan: start testkit before engine cutover, finish dynamic segmentation only after the sink is stable, and require durable capture before cancelling the browser download.
- [ ] Ship signed Windows/Linux 1.0 after gates, with release notes, support/status page and rollout 5% → 25% → 100%. Track rollback and weekly triage during the first six weeks, then monthly releases.
- [ ] Track first download <3 minutes, warm browser handoff <1.5 s, full settings test coverage, 30 locales ≥95% translated, throughput ≥90% of reference aria2, and the plan’s install, conversion, refund, support and NPS targets where measurable.
- [ ] Schedule approved follow-ons: macOS, torrent/magnet, remote UI GA, standalone daemon/container, plugin API, mobile PWA, Metalink, cloud offload and archive workflows.
