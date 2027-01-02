# Drift feature verification

**Check [active assignments](idm-parity-plan.md#active-assignments) before starting work.** The plan’s **Work** column records ownership. This page records evidence.

This is the development branch inventory for [the feature matrix](idm-parity-plan.md#3-competitive-baseline-what-idm-actually-does). Use it alongside the [32 release gates](release-gates.md), [reproduction instructions and results](implementation-status.md) and [support runbook](runbook.md). The public 0.4 release predates this work.
Run `python3 tools/parity_coverage.py` to verify coverage, ordering and evidence paths. The script checks inventory consistency. Reproduce each test separately before relying on its results.


**Exercised** means a focused check has run on at least one platform. **Partial** means a substantial part of the target or its verification is still outstanding. **Open** means the requested behavior is missing. **Deferred** identifies a post-1.0 option. These rows differ in effort and do not measure the percentage of work left or certify release readiness. Paths are relative to the repository root.

## Transfer engine

| ID | State | Implementation or remaining check | Evidence path |
|---|---|---|---|
| E1 | Exercised | 1–32 connections and a 32-range trial. Repeat on a controlled gigabit link. | `tools/rate_probe.py` |
| E2 | Exercised | Adaptive splits, backoff and tail merging. `tools/split_probe.py` resumed 269,549,639 bytes with two body requests. Engine fixtures are test-only. Dependency graph, cargo-deny and cargo-machete checks passed locally. | `crates/drift-engine/src/transfer.rs` |
| E3 | Exercised | Sparse payload, durable block bitmap and large-file restart trials. Physical reboot matrix outstanding. | `tools/crash_probe.py` |
| E4 | Exercised | HTTP 200 on the probe reuses its body. Later refusal restarts once as a single stream. | `src/tests.rs` |
| E5 | Exercised | Strong validators and size guard reuse. Changed files restart and unsafe validators fall back. | `crates/drift-engine/src/transfer.rs` |
| E6 | Exercised | Bounded retries, jitter, HTTP 429 deadlines and queue handoff. | `crates/drift-engine/src/queue.rs` |
| E7 | Exercised | Connect and read timeouts plus cancellation of a stalled probe. | `crates/drift-http/src/lib.rs` |
| E8 | Exercised | Local TLS server negotiated HTTP/2, then tested HTTP/1.1 fallback on protocol rejection and invalid ranges. A 403 stayed final. | `tools/http2_probe.cjs` |
| E9 | Exercised | Shared client pool and connection permits. Ten jobs share the configured origin cap. | `crates/drift-http/src/lib.rs` |
| E10 | Exercised | 110 manual and PAC byte checks plus proxy login and exception trials. Passive FTP, FTPES and FTPS resumed through CONNECT with matching SHA-256 in `tools/file_probe.py`. PAC supports simple host policies. | `tools/proxy_faults.py` |
| E11 | Exercised | Keyring profiles, Basic, Digest, bearer and HTTPS proxy login. Windows HTTPS NTLM and Negotiate profiles use WinHTTP. [Windows request preparation, origin and header tests passed](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53141495709/job/164560053841). A private HTTPS form trial verified the saved cookie and rejected replacement. Live domain trials remain. | `docs/logins.md` |
| E12 | Exercised | Opt-in, bounded job cookies seeded from a keyring profile. Two TLS downloads exercised renewal, isolation and redaction. Fixed cookie/header profiles, UA and referrer supported. No automatic browser import. | `crates/drift-http/src/auth.rs` |
| E13 | Exercised | Bounded mirror comparison and failover with a mandatory SHA-256 and origin-scoped headers. | `tools/login_probe.py` |
| E14 | Exercised | MD5, SHA-1, SHA-256 and CRC32. Completed-file verification and mismatch handling tested. | `crates/drift-engine/src/checksum.rs` |
| E15 | Exercised | Sparse allocation and pausable reservation passed on Linux. Windows and macOS tests and Linux full-volume recovery [passed](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53074948351). All three locked fuzz targets ran 2,048 inputs each after updating the separate lockfile. Physical exFAT, network volumes and quotas still need release checks. | `crates/drift-store/src/sink.rs` |
| E16 | Exercised | Queue, job, origin and global limits plus time windows. Repeat scheduled measurements on dedicated hardware. | `tools/queue_rate_probe.py` |
| E17 | Exercised | Rename, number, skip and explicit replacement. A crash between replacement link and rename retains the old file. | `tests/cli.rs` |
| E18 | Exercised | Bounded redirects, downgrade rejection and removal of site headers after crossing origins. | `crates/drift-http/src/lib.rs` |
| E19 | Exercised | IPv6 loopback transfer and dual-stack address-order tests. | `src/tests.rs` |
| E20 | Deferred | Torrent and magnet support are post-1.0 options. | `docs/idm-parity-plan.md` |

## Protocols and media

| ID | State | Implementation or remaining check | Evidence path |
|---|---|---|---|
| M1 | Exercised | HTTP ranges and TLS downloads with locally issued test certificates. | `tools/login_probe.py` |
| M2 | Exercised | Passive and opt-in active FTP, explicit and implicit FTPS, folder listings and binary restart. | `tools/file_probe.py` |
| M3 | Exercised | SFTP restart, pinned SSH host and isolated keyring login. | `tools/sftp_login_probe.py` |
| M4 | Exercised | WebDAV directory listing, download and resume. | `crates/drift-ftp/src/dav.rs` |
| M5 | Exercised | Direct media links and page resource discovery. More site coverage needed. | `browser/extension/common.js` |
| M6 | Exercised | HLS VOD, byte ranges, supported AES-128 segments, discontinuity handling and sliding live playlists. | `tools/media_probe.py` |
| M7 | Exercised | Static single-period templates, lists, whole files and flat SegmentBase indexes plus dynamic timelines. Local indexed MP4 playback verified 13 exact byte ranges and both tracks. Multi-period MPDs and nested indexes remain unsupported. | `crates/drift-media/src/stream/dash.rs` |
| M8 | Exercised | FFmpeg mux, duration checks, optional separate video and audio publication and offline merge after restart. | `tools/media_probe.py` |
| M9 | Exercised | Manifest inspection, height selection and desktop preview. | `src/ui/quality.rs` |
| M10 | Exercised | [Hosted Chromium and Firefox checks](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53074948351/job/164350973131) verified synthetic poster and caption discovery separately from video and keyboard selection on Linux. The full browser and site matrix is pending. | `browser/extension/common.js` |
| M11 | Partial | Explicit profile opt-in and bounded external helper. Local fixture only. Provider terms and distribution review outstanding. | `tools/provider_probe.py` |
| M12 | Exercised | Live duration and byte limits, early finish and interrupted sliding captures. Long recordings need further trials. | `tools/media_probe.py` |
| M13 | Exercised | Refuses protected manifests before fetching media. Six synthetic cases include Widevine, PlayReady and FairPlay signals. | `tools/media_probe.py` |

## Browser integration

| ID | State | Implementation or remaining check | Evidence path |
|---|---|---|---|
| B1 | Partial | Chromium on 100 distinct loopback origins, Firefox Linux and macOS handoff and cancellation race tests. Windows Firefox retained the file in the browser. Complete the browser, operating system and 100-site matrix. | `browser/smoke.py` |
| B2 | Exercised | Menu installation and explicit link, media and page routing exercised with both API mocks, including linked images and private skips. Native menu trials remain under gate 16. | `browser/extension/background.js` |
| B3 | Exercised | [Chromium panel and Firefox keyboard checks](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53067676993/job/164327549083) exercised synthetic media selection and one-time review. Manual scans explain blob-only players and inspect allowlisted lazy media attributes. 53 extension checks passed. Broader site coverage belongs to gate 16. | `browser/extension/popup.js` |
| B4 | Exercised | Toolbar and context page link review, hidden selections, filtering and paused batches. Chrome and Firefox simulations cover tab navigation and expired single-use requests. | `browser/background.test.cjs` |
| B5 | Exercised | Silent, ask and manual modes. Domain, glob, bounded regular expression, type and minimum size rules. 50 extension checks cover approval races and priority for exclusions. [Chromium](implementation-status.md#native-recovery-and-browser-confirmation) kept the original bytes on decline and transferred the approved file to Drift. Profile opt-out prevented origin contact and launch. Manual review and pending reservation cleanup remained available. | `browser/extension/common.js` |
| B6 | Partial | Completed manual same-origin HTTPS review with site referrer and browser UA. Users choose a keyring profile in Drift. 39 extension tests and 100 native handoffs passed. Browser cookie transfer remains unavailable. | `docs/browser.md` |
| B7 | Exercised | Manual private popup review needs per-selection confirmation. Both browser API mocks cover default skip, missing flags, consent reset and tab changes. Native private-window trials remain under gate 16. | `browser/extension/background.js` |
| B8 | Open | Sideloaded packages only. Store signing, submission, approvals and live update checks remain. | `browser/package.py` |
| B9 | Exercised | Windows MSI install, native hello and removal in hosted checks. Six Linux and macOS profile registrations, hello, repeat install, conflict handling and uninstall in disposable profiles. Real browser matrix stays in gate 16. | `browser/package_test.py` |
| B10 | Exercised | [Hosted Chromium import and Firefox history checks](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53067011407/job/164325369711) passed with synthetic downloads. Firefox checked the packaged filter and a separate attachment handoff. | `browser/extension/popup.js` |

## Queues, automation and organization

| ID | State | Implementation or remaining check | Evidence path |
|---|---|---|---|
| Q1 | Exercised | Built-in Main and named queues. Desktop, CLI and bearer API changes persist. | `tools/api_probe.py` |
| Q2 | Exercised | Ordered MIME prefix and extension rules choose a queue and folder, including compound extensions and explicit overrides. | `crates/drift-core/src/automation.rs` |
| Q3 | Exercised | Global and named queue concurrency from 1 to 50, folders, speed limits and FIFO options. Explicit save location takes precedence. | `src/tests.rs` |
| Q4 | Exercised | Round-robin queue dispatch with priority and age credit within a queue. | `crates/drift-engine/src/queue.rs` |
| Q5 | Exercised | Interval, cron and one-time schedules with per-session recurring and single-batch finish actions. Tests cover skipped, overlapping and revoked starts. Real sleep and wake checks remain under gate 29. | `docs/automation.md` |
| Q6 | Exercised | Pause and resume globally or in a named queue. Pending browser reservations are excluded. | `tests/cli.rs` |
| Q7 | Exercised | Wildcard expansion, dry run, review and optional probe. | `crates/drift-core/src/batch.rs` |
| Q8 | Exercised | JSON, CSV, HTML and text lists. URL redaction and private export options tested. | `crates/drift-cli/src/lists.rs` |
| Q9 | Exercised | Host allow and ignore lists, minimum qualifying count and suppression of Drift copies passed an isolated X11 test. Windows listener cross-compiled. Native runner checks still pending. | `src/clipboard.rs` |
| Q10 | Exercised | Linux GIO launched a temporary login entry under a path containing spaces, ampersand and percent. Both legacy and current entry removal passed. Actual sign-in and package removal still need platform checks. | `crates/drift-platform/src/startup.rs` |
| Q11 | Exercised | Eight simulated countdowns cover quit, sleep, hibernate and shutdown after a blocked frame, with fresh and stale queue snapshots. Native command arguments checked without changing power. Real-device trials remain. No hibernate on macOS. | `src/ui/completion.rs` |
| Q12 | Exercised | [Native CI](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53110682799) passed Windows AppContainer token and macOS sandbox file access tests. Live Debian Bubblewrap test passed. Hosted Ubuntu blocked isolated networking and Drift refused approval as required. macOS sandbox-exec remains deprecated. | `crates/drift-platform/src/completion.rs` |
| Q13 | Exercised | Virtualized history search, sorting and filtering. CPU layout measurements cover 10,000 rows. Verify GPU presentation. | `src/ui/history.rs` |
| Q14 | Exercised | Site and type summaries, activity and rate chart. | `src/ui/statistics.rs` |
| Q15 | Exercised | Restart preserves timed retries and the active mirror index. | `tests/cli.rs` |

## Site grabber

| ID | State | Implementation or remaining check | Evidence path |
|---|---|---|---|
| G1 | Exercised | Depth-ordered frontier and resource limits. Ten bounded documentation samples are not complete mirrors. | `tools/docs_probe.py` |
| G2 | Exercised | URL, MIME and size filters, checksum-verified chunks and archive export. The [Windows interruption test](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53068303027/job/164329595795) passed after the fixture followed project startup order. | `crates/drift-grabber/src/lib.rs` |
| G3 | Exercised | Same-origin default with explicit HTTPS page origins and an optional CSS-only site. A resumed fixture verified exact hosts, path rules, separate robots policies and same-origin redirects. | `docs/grabber.md` |
| G4 | Exercised | Cached robots rules, wildcards, redirects and pacing. An earlier public sample may have requested excluded stylesheets before the wildcard fix. | `crates/drift-grabber/src/robots.rs` |
| G5 | Exercised | Offline HTML, source sets, CSS imports and image sets, optional folder preservation and external warnings. Resumed nested site and ZIP matched. Links resolve at final export. | `crates/drift-grabber/src/rewrite.rs` |
| G6 | Exercised | SQLite frontier, process interruption, project lock and explicit start and resume. | `crates/drift-grabber/src/tests.rs` |
| G7 | Exercised | HTTPS crawl client used an updated session across a redirect, ignored Set-Cookie on anonymous robots requests and refused foreign origins. No automatic web form submission. | `crates/drift-grabber/src/network.rs` |
| G8 | Exercised | Bounded overlap, a shared pacing clock and retry delays. Verify long crawls across hosts. | `crates/drift-grabber/src/parallel.rs` |
| G9 | Exercised | SQLite content deduplication by SHA-256 with individual URLs retained. | `crates/drift-grabber/src/tests.rs` |
| G10 | Exercised | WARC 1.1 request and response records plus ZIP and a report. Independent archive validation still useful. | `crates/drift-grabber/src/export.rs` |

## Desktop, platform and operations

| ID | State | Implementation or remaining check | Evidence path |
|---|---|---|---|
| U1 | Exercised | Sixteen history columns, site grouping, descriptions and UTC timestamps. Saved views restore order and sorting, including recovery from invalid indices. | `src/ui/tests.rs` |
| U2 | Exercised | Active HTTP segments and bounded speed history. | `src/ui/statistics.rs` |
| U3 | Exercised | A private Linux watcher verified speed and language changes, activation, menu commands and all four limits over D-Bus. Installed hosts on other platforms still need validation. | `crates/drift-platform/src/tray/linux.rs` |
| U4 | Exercised | A private Linux desktop service verified five notifications, actions and sound hints including rejection of stale folder actions. Actual playback, Windows and macOS still need review. | `src/ui/shell.rs` |
| U5 | Exercised | The headless desktop passed 30 simulated system-theme and display-scale changes across four themes, 100–200% zoom and right-to-left sidebar placement. Actual monitors and mixed-script review remain. | `src/ui.rs` |
| U6 | Exercised | 31 draft catalogs across 30 languages with 362 messages each. Two-width desktop test and audit pass. Only 9 fixed names and examples remain in scanned labels. Gate 32 still needs 95% measurement across the UI and native review. | `tools/locale_coverage.py` |
| U7 | Exercised | All 18 defaults and remaps dispatched once even when a modifier was released before rendering. Desktop tests exercised 100-row scrolling, range selection, search, rename, paste, pause, resume and removal confirmation. | `crates/drift-ui/src/keys.rs` |
| U8 | Partial | Linux AT-SPI actions, storage and verification checks plus Orca 48.1 speech strings, checked states and keyboard traversal. [915 palette comparisons](implementation-status.md#text-contrast) passed. Human listening, NVDA and VoiceOver checks remain. | `tools/accessibility_probe.py` |
| U9 | Exercised | Optional floating drop target, visibility and completion behavior. | `src/ui/drop_zone.rs` |
| U10 | Exercised | Both packaged Linux launchers opened exact URLs for review through GIO and AT-SPI with no request. Verify installed Explorer, Finder and Linux menu associations on clean machines. | `crates/drift-platform/src/shortcut.rs` |
| U11 | Exercised | Development MSI, DMG and Linux formats. Disposable-key Linux portable update and rollback. Windows MSI staging, certificate checks and installer handoff added. Optional Sparkle controller and packaging added. Hosted MSI upgrade, downgrade refusal, unsigned updater rejection and a disposable-key Sparkle build passed. Publisher-signed live upgrades remain. | `docs/updates.md` |
| U12 | Exercised | Portable root validation, relocation, paused transfer resume and update rollback. | `tests/cli.rs` |
| U13 | Exercised | Standalone and forwarded commands, schema 1 JSON, queue controls and repeatable public headers. The migration example `/d URL /p DIR /f NAME /q /n` saves a paused job. See README for supported switches. | `crates/drift-cli/src/lib.rs` |
| U14 | Exercised | Linux HTTPS login, progress, pause, resume, logout, restart and replay tests over a temporary SSH tunnel between two loopback addresses. Gateway denied the API port. Real-device checks and external review remain. | `tools/web_probe.py` |
| U15 | Exercised | Opt-in desktop Rust panic reports with local example, review, export and deletion. Four isolated restarts checked saved consent, worker panics, failed saves and revocation. No automatic upload or native crash dump. | `src/diagnostics.rs` |
| U16 | Exercised | Offline help and F1 share 15 translated topics and 62 control explanations per catalog. All 31 language sections, 959 links and two-width desktop render checked. Longer English chapters and shortcut descriptions remain untranslated. Hosted offline layout checks passed at two widths in light and dark modes. | `tools/build_docs.py` |

## Remaining decisions and external checks

- The architecture and first-month tasks in sections 4 and 21 have working implementations in the workspace, including the SQLite importer, asynchronous transfer stack, CLI and multi-OS CI. The phase-0 public demo, stable benchmark repeatability and a numbered release remain separate work.
- For sections 11 through 14, retain the migration fixtures, permissions tests, local recovery results and package tests. Independent security testing, a legal and privacy review, clean-system installer trials and trusted publisher keys are still required for release.
- Sections 15 through 18 and 22 need owners for staffing, budget, pricing, platform order, the beta cohort and staged promotion. No launch approval or beta crash-free rate is inferred from CI. The six-week initial support period and monthly cadence begin after launch.
- Section 19 requires an upgrade path that retains users’ data. Keep original queues and partials during migration. Test real prior-version profiles on all supported platforms before declaring the upgrade gate met.
- Continue to apply the exclusions in sections 2 and 23. Refuse protected streams, retain explicit user control and avoid claiming compatibility for untested providers.
