# Drift parity verification

Development branch `parity/engine`. The [roadmap](idm-parity-plan.md#15-roadmap-and-delivery-plan) is the scope. The published 0.4.0 package does not include this development work. A passing build covers only the exercised paths. See the [84 feature checks](parity-checklist.md). Track the [32 acceptance tests](release-gates.md) separately from release readiness.

| Phase | Available in source | Remaining evidence or engineering |
|---|---|---|
| Foundations | Workspace, [engine commands and event subscriptions](adr/0002-engine-commands.md), [SQLite migration and bitmap recovery](adr/0001-transfer-recovery.md), range fault fixtures, three-OS test jobs | Stable throughput across runs, long fuzz campaigns, remaining crate boundaries, versioned release |
| Transfers | Dynamic ranges with per-origin split feedback, HTTP profiles, [keyring-backed logins](logins.md), [FTP, FTPS, SFTP and WebDAV](remote-files.md), scheduled rate caps, desktop limit controls, retries, checksums, SHA-256 mirror gating, [desktop rule editor, queue scheduling and one-time completion actions](automation.md), CLI and local IPC, collision controls, storage pause | Integrated enterprise authentication, form sessions, recurring completion rules, system volume exhaustion and upgrade matrix |
| Browser and media | Standalone native host, private-mode skip, durable browser reservations and acknowledgement retries, capture exclusions, page link review, [streaming](streams.md), synthetic mux and playback checks | Session permissions, long recording recovery trials, 100-site capture study, browser matrix, store approval |
| Site grabber | [Resumable projects with optional HTTPS profiles](grabber.md), bounded concurrent requests, HTML and CSS rewriting, ZIP and WARC | Complete site verification beyond bounded samples, long-running public asset trials and advanced CSS |
| Desktop | [Statistics and active ranges](start.md#inspect-transfer-activity), virtualized history, filters and sorting, remappable shortcuts, themes, [language preview](languages.md), compact layout, interface scaling, AccessKit, tray, close preferences, optional notifications, floating drop target, file-manager review, CLI, start at login, portable profiles, [signed Linux portable updates and rollback](updates.md), DEB, [additional Linux formats](linux-packages.md), development MSI and DMG recipes | Desktop integration, settings, accessibility and locale testing, clean-machine installs, publisher keys, platform updaters and rollback trials |
| Hardening | Local transfer fault injection, Chromium integration, generated media, 10,000-job queue test | Independent security and legal reviews, hardware benchmarks, two-week beta with 200–500 participants, crash-rate and severity gates |
| Launch | No release issued | Signing accounts, product decisions, store approvals, staged rollout and ongoing support |

## Reproducible checks

Run from the repository root. Tests use temporary profiles. Keep profiles, browser registrations and exports private because download URLs may contain secrets.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked -- --test-threads=1
cargo build --workspace --locked
node --test browser/background.test.cjs
python3 browser/package_test.py
python3 tools/media_probe.py
python3 tools/crash_probe.py
python3 tools/crash_probe.py --mib 20480 --kills 200 --connections 8 --mbps 270 --seed 227
```

The last command needs more than 20 GiB of free space. Run it on an isolated machine. The rate cap is a simulator setting. The separate 100 Mbps throughput test is in the README. The [CI workflow](../.github/workflows/tests.yml) also installs a DEB and starts its desktop under Xvfb, exercises a Chromium popup with the real native host, tests the per-user MSI installation and removal and verifies the DMG.

### Native release recovery

Run `cargo build --locked --release --bin drift` followed by `python3 tools/recovery_matrix.py` on an isolated machine, or dispatch the test workflow with `recovery=true`. Each runner checks 1 MiB, 4 GiB and 20 GiB separately. The 4 GiB run uses eight connections, an 80 Mbps simulation and 200 forced process stops with seed 227. Recovery timing starts before launching the CLI and ends after the server writes the first payload chunk beyond the probe. The final hash is calculated independently from the on-disk file. Windows uses process termination and Unix uses SIGKILL.

The script needs at least 21 GiB free in the temporary directory for all three sizes. A missing measurement or insufficient space leaves the job red. Inspect the per-size JSON artifacts and the job summary to separate skipped sizes from failures. The probes use a temporary profile and remove their payloads on exit.

## Recorded runs

- The initial 4 GiB Linux trial on the CLI and range engine survived three process kills and an injected disconnect. The slowest observed restart to first data was 0.182 seconds or less. The verified SHA-256 was `42ce036ac2ccbbccdd2232d1fd41bb786a07fb8576f6082f9e7ebb9d14c91235`.
- [Cross-platform host and installer run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52484510962) covers commit `35452eb`. Windows, macOS and Ubuntu 24.04 jobs passed. The Windows test builds and exercises an unsigned debug MSI on a disposable hosted runner. The macOS job verifies a debug disk image without notarization.
- The 10,000-job fixture checks persistence and removal. The separate layout test below measures CPU time. GPU frame presentation and screen-reader interaction still need separate measurements.
- A 20 GiB Linux run against `35452eb` with an injected disconnect, 200 process kills, eight connections and a 270 Mbps simulated cap passed byte comparison. The SHA-256 was `12d6ea9d7053b37011ca736d1e2936fe170fe125aa5de6db74997976f44ecf1f`. Median time from process start to resumed payload was 0.289 s, with a 95th percentile of 0.736 s. Restarts 122–124 took 2.216, 2.689 and 4.077 s. That trial missed the two-second maximum. See the later repeat below. The test now also reports probe and first range request timings to separate startup from payload delay.
- The 12 GiB repeat using the connection limits in `819f68a` with a stable source and `--mbps 160 --kills 200 --seed 227` matched SHA-256 `3cd39ede4ba323a20ab607670770417b8c979d53a2bb336a27e510381ea85a54`. Median time to probe, request a range and receive payload was 0.130, 0.171 and 0.457 s respectively. Payload p95 was 1.667 s. Eight restarts exceeded two seconds, with a worst case of 5.386 s.
- [Ten-page documentation check](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52528072360) passed all ten public origins after adding bounded same-origin robots redirects. Each sample allows eight files and 4 MiB and repeats the export for hash comparison. This measures limited pages and immediate assets. It does not verify complete offline sites.
- [Engine command run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52485355331) and [storage policy run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52485941465) passed all four CI jobs. Quota testing used an injected storage error. See the separate constrained-volume check below.

## Connection and rate experiments

Run `python3 tools/rate_probe.py` after a debug workspace build. This includes process startup, transfer, publication and exit in the measured interval. One series overlapped other work. The repeat ran without a competing build. Both 96 MiB range trials reached 32 simultaneous requests and produced identical files. A sustained 1 Gbps soak is still outstanding.

| Limit (KiB/s) | First run (KiB/s) | Repeat (KiB/s) |
|---|---:|---:|
| Job, 100 | 84.8 | 97.2 |
| Origin, 1,024 | 921.0 | 950.8 |
| Global, 10,240 | 9,639.3 | 9,861.7 |

The repeat met the ±10% target at all three rates. The first two limits missed it in the initial run. Measure on a dedicated machine before signing off.

## Dependency checks and input coverage

Run `tools/audit.sh` with Python 3.11+ on x86-64 Linux. It verifies the downloaded tool checksums, enforces internal crate boundaries, checks RustSec advisories, dependency licenses and sources, and lists unused dependencies. The CI artifact `drift.cdx.json` covers the full Cargo graph including platform and development dependencies. It excludes external programs such as FFmpeg. The workspace packages are private to Cargo and retain the project's [license and addendum](../LICENSE). The license list in `deny.toml` tracks current third-party licenses for change detection. It does not constitute a legal review.

The scheduler now uses Jiff with a bundled time zone database. The HLS parser still pulls in chrono transitively. Cargo-deny checks maintenance status on direct dependencies. Its duplicate-version warnings and the remaining transitive chrono dependency need periodic review.

`cargo test --workspace --locked input_smoke` runs deterministic input checks against URL and filename handling, disposition headers, native request framing, HLS byte ranges and DASH timelines. These checks exercise generated inputs and include no network requests. Longer fuzz and chaos campaigns remain outstanding.


## Remote transfer measurements

The Linux debug CLI resumed a 5 MiB plus 11 byte fixture from the exact checkpoint offset on each server after forced termination. WebDAV resumed at 327,680 bytes, FTP at 2,162,688, explicit FTPS at 1,966,080, implicit FTPS at 2,031,616 and SFTP at 1,835,008. Each published result matched SHA-256 `6a4e6d5fa97192eb636dede7e35f517ddf559918521969035155cc450c60f073`. SFTP refused the incorrect fingerprint before reading the file. [Reproduction instructions](remote-files.md#recovery) use disposable local fixtures.

A 20 MiB run of `python3 tools/crash_probe.py --stable --kills 0 --profile-kib 2048 --mib 20` measured 1,879.1 KiB/s with an all-day 2,048 KiB/s scheduled limit. Both the client and server shared the cloud computer. This run measured 50.5% of one core for the debug CLI, well above the release CPU target at a lower throughput. Release tests and platform-specific measurements remain necessary.

The CI workflow's optional benchmark dispatch creates isolated Linux network namespaces with 1,500-byte MTU and disabled segmentation offloads. The LAN run uses a 1 Gbps rate. The WAN run sets 100 Mbps, 20 ms each direction and random 0.5% loss per direction. The link logs include CLI child CPU estimates, hashes, peak requests and end-to-end goodput. The script does not change the runner's primary network interface.

## Login verification

The Linux integration test `python3 tools/login_probe.py` uses a fresh D-Bus session, GNOME Keyring, a temporary HTTPS server and a synthetic bearer token. It verified saving, reading and deleting the credential across CLI invocations. After deletion, a second transfer failed without publishing the file. The token did not appear in the captured output or Drift profile files. The Rust tests use a mock keyring for other schemes, Digest challenge reuse and redirect handling. Live Windows and macOS keyring behavior still needs platform validation.

## Link measurements

[Initial isolated network run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52532081819) on `026547f` failed both speed gates. All hashes matched within each link test.

| Test | Connections | Goodput in Mbps, in the same order | Target |
|---|---|---|---|
| LAN, 512 MiB | 8, 32 | 673.7, 770.5 | 900 at 8 |
| WAN, 96 MiB | 1, 2, 4, 6, 8, 16 | 7.8, 12.5, 25.6, 25.4, 40.6, 60.2 | 85 with fewer than 8 |

Follow-up tests allow HTTP/1.1 connection reuse, add a single-stream curl baseline with the same hash check and include seven connections. The initial planner now distributes full blocks evenly within each gap and assigns any final short block to the last piece. The crash simulator also resets its virtual link queue between processes to avoid charging a new transfer for chunks that will never be sent. Earlier measurements are retained above.

[Site login CI](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52533062306) passed the three operating systems and dependency checks on `ccdefac`. The Linux package job includes the disposable real-keyring test.

## History performance

Run `cargo test --locked --release -p drift --bin drift history_render_budget -- --ignored --nocapture`. This sends scroll events to the desktop layout, verifies that the viewport reaches distinct rows, tessellates the result and searches for a specific file. It discards ten warmup frames and checks the 95th percentile of 120 samples against 16.67 ms and search against 100 ms. The test uses 10,000 paused jobs and a software-only egui context with the clipboard watcher disabled. It excludes GPU drawing, the window manager and transfer activity.

Before caching the immutable event's row order and counts, a Linux debug build took 22.2 ms at the median and 65.4 ms at p95, with a 55.8 ms search. These are diagnostic debug results. The release test runs separately on the Linux packaging runner.

The first cached debug run took 18.3 ms at the median and 39.1 ms at p95. Search took 130.3 ms on this run and the slowest frame took 874.6 ms. Both thresholds were missed on the shared machine.

### Visible scroll updates

Install Xvfb, xauth, XTest and `python-xlib==0.33`. Run `python3 tools/history_probe.py` after a release build, with `--rows 2000` for the smaller comparison. It opens a fresh virtual display with a 1100 × 700 Drift window, seeds paused jobs, sends wheel events outside the filename column and counts changes to a rectangle in that column. It discards one second of scrolling and measures five seconds. It confirms the imported row count and discards the temporary profile. Each sample is a checksum of the visible pixels. Sampling can miss updates or affect rendering time.

The [12 Debian Linux trials](evidence/history-xvfb-89e6e9f.csv) at `89e6e9f` used software rendering. Three default 10,000-row runs measured 44.18, 48.62 and 52.18 updates/s with 32.27–41.09 ms p95 intervals. Three default 2,000-row runs measured 57.79–86.52 updates/s. Six alternating trials with `LP_NUM_THREADS=2` varied widely at both sizes, including a 2,000-row run slower than every 10,000-row run. The 60 fps goal remains open. Repeat with hardware acceleration and frame presentation timestamps before attributing the delay to history size. The stripped Linux executable was 41,273,720 bytes (SHA-256 `1dea54655ef1f170b3619e8e775d3cbd779599aaaea6834a82dd18d902332389`), above the 15 MB target.

## Launch behavior

The simultaneous-launch test starts a second process entry point on a separate thread before the first desktop has finished opening its listener. It verifies exclusive profile ownership, forwarding, URI rejection, focus and an empty queue. A separate offscreen test checks that incoming links wait behind an existing dialog and open the correct form without starting a transfer. The Linux desktop entry passes desktop-file-validate. The DMG now includes a Swift Launch Services adapter. End-to-end OS handler selection remains open.

[Second isolated link run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52535477271) on `d9d9be9` passed the 900 Mbps LAN target. The eight-connection trial took 18.82% of one CPU core at 929.2 Mbps, approximately 2.03% per 100 Mbps. The WAN target remains open. All files passed SHA-256 comparison.

| Test | curl, one stream | Drift connections | Drift Mbps |
|---|---:|---|---|
| LAN | 949.8 | 8, 32 | 929.2, 928.6 |
| WAN | 7.5 | 1, 2, 4, 6, 7, 8, 16 | 6.5, 12.4, 24.0, 34.2, 38.3, 43.2, 66.9 |

Additional experiments separate a 40 ms RTT link without loss from a lossy link and repeat the lossy test with BBR when the hosted kernel supports it. The alternate TCP setting is confined to the private test namespace. The ordinary lossy test still runs with the runner default and retains its original threshold. Drift cannot choose a remote origin's congestion controller.

## Desktop integration checks

[Linux release history test](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52535466556/job/162539501497) on `d9d9be9` measured 0.382 ms median, 0.426 ms p95 and 0.466 ms maximum for layout and tessellation. Search took 1.418 ms. The macOS job on this run was cancelled. A [subsequent run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52536429520) passed native tests on Ubuntu, Windows and macOS including Windows protocol registration. These measurements predate the AccessKit and tray changes.

Linux tray fallback can be tested independently with `DRIFT_ISOLATED_BUS=1 dbus-run-session -- cargo test --workspace --locked missing_watcher -- --ignored`. The test uses an isolated D-Bus session with no watcher. Native tray visibility, notification actions, focus behavior, accessibility and real file associations still need manual verification on each desktop. The dependency inventory permits the Unlicense for the Linux StatusNotifier library ksni only.

## Sender comparison

The [four-profile release run](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52537905903) on `dc8d347` used the same HTTP/1.1 fixture and a fresh namespace for each row. All hashes matched. Values are Mbps.

| Profile | curl, one connection | Drift, one | Drift, four | Drift, seven | Drift, eight | Drift, 32 |
|---|---:|---:|---:|---:|---:|---:|
| LAN, 1 Gbps | 939.5 | — | — | — | 929.3 | 929.3 |
| CUBIC, 100 Mbps, 40 ms RTT, no loss | 88.2 | 85.9 | 85.4 | 83.6 | — | — |
| CUBIC, 100 Mbps, 40 ms RTT, 0.5% loss | 6.5 | 6.9 | 25.9 | 38.3 | 40.2 | 74.7 |
| BBR, 100 Mbps, 40 ms RTT, 0.5% loss | 91.7 | 89.7 | 87.7 | 87.7 | — | — |

The default lossy CUBIC condition failed. The other conditions met their throughput thresholds. BBR is a test environment comparison only. CPU usage at 85.9 Mbps was 4.16% of a core and at 89.7 Mbps it was 3.79%, both above the normalized CPU budget. LAN performance does not establish WAN performance.


## Portable profiles and Linux packages

The Linux CLI integration test moved a paused job to another directory, resumed it, compared the result byte for byte and verified the saved final path. Negative tests cover symlinked roots and destinations, external folders and keyring access. The portable ZIP smoke test extracts the archive, verifies its CRCs and moves a real queue. The Windows job repeats this test with debug binaries.

Linux development builds passed a local RPM digest and contents check, AppImage version check using extract-and-run, and Flatpak import into an isolated repository. These checks do not install the packages on a user's system.

## Full download volume

The Linux debug test `full_volume_pauses_all_and_resumes_without_user_action` used a private 32 MiB tmpfs with 29 MiB reserved. The queue database stayed on a separate volume. Two active transfers and one waiting job paused with storage errors. A fourth job stayed manually paused. After the test released the reservation, all three jobs finished automatically and matched the 6 MiB plus 71 byte fixture. The run took 30.52 seconds including the engine's 30-second timer. The test asserts the warning state used by the desktop. Visual rendering, simultaneous database volume exhaustion and Windows quotas remain separate checks.

## Signed portable upgrade and completion actions

The offline Linux probe built both 0.4.0 and a temporary 0.4.1 from the same checkout with an ephemeral Ed25519 key. The CLI upgraded and rolled back the executable, preserving a paused job and an automation cap of 711 KiB/s in both versions. It refused a locked profile, an altered manifest, a short artifact, a repeat installation and a damaged backup. The binary hashes matched their expected versions after recovery. This exercises executable replacement across a version change with the same schema. The [update guide](updates.md) lists outstanding distribution work.

Recurring start tests verify queue scope, empty and late runs, overlapping batches, countdown reset and cancellation after editing or removing the rule. Completion tests cover waiting, failed and removed jobs, a reset after interrupted countdown, program hash changes and literal argument handling. No power request or user program is executed during tests. Real desktop power transitions, permissions and notification delivery remain manual checks.

## Package validation

[Package matrix on fcf73f7](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52752587464) passed all five required jobs. The Linux release job installed the DEB, verified a launched desktop and native host, extracted the RPM, imported the Flatpak, exercised the AppImage and checked a relocated portable archive. The Windows job ran a per-user MSI installation and uninstall and exercised a portable debug build. The macOS job verified the DMG with its review helper. These are developer artifacts and hosted runner checks. Real clean-machine trials, signing, AppImage host registration and Flatpak portal support remain open.

## Repeated recovery and stream verification

The stable 12 GiB test on `e025253` repeated the earlier 200-interruption workload after resetting the simulator's idle virtual link between processes. Run `python3 tools/crash_probe.py --stable --mib 12288 --kills 200 --mbps 160 --seed 227`. All 200 recoveries met the two-second threshold. The transfer took 706.49 seconds and matched SHA-256 `3cd39ede4ba323a20ab607670770417b8c979d53a2bb336a27e510381ea85a54`. A later workspace build overlapped the final uninterrupted transfer. This is a local loopback result. It does not invalidate the earlier slower runs or establish a maximum for physical hardware.

| From process start to | Median | p95 | Maximum |
|---|---:|---:|---:|
| First probe | 0.044 s | 0.168 s | 0.459 s |
| First range request | 0.057 s | 0.176 s | 0.474 s |
| First payload | 0.115 s | 0.253 s | 0.530 s |

The mirror fixture returns HTTP 500 for all five primary attempts, then serves a 1 MiB mirror with the expected SHA-256. With a changed mirror payload Drift retained staged data and refused publication. The stream fixture verified four requested ranges from one encrypted HLS resource, with a discontinuity before segment three. FFmpeg decoded 4.032 seconds with both tracks. Separate protected DASH fixtures refused Widevine and PlayReady indicators before media fetch.

## Live rates and local API

[Windows and Linux validation on e025253](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52754441159) passed all jobs except macOS, which was cancelled. The native Ubuntu job includes the full-volume and disposable-key upgrade tests.

A new integration test changes active job and global caps over IPC, removes them, checks the final payload and reopens the saved queue. The schedule test adds and removes a rule while preserving another rule's exact next occurrence. The following local debug trials use `python3 tools/rate_probe.py` after the live-rate changes. Both observed 32 parallel requests in the final 96 MiB trial.

| Cap in KiB/s | First trial | Repeat |
|---|---:|---:|
| Job 100 | 99.0 | 98.5 |
| Host 1,024 | 1,006.7 | 1,010.0 |
| Global 10,240 | 10,103.8 | 10,110.0 |
| Schedule 2,048 | 1,752.3 | 2,008.4 |

The first scheduled measurement fell outside the 10% tolerance. All repeat measurements were within tolerance. Shared machine results can vary.

The [loopback API](local-api.md) has a synthetic integration test. Build the debug workspace and run `python3 tools/api_probe.py` on Linux with jsonschema 4.26.0. It checks a private token file, HTTP errors and limits, job lifecycle, progress events, schema validation, retention of a completed file, Ctrl+C cleanup and no overwriting of an unrelated token file. Automated tests do not replace an independent review of the API.

## Language verification

The first localization trial used 31 Fluent catalogs with 85 core messages each and an expanded English pseudo-locale. The catalog test exercises parsing, formatting, fallback and switching. A headless test changes each language through the engine settings, renders history at 1366 × 768 and 925 × 560, and opens Add download and Properties. It verifies a filename matching a translated label survives unchanged. This does not measure 95% string coverage, assess translation quality or certify correct rendering. Remaining work includes the other dialogs, regional formatting, native font and layout review, and screen-reader checks.

## Early recording finish

A local Linux debug run of `python3 tools/media_probe.py` verified a 3.021 s MP4 with both audio and video after a CLI finish request during the fourth segment. The duration-capped HLS run decoded 4.032 s. The DASH run decoded 4.010 s. Both protected manifests were rejected before fetching media. This exercises explicit finish and normal duration limits. Power loss and pause do not finalize a recording.

## Proxy verification

The Linux keyring probe now covers a synthetic HTTP 407 response, HTTP forwarding over TLS, CONNECT to a local HTTPS fixture and direct access using a proxy exception. Distinct randomly generated site and proxy secrets and the Basic header value were absent from the checked queue files and captured CLI output. The fixture rejects site credentials on the outer connection and proxy credentials on the inner one. Run `python3 tools/login_probe.py` in an isolated Linux environment with GNOME Keyring, dbus-run-session and OpenSSL. A separate Rust SOCKS5h test checks the destination hostname, byte range, validator and returned payload without connecting to an external site.

## Recovery repeat on the 20 GiB fixture

The Linux debug transfer binary built from `c963368` completed 200 interruptions and an injected disconnect. The [timings for each restart](evidence/recovery-20gib-c963368.csv) measure elapsed seconds from process start. The first payload met the two-second threshold on all 200 restarts. SHA-256 matched the generated source and the earlier 20 GiB trial at `12d6ea9d7053b37011ca736d1e2936fe170fe125aa5de6db74997976f44ecf1f`.

| Event | Median | 95th percentile | Maximum |
|---|---:|---:|---:|
| First probe | 0.038 s | 0.098 s | 0.269 s |
| First range | 0.055 s | 0.126 s | 0.372 s |
| First payload | 0.106 s | 0.208 s | 0.448 s |

Run `python3 tools/crash_probe.py --mib 20480 --kills 200 --connections 8 --mbps 270 --seed 227`. The timed transfer took 715.685 s, excluding final verification. Other builds ran on the same machine during this experiment. The simulator counted up to 15 concurrent server handlers, including requests still unwinding after client termination. Do not use this trial as a connection-cap measurement.

## Offline export verification

A subprocess test interrupts a fixture crawl during the second resource, reopens the database and verifies both the committed digest and the request counts. The interrupted page is requested once after restart. No completed page is requested again. Re-export requires zero fetches. A separate test saves six URLs using five distinct bodies, reopens the older inline-body format, checks an identical report and rejects a corrupted stored response.

[Hosted run on 4b6d880](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52761563350) passed Windows, macOS, Ubuntu, Linux release packaging and dependency checks. This includes Chromium link filtering, offline manual layout checks and early HLS finish.

## Desktop queue editor

The headless editor test renders all four tabs. It checks timestamp validation, extension normalization, preservation of unrelated schedules after clock advancement, rejection of conflicting drafts and persistence after reopening the database. Actual sleep and wake tests remain open.

## Durable HTTP retry verification

The Linux workspace passed 114 tests with three ignored after moving queue backoff into SQLite. A one-slot queue served another file during a three-second server delay. Reopening preserved the deadline and the five-attempt budget. Pausing a delayed job survived restart and cancellation removed its retry. A separate test killed the foreground CLI during a 429 response delay from a mirror after five primary errors. `resume-all` honored the wait and the final 1 MiB matched the expected digest. The primary still had exactly five requests. The API probe checked the retry object during a 429 delay and its removal on completion.

These checks cover pending HTTP retries. An interrupted active transfer still opens paused. The queue uses fixed retry budgets. A subsequent test held a sixth transfer after five HTTP 429 waits from the same source origin, served a different origin immediately, reopened the queue and verified all jobs completed. Retry budgets are still fixed.

## Desktop and packaging cross-check

[Hosted run on 08b4e95](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52901701096) passed dependencies, Windows, Ubuntu, macOS and Linux packaging. It includes the path alias regression for resumed jobs. This run predates the desktop rule editor and durable retry changes.

## Scoped offline navigation trial

The [first extended trial](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52902874960) passed 8 of 10 samples. It interrupted the Rust manual crawl after the index was committed. The resumed crawl preserved the index timestamp and SHA-256. Eight samples passed the ZIP, original checksum, re-export, CSS and local navigation checks. Django used a separate static origin and the PyTorch entry was a redirect page. The initial test found no usable stylesheet on either entry.

## Desktop, media and login checks

The Linux workspace passed 123 tests with three ignored after queue-specific actions. Tests cover the six optional history columns, secondary sorting within groups, clipboard filters, editing paused connections, queue controls over IPC and the 429 hold. The Linux Secret Service probe verified sensitive header fields through a TLS proxy and checked the queue and command output for the generated values. The synthetic media probe checked root-only previews for HLS, live HLS and DASH, refused both protected samples and decoded a selected resolution with audio and video.

[Hosted checks on 22e3738](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52902873693) passed on all three operating systems including the killed CLI mirror test. The later Chromium cold launch trial on 92204d7 failed because the first download completed in the browser. A separate Linux virtual display test launched the native desktop in 0.535 seconds and acknowledged disposal of one reservation.

## Offline coverage and browser follow-up

[The second trial](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52904246534) passed 9/10 samples. Django now rendered its stylesheet. PyTorch stopped without a detailed error. Its documentation origin also disallows `/*/_static/` in [robots.txt](https://docs.pytorch.org/robots.txt), which excludes its stylesheets. The next trial uses pytest as the tenth manual. Keep both earlier outcomes in the record. The first wildcard test exposed a matcher bug. The old matcher contacted a synthetic stylesheet under a disallowed directory, so earlier live trials may also have requested excluded assets. Their aggregate logs cannot determine exactly which URLs were requested. The revised matcher passed 13 grabber tests including multiple stars, query strings, end anchors, precedence and percent escapes. A fixture verifies that only the robots file is requested for an excluded stylesheet.

An isolated X11 desktop trial passed 100/100 synthetic native host requests. Cold launch through the first reservation took 0.859 s, with 21.710 s total. All 100 transfers were accepted, all payloads matched and zero reservations remained. A second pass with `xvfb-run -a python3 browser/native_probe.py` on the newer build passed 100/100 in 23.886 s, including 0.381 s through the first reservation. These runs exercised the native host directly so they do not count toward the browser rate or 100-site gates.

## Named queue rate probe

`python3 tools/queue_rate_probe.py` uses an isolated Linux profile, two different loopback origins and a shared Media queue. Both servers wait for their peer's GET before supplying the body. The first version of the probe did not recognize GETs carrying Range when the fixture ignored the range and supplied the whole body. After the fixture correction, both 4 MiB files matched the expected bytes on each run. The first rate was 954.1 KiB/s and the repeat was 994.2 KiB/s against a 1,024 KiB/s combined budget. These include CLI startup time.

## Offline navigation and X11 follow-up

[The third offline trial](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52906299466) on 969de34 passed 10/10 scoped samples. The Rust book contributed 15 entries and each other origin contributed 20, with no skipped resources among the 195 admitted entries. The sites were Rust, Python, Go, Serde, Django, SQLite, Git, Julia, NumPy and pytest. The test checked offline links, CSS, original hashes, ZIP bytes, repeat export and recovery after interruption of the Rust sample. The test budgets and scope are in the [grabber manual](grabber.md). The earlier results and wildcard limitation still apply to earlier versions. This run preceded the closed DNS resolver change.

The headed Chromium handoff trials on ff179cd and 969de34 both failed on the first item. Diagnostics showed an X11 startup panic after desktop launch. Neither run reached the listening socket, and the browser completed its own download. The next run installs the XKB and Mesa libraries used for Linux desktop testing.

## Chromium capture and popup controls

[Ubuntu on 7b233e2](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52906643021/job/163793927929) passed after the hosted runner installed the missing desktop dependencies. The Chromium test captured 100/100 synthetic files from one loopback origin, starting with the desktop closed. It checked browser cancellation, accepted jobs, the contents of each file, zero pending reservations and removal of the extension's retry entries. The popup also negotiated v2 and retained capture settings. This test is separate from the representative 100-site gate.

A later local Linux run of `browser/native_probe.py` verified that the progress query leaves a closed desktop closed. The native host then passed 100/100 loopback requests with no pending items in 20.794 seconds. Cold reservation took 0.322 seconds. The final progress reply was empty and the desktop acknowledged a focus request. All 27 JavaScript tests passed after adding inclusion filters, captions and poster review, anonymous counters and a capture policy recheck before cancellation.

## Live HLS recording limits

A synthetic 12-second FFmpeg source served in five overlapping four-second windows produced a 12.032-second MP4 with one request for each of twelve segments, in order. A separate 26 KiB cap retained two complete segments and produced a 2.021-second MP4. The manual finish and four-second cap trials produced 3.021 and 4.032 seconds. All four files decoded with audio and video. These are short loopback captures. The payload limit applies before the final MP4 remux.

## Parallel grabber verification

The 18 grabber tests passed on Linux after adding optional concurrency. One fixture allows only two full file allowances, waits for two requests to overlap, then checks that a third runs individually and a fourth is excluded by robots rules. A 429 in the second request interrupts the batch. The restart refuses all requests until the retry deadline. A separate timing test checks a shared 200 ms start interval, replacement of stale rules, and exact progress counts after every commit. The public documentation trials used the sequential option.

## Remote directory and password checks

Linux loopback fixtures verified anonymous MLSD directory listings over FTP, explicit TLS and implicit TLS, including nested filenames with spaces and a hash sign. All five remote protocols resumed at checkpoint offsets and matched SHA-256. A separate disposable Secret Service test transferred an SFTP file with a saved password. The fixture observed one password attempt for the matching account, none for a username mismatch or wrong host key, and none after deleting the profile. Queue files and CLI output did not contain the generated password.

The hosted [885501f build](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52909318481) passed the three operating system jobs, packaging and dependencies. It includes the 31-language quick start and bounded parallel crawl tests.

## File handling, power and address families

Linux verified 144 workspace tests with three ignored after adding NFC normalization, linked partial and checkpoint checks, opt-in idle sleep delay and dual-stack fixtures. The Windows GNU cross-check covered all targets. The rebuilt Linux media probe played generated audio and video. Five file-protocol fixtures resumed with matching SHA-256 digests.

An IPv6 loopback origin delivered a complete multi-range file. The dual-stack fixture used a local resolver override in both address orders and checked the Host and Range headers when the preferred family refused the connection. The HTTP client keeps both address families enabled for the underlying Happy Eyeballs connector. These checks do not measure the delay during a network outage.

The idle request tests exercise activation, unavailable helpers, release and reactivation. OS power behavior and actual suspend and resume still need to be checked on supported desktops.

## Generated fixture checks

Install a minimal nightly toolchain and `cargo install cargo-fuzz --version 0.13.2 --locked`, then run `tools/fixture_properties.sh`. A separate fixture workspace keeps the generator out of the shipping binaries. After fetching locked dependencies it runs offline. CI defaults to 2,048 cases per target with a fixed seed and checked-in examples. On Linux, `RUNS=10000` completed 10,000 runs each for filenames and generated Content-Disposition headers, native message round trips and truncated frames, and generated HLS byte ranges and DASH timelines. These are development builds without sanitizers. Longer campaigns and independent review remain open.

The Linux workspace passed 146 tests with three ignored after adding checks for noncontiguous writes and overlapping completed ranges. A generated fixture repeatedly opens a 32-block payload, interleaves partial writes, compares every completed block with the source after each reopen and verifies the final bytes. Five protocol resume trials and the media playback probe also passed after this change.

## Linux accessibility trial

Build the debug workspace. On Linux with Xvfb, xauth, D-Bus, AT-SPI, Python GObject bindings, the Atspi 2.0 typelib and xdotool, run:

```sh
GSETTINGS_BACKEND=memory DRIFT_ISOLATED_BUS=1 xvfb-run -a dbus-run-session -- /usr/bin/python3 -P tools/accessibility_probe.py
```

The initial inspection found unnamed input fields. After adding names, two local trials reached the empty state after an add, select, pause and confirmed remove. The test invokes AT-SPI actions by name and checks that the links field is focused before typing a synthetic URL. Xvfb has no window manager, so the fixture explicitly focuses its Drift window. The client reads the job name and state from a single selectable item. This does not assess spoken output, braille or usability with an actual screen reader.

The desktop [directory browser](remote-files.md#browse-a-folder) was exercised with the same isolated AT-SPI command. The client entered a loopback WebDAV collection, opened a subfolder, added its file to the link list and verified that the server received no file GET until Start downloads. It then read the active and paused states and removed the job.

### Orca speech and keyboard focus

With Orca 48.1 installed, add `--orca` to the isolated AT-SPI command above and use `LANG=C.UTF-8`. This opt-in test uses Orca's Python presentation generator with temporary preferences. It checks English names and roles without running a synthesizer. Other Orca versions may expose different Python APIs.

In the Debian 13 trial, Orca generated the name and role of the import field, the provider checkbox with both checked states, Add download, Pause and the paused file row. Tab moved from Download links to Paste from clipboard to Expand batch. Shift+Tab retraced the same path. The fixture never activates Paste. Audio delivery, pronunciation, braille, additional dialogs and native screen-reader sessions still need manual review.

## 32-range desktop soak

Run `xvfb-run -a python3 tools/soak_probe.py --desktop` with a Linux release build. Omit `--desktop` to measure the foreground CLI. The fixture uses one loopback origin, five jobs, and 7, 7, 6, 6 and 6 simultaneous ranges. Each connection receives 32 KiB every 1.5 seconds until the sample period ends. After that the origin sends the remaining bytes and the fixture checks every SHA-256. This measures sustained concurrency and memory, not maximum throughput.

The [five-job debug trial](evidence/desktop-5-debug-1ce06e2.csv) verified all five 128 MiB files. Each sample over 600 seconds saw all 32 range responses in progress. The desktop used 136.32 MB RSS at ten minutes, above the 120 MB goal. Its highest sampled value was 141.19 MB. The [50-job debug trial](evidence/desktop-50-debug-1ce06e2.csv) used 140.73 MB after ten seconds and verified all 50 files. It had five active jobs and 45 queued. Samples include Xvfb software rendering libraries loaded into Drift but exclude the separate X server. The Linux process fields in the CSV are in KiB. The summaries use decimal MB. Both debug runs used `--binary target/debug/drift`. The second added `--jobs 50 --seconds 10`.

## FTP modes and filename regression

The Linux loopback fixture now checks passive transfers first, then requires an EPRT or PORT command for an opt-in active listing and each side of a restart. Anonymous FTP, explicit TLS and implicit TLS all passed both modes and recovered the expected SHA-256. A separate CSV trial observed TYPE A and confirmed both lines for each protocol. Binary remains the default.

A [hosted generated case](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52945067144/job/163920488456) found that limiting an extension to 39 bytes could leave a trailing space. A regression test includes the original byte sequence and also checks truncation to a Windows device name. All three local generated targets then completed 5,000 more runs each. Two readable examples are included in the filename seed collection.

## Release size on Linux

For revision `828c3b2` on Debian amd64, the release executable measured 51,657,928 bytes and the native host 8,625,424 bytes. Running GNU strip with `-s` on copies reduced these to 38,053,192 and 6,155,800 bytes. The DEB shrank from 13,821,372 to 11,320,256 bytes, below the 25 MB installer target. The stripped portable ZIP passed relocation at 18,125,313 bytes. The desktop executable still exceeds the 15 MB target. Subsequent Cargo release builds strip symbols directly and the Linux package job reports the three sizes in its summary.

## Release memory and startup

The [ten-minute release trial](evidence/desktop-5-release-828c3b2.csv) at `828c3b2` reached 113.57 MB RSS with a sampled maximum of 115.28 MB, below the 120 MB target. All 32 responses remained active at each sample and all five hashes matched. In separate 20-second runs with five active and 45 queued jobs, the [desktop](evidence/desktop-50-release-828c3b2.csv) ended at 114.02 MB and the [foreground CLI](evidence/cli-50-release-828c3b2.csv) at 18.90 MB. Both verified all 50 hashes. These measurements used the original release executable before stripping symbols.

For startup, install Pillow with XCB support and Xvfb with xauth. Run `python3 tools/startup_probe.py`. The script starts its own virtual display with no window manager, warms an isolated profile once, times 20 more launches and terminates each process after detecting content. Timing includes process creation, rendering and polling until the upper-left 800 × 450 area has more than 32 colors. This provides an upper bound on first paint, including the cost of reading pixels. A [stripped release run](evidence/startup-release-828c3b2.csv) at `828c3b2` had a median of 476.41 ms and p95 of 1,416.55 ms, above the 300 ms target. It overlapped the end of the desktop soak on this shared four-core machine. Repeat without contention and with a real GPU.

## SSH host verification

The Linux SFTP login trial uses a disposable Secret Service, a loopback server and a generated Ed25519 host key. An initial check sent no credentials. An incorrect confirmation left the profile untouched. A correct confirmation wrote the expected OpenSSH public key for the specific port. With a different remembered key, both a second enrollment and an explicit manual pin failed before password authentication. Restoring the expected entry allowed an exact 80,000-byte transfer using `--ssh-host-key known_hosts`. The desktop accessibility trial with `--ssh-python /path/to/python` (an interpreter with AsyncSSH) displayed the generated key, dismissed it without writing a file, saved it on confirmation and then reused it. The loopback server received no sign-in attempts during that review.

## Per-origin split feedback

The scheduler samples aggregate and individual range rates every 500 ms. Each new sample and the previous moving average have equal weight. A speculative split gets two samples to raise the aggregate average by 15%. After two misses Drift pauses further splits for 30 seconds and raises the target to 25% for that origin. Pending ranges can still run, so a pause cannot strand missing bytes. This feedback controls speculative splits. The initial allocation and configured connection ceilings are unchanged.

The `host_hints` table in the queue database stores the final HTTP origin and the time of a failed attempt. Drift ignores hints older than 24 hours and future timestamps. Updates prune old rows and limit the table to 1,024 origins. It stores neither file paths nor query strings. The hints are advisory and do not affect recovery metadata.

After a debug build, run `python3 tools/split_probe.py` on Linux. A local trial served one half of a 16 MiB file immediately and capped the remaining half at a shared 1.25 MiB/s. Drift tried one extra range, then saved one hint without the synthetic URL query. A fresh CLI on another file from the same origin requested its two initial ranges and no extra splits. Both files matched byte for byte. This controlled case does not measure speedup on public networks.

## Published 0.4.0 Linux host

The [0.4.0 DEB](https://github.com/hassanraza-ai/drift-download-manager/releases/tag/v0.4.0) measured 5,235,014 bytes. The probe checks the observed SHA-256 before extracting it into a temporary directory. This is a reproducibility check and does not establish publisher identity. After a debug build, run `xvfb-run -a python3 browser/legacy_probe.py /path/to/drift_0.4.0_amd64.deb`. The Linux trial used Node to supply a simulated browser event to the current extension scripts. Native messages went to the published executable. The extension rejected an unsupported batch before sending links, negotiated the old ping, checked and reserved a loopback file, then submitted the final disposition. The old desktop published the expected bytes. On two consecutive opens the development CLI retained the job identifier, URL, name, destination, status and counters, plus a byte-identical backup of the old queue. A subsequent trial added a second file, killed 0.4.0 after four non-aligned prefixes were written and reopened its queue. The first attempt could not resume because the old active job had been persisted as queued. After import began recognizing legacy part manifests as interrupted work, the CLI reused 1,376,256 bytes from the four parts. The reused spans plus the new requests covered the 16 MiB + 13 byte file exactly once, and the resulting bytes matched the source. Real browser cancellation is a separate test.

## Size experiment and recovery timing

With `53cfc97`, setting Cargo release opt-level to z, thin LTO and one codegen unit produced a 25,529,816-byte desktop and a 4,507,520-byte host on Linux amd64. This missed the 15 MB target. The [size build](evidence/startup-size-53cfc97.csv) reached a warm median of 316.07 ms and p95 of 2,851.90 ms. A [repeat with the stripped executable](evidence/startup-stripped-828c3b2.csv) from `828c3b2` reached 389.77 ms and 885.36 ms respectively. Both runs used Xvfb.

In one 160 MiB loopback comparison at a simulated 100 Mbps with four connections, the small build reached 91.00 Mbps at 35.60% of one CPU core. The earlier stripped build reached 98.64 Mbps at 26.16%. A separate single-connection curl baseline reached 85.93 Mbps at 25.03%. These are different revisions on a shared host, so the measurements cannot isolate the effect of compiler options. The release settings retain standard speed optimization.

The HTTP scheduler now checks rates every 500 ms independently of persistence. An early checkpoint establishes the first restore point. Subsequent dirty bitmaps are due every two seconds. A separate timer covers stalled streams and explicit flushes still run on pause and completion. Payload synchronization still precedes bitmap publication.

A Linux debug run with `python3 tools/crash_probe.py --mib 256 --kills 5 --mbps 110 --seed 419` completed after five kills and a connection fault. The slowest recovery to first bytes was 0.824 s, within the two-second recovery target and above the separate 500 ms resume goal. SHA-256 was `d7e04a60d3e6f356976b97e95a6aac3f73116dab3e6c67e79aafa44e1e9edf26`. A simultaneous workspace test run contributed contention. The split feedback trial also passed after separating these timers.

## Desktop checksum recovery

The Linux accessibility probe entered a trusted SHA-256 in Add download. On a deliberately wrong response, the client read both digests from the selected row’s status details. The fixture confirmed the wrong bytes remained staged and no file appeared under the final name. Choosing Keep downloads retained the bytes. After explicit cancellation removed them, a corrected source passed verification on Resume / Retry. The trial then checked the final file contents.

The HTTP modification date trial checked the final published file in a range download, a plain single stream and fallback from a malformed range. All three retained a valid server timestamp on Linux. A separate test ignored invalid and conflicting dates.

## Disk warning on the Linux desktop

Run the accessibility probe with `--storage-restart` for a synthetic saved storage pause. In an isolated Xvfb session the accessibility client read the warning and the 30-second retry interval, verified that the job was paused without a published file and waited for automatic recovery. The notice disappeared and the 6 MiB payload matched. A separate CI step uses `--storage-volume` on a disposable, empty, privately mounted 32 MiB tmpfs to exercise a real write failure. The queue database remains on a separate volume.

## Failed queue commit after publication

After a debug build run `xvfb-run -a python3 tools/profile_probe.py`. A disposable SQLite trigger rejected the completed status after publication of the first file. The desktop kept the staging link and the second job remained queued. After removing the trigger, the desktop saved the first job, cleared its staging data and ran the second job. The loopback origin counted one request per file. Both matched their payloads and both completed statuses survived reopening. CI also tests the same scenario with the profile on a private 32 MiB volume.

## Hosted verification at `6daf1fe`

All six standard jobs in [run 52950605417](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52950605417) passed. The network benchmark and public manual crawl are separate, on-demand jobs. The [Ubuntu integration job](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52950605417/job/163939040993) confirmed the live low-space warning and recovery on a private 32 MiB download volume. A separate trial filled the profile drive after a job started. The first published file stayed intact across the failed database commit, the waiting job started after space was freed and the reopened profile showed both files completed.

The same job verified Firefox 161 cancellation after waiting for a terminal download error, the old Linux host and partial-queue upgrade, SSH key review and desktop checksum recovery. The [Linux release build](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52950605417/job/163939040468) measured 38,617,048 bytes for Drift, 6,154,760 bytes for the native host and 12,378,298 bytes for the DEB. The installer meets the size budget. The executable still exceeds it.

## Rechecking completed downloads

On a local Linux AT-SPI run the desktop checked a published file against its original SHA-256, reported a match, then detected replacement contents and displayed the newly calculated checksum. The final bytes were unchanged by the check. A separate regression test cancels a read, replaces the file while it is being read and checks rejection of hard-linked inputs. The reader checks handle identity, size and modification time. This does not lock out simultaneous writers.

## Desktop message inventory

The additional 31 entries per catalog cover common actions, history columns, dialog buttons, checksum results and disk warnings. The [source inventory](languages.md#find-labels-that-still-need-work) found three places where labels already in the catalogs bypassed translation. After those corrections it reported 74 distinct literal lookups and 203 direct-label candidates for review. Some catalog entries are used through dynamic keys such as job status. These counts exclude other UI surfaces.

## Live HLS recovery

On Linux, `python3 tools/media_probe.py` terminated the recording process while it waited for its second playlist, appended an incomplete tail and resumed through the CLI. The server saw each of twelve media segments exactly once. Both the uninterrupted and restarted captures decoded to 12.032 seconds of audio and video. The checkpoint records source and segment digests, byte count, SHA-256 of saved data, elapsed media time and next sequence. It excludes raw URLs and key material. This protects against accidental corruption. A matching playlist reference cannot establish whether a server silently replaced bytes at the same address. A missed window stops recovery and leaves the recording staged.

## Dynamic DASH recording

The Linux loopback test in `tools/media_probe.py` converts FFmpeg's generated static MPD into two overlapping dynamic timelines and a final static timeline. The video and audio have different timescales. Both the ordinary refresh and the forced shutdown with an uncommitted tail on each track produced 4.010 seconds of decodable video and audio. The server saw three manifest requests per run and each initialization and media file exactly once. This covers one period with finite SegmentTimeline entries. Clock-based availability, dynamic SegmentList, multi-period transitions and provider-specific live playback remain unverified or unsupported.

## Packaging recovery and duration verification

The Linux media probe used a test ffprobe executable to report 999 seconds for a four-second clip. Drift withheld the MP4 and retained both tracks. The initial retry failed because the queue blocks jobs that need repair. Missing tools and duration failures now enter Failed, while changed source files still require repair. After removing the manifest and restoring the real tool, a CLI retry made zero HTTP requests and the MP4 decoded. The local checksum record contains a digest of the capture settings and source link, without the raw URL. If FFmpeg is missing, the queue still shows Failed with an installation message. Standalone named tracks and a separate unmerged completion status are outstanding.

## External video helper

With FFmpeg and yt-dlp on PATH, `python3 tools/provider_probe.py` serves a generated one-second MP4 from 127.0.0.1 and exercises the Rust adapter. Linux trials with 2025.11.12 and 2026.12.12 completed the JSON preflight and matched the source SHA-256 without staging raw diagnostics or extracted metadata. This exercises the generic provider, not a remote site's availability. Metadata is bounded at 8 MiB. The helper has a two-hour transfer deadline and a 64 GiB size guard. Polling can overshoot the limit between samples. No helper is bundled or automatically updated.

## Hosted playback matrix

The [macOS](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53010198156/job/164137823586), [Windows](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53010198156/job/164137823879) and [Ubuntu](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53010198156/job/164137823832) media steps passed at 99e51b7. These jobs ran the generated static and live media, forced restarts, decoder checks and protection refusals. This run predates runtime output-duration validation and the external helper improvements.

## Site project controls and recovery

The TOML and JSON CLI fixtures produced identical versioned progress output for an existing project. Explicit start and resume checks run under the project lock. Most recent Linux AT-SPI checks used the three-step project window to save a paused seed, then opened a local test database with 21 simulated failures. The second page displayed the last address without the query or fragment, preserving all 21 failed rows. Folder and ZIP tests verified local departure warnings, escaped URLs and unchanged source WARC records. These tests use generated data. Larger public mirrors remain a separate release trial.

## Bounded mirror selection

A Linux test delayed the primary, served a malformed range from mirror 1 and a valid fast response from mirror 2. Drift saved the order 2, primary, 1, published the expected one MiB and preserved the order across a queue reopen. A pause during comparison retained no sample bytes. With disposable HTTPS certificates, `tools/login_probe.py` verified one primary request for a speed-selected mirror and five primary attempts before ordinary failover. Both jobs recovered the original one MiB with the custom header markers confined to the primary. These short loopback measurements do not predict Internet throughput.

## Opt-in HTTPS web controls

The [web preview](local-api.md#optional-web-controls) uses a separate, loopback-only TLS listener. Run `python3 tools/web_probe.py` after a debug build. Linux verified enrollment, owner-only Unix files, rejection of an unprotected TLS key, password and TOTP checks, rejection of reused codes across restart, request tokens, restricted operations, throttling and logout. A loopback transfer moved from paused to downloading, received bytes and paused again. The original API probe still passed. Unit tests cover expiry and three SHA-256 authenticator vectors. The hosted Ubuntu check adds Playwright sign-in, filtering and logout at two widths using an isolated self-signed test origin. Private tunnel interoperability, external review, production certificate deployment and non-Linux browser checks remain open.

## Proxy route and fault matrix

The Linux debug workspace passed 185 tests with four ignored. The CLI saved local PAC rules, resumed after the file was removed, used a direct host exception and refused unsupported policies and mixed manual settings. See [the PAC subset](logins.md#use-a-local-pac-file) for limits.

Each of the four transports exercised ten scenarios with both explicit proxy settings and a PAC policy. All 80 files matched the source bytes. The Rust test `proxy_faults_keep_byte_identity_with_manual_and_pac_routes` serves HTTP absolute requests and SOCKS5h domain requests directly from a synthetic server. The Linux keyring test `python3 tools/login_probe.py` adds HTTPS CONNECT and SOCKS4 tunnels to an isolated TLS origin, using a disposable certificate. The tunnel tests also verify SHA-256 and count connections. No mock proxy can forward to an arbitrary destination.

Scenarios include regular ranges, ignored ranges, malformed bounds, a reset after a partial response, HTTP 429 and 503, gzip on a range, short body, later range refusal and changed ETag. The no-range server can complete on the first request by returning the entire body. Production proxy interoperability and enterprise authentication remain separate checks.

[Hosted validation of the web preview](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53015219907) passed all scheduled jobs, including the Ubuntu Chromium session, native Windows and macOS checks, dependency review and Linux packaging. The later desktop translation change includes a Linux menu callback test in two languages and an expanded layout trial in all catalogs at both widths. These checks do not measure truncation or replace manual accessibility review.

## Interrupting a transfer at a specific operation

Run `cargo test --locked --features crash-tests --test cli crash_points -- --test-threads=1`. The opt-in debug build recognizes `DRIFT_FAULT=write:7:abort` for a CLI invoked with `--portable` as its first argument. In this example the process exits with status 86 after writing chunk seven and before recording that write. It skips Rust destructors. Only use disposable profiles. The regular debug binary and all release builds omit the injector. A normal Linux debug build passed the portable relocation test with the database stop variable set and contained no `DRIFT_FAULT` string.

The focused Linux tests recovered after 15 controlled exits. These cover the legacy backup and SQLite transaction, HTTP probe, initial range plan, adaptive split, payload writes, data sync, both sides of the bitmap rename, checksum, publication and directory sync. They include a replacement interrupted with two links to the new file. That trial first reproduced a failed resume. Drift now checks both file handles before removing an abandoned replacement link. An unrelated temporary file or a third hard link leaves the single-link safety check in place.

For repeated randomized trials, run `cargo build --locked --features crash-tests` followed by `python3 tools/checkpoint_probe.py`. Each trial creates a different payload, an existing destination and an isolated portable profile. It checks the original or published bytes before reopening the profile and verifies SHA-256 and the absence of duplicates after recovery. The reported time measures the first successful CLI list, including process startup. Run `cargo build --workspace --locked` afterward to restore the normal debug executable. Keep the separate process-kill trials for the large-file and recovery-time gates. These tests do not emulate storage write reordering during a power failure.


The randomized Linux trial completed all 2,000 interruptions with matching SHA-256 and no leftover partials or duplicate files. With two workers and generated files of 300,000 to 1,099,999 bytes, the first queue listing took 38 ms at p95 and 122 ms at most. This trial covers small transfers with the debug harness. The large-file kill tests use a separate process driver.

The three generated input checks in `tools/fixture_properties.sh` each completed 100,000 runs on Linux using seed 20261231 and a 4,096-byte limit, with the local example corpus and saved inputs. After an environment interruption, all three targets ran again to completion. The filename target took 494 seconds, native frames 47 seconds and media manifests 483 seconds. These are bounded runs without sanitizers.

## Local automation API

`python3 tools/api_probe.py` verified named queue, schedule and category edits against a fresh profile. A new binary download matched the category, started from its named queue and completed after a rate-limited response. Changing the host connection limit preserved the next hourly run. The service refused ambiguous or invalid edits, hidden folder input and deletion of referenced queues. The [local API guide](local-api.md#edit-routing-and-schedules) includes examples. Browser sessions retain the smaller dashboard action set.

## HTTP protocol negotiation

Run `python3 tools/login_probe.py` with Node and the isolated Linux keyring fixture. The temporary TLS origin served 5 MiB plus 39 bytes. The regular transfer negotiated HTTP/2 for the probe and both ranges. A protocol request for HTTP/1.1 retried the probe and both ranges on HTTP/1.1. Malformed ranges on HTTP/2 triggered one complete HTTP/1.1 download. Each output matched SHA-256 and the original bytes. HTTP 403 produced one HTTP/2 request and no file. The test also checked query redaction and the configured user agent. A production CDN and enterprise proxies still need testing.

The Linux debug workspace passed 188 tests with four ignored, plus strict Clippy and 2,048 generated inputs per fuzz target. The Windows GNU target passed cross-checking.

## Saving separate tracks

The Linux debug workspace passed 190 tests with four ignored, strict Clippy and the Windows GNU cross-check. The local media probe exercised `--keep-tracks` with a two-track DASH fixture. ffprobe identified only video in the MP4 and only audio in the M4A. An occupied video path retained its original bytes. Drift saved distinct public copies, retained the private inputs, then merged without a network request after the manifest was removed. The public copies survived. Unit tests cover the missing-helper decision, checksum restrictions and an edited public copy during a retry. This runner had both helpers installed.

## Category rules and desktop dependency audit

The Linux debug workspace passed 191 tests with four ignored and strict Clippy. The isolated CLI test routed an extensionless video with `--mime VIDEO/MP4` to a custom queue and folder, while audio used Main. The API probe created and removed a MIME-only rule and rejected an invalid wildcard. The 32 Node tests cover browser request compatibility, including hosts without MIME support. Older clients can omit both new optional fields.

The dependency job for `4aadbb1` [reported RUSTSEC-2026-0752](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53064860753/job/164318323637) for both versions of zbus. After updating the lockfile to 5.19.3 and 6.12.0, `tools/audit.sh` passed locally, including advisories, license checks, sources and unused dependencies.

## Chunked site assets

The Linux debug workspace passed 193 tests with six ignored, strict Clippy and Windows GNU cross-checking. Two of the ignored tests ran separately on Linux. Use `cargo test -p drift-grabber --locked binary_asset_above -- --ignored` for the 65 MiB plus 71 byte fixture. The repeat passed in 13.08 seconds at 21,784 KiB peak resident memory. Two URLs shared a single stored body. The test paused between URLs, reopened the project, verified the site, ZIP and WARC bytes and rejected a modified database chunk.

With at least 5 GiB free, run `cargo test -p drift-grabber --locked two_gib_asset -- --ignored`. A 2 GiB generated binary matched its stored digest and size after export in 150.68 seconds at 22,176 KiB peak resident memory. The memory figures use Linux child resource usage for the test binary alone. The larger trial omitted optional archives. Both use a synthetic transport and exercise staging, database storage and export. Public-host throughput remains unmeasured.

## History views and metadata

The Linux debug workspace passed 195 tests with six ignored. Strict Clippy and the Windows GNU cross-check passed. Headless tests switched between shared and custom layouts, sorted descriptions within site groups, restored the default order for invalid saved indices and hid user info and queries in site labels. The CLI test read back a description and both timestamps from a finished transfer after restarting, then rejected 257 characters. Existing profiles retain their shared layout. Old jobs have no invented timestamps.

### Linux tray and notification round trip

Run `/usr/bin/python3 -P tools/shell_probe.py` with PyGObject, Cargo and dbus-run-session installed. The probe starts a private session, registers a status notifier watcher and notification service, and exchanges messages with the actual platform crate. It does not post to the user's desktop or play audio.

Four local runs passed with two speed labels, a language switch and eight actions including limits and reset. The service checked the title, count, icon, empty body, action labels and sound hints of five notifications. A folder action was accepted for one successful file. Stale folder commands were ignored for failures and groups. Real notification hosts, sound policy and native Windows and macOS actions still require release checks.

## Linux release recovery at 4 GiB

The optimized Linux binary from `89e6e9f` passed the 1 MiB and 4 GiB cases in `tools/recovery_matrix.py`. The 1 MiB SHA-256 was `13f2e35ae72af37832120f6b0dec625b8f8ddaa427e5e2046be6e4592b42563f`. The 4 GiB run used eight connections, seed 227, an 80 Mbps simulated cap and 200 process kills. [All 200 restarts](evidence/recovery-4gib-89e6e9f.csv) received payload within two seconds of process start. The median was 0.154 s, p95 was 0.285 s and the maximum was 1.210 s. The final SHA-256 matched `42ce036ac2ccbbccdd2232d1fd41bb786a07fb8576f6082f9e7ebb9d14c91235`. This was a shared development machine with concurrent build activity. The separate 20 GiB debug result does not establish release performance.

## Linux release playback and startup

Run `python3 tools/media_probe.py --binary target/release/drift` with FFmpeg and ffprobe. The optimized Linux executable built at `89e6e9f` passed generated HLS, DASH, byte range, forced restart, separate track and offline retry cases. Six protected manifests stopped before key or payload requests in both preview and capture. A live fixture used three four-second MPEG-TS periods with repeated source timestamps and two discontinuities. Across five overlapping playlists the desktop fetched each of 12 segments once, produced 12.021 seconds of audio and video, and decoded 120 video frames with all adjacent timestamps 80–120 ms apart. This is a short synthetic run. Hardware playback, longer recordings and final Windows and macOS packages still require verification.

A separate run of `python3 tools/startup_probe.py` with the same binary measured [20 warm launches](evidence/startup-release-89e6e9f.csv) on Xvfb without a concurrent build or download test. The first warm-up took 645.24 ms. Subsequent launches took 245.64 ms at the median and 560.80 ms at p95, including polling and screenshot overhead. The 300 ms target was missed on some launches.

## Native capture latency

Run `xvfb-run -a python3 browser/native_probe.py --release --csv times.csv` after building the release desktop and native host. On Linux at `7fb1a45`, the [100 local origins](evidence/native-reserve-7fb1a45.csv) passed all handoffs, byte comparisons and final reservation checks. The cold check through reservation took 260 ms. All 99 warm trials finished that step in under 1.5 seconds. Median time was 54 ms, p95 was 195 ms and the maximum was 476 ms. This excludes the initial browser click and browser overhead. The hosted Chromium test separately times a click until the browser reports cancellation, which occurs after reservation.

## Desktop preferences

The January 2 Linux workspace run passed 240 Rust tests with 10 ignored. Strict Clippy and the Windows GNU cross-check passed. The CLI round-trip test exercised all 27 fields, an offline profile, edits forwarded to a running queue, validation failures and preservation of other preferences. A separate desktop test verified one-job proxy and login choices followed by an empty form.

Run the [isolated Linux AT-SPI trial](../tools/accessibility_probe.py) with `--settings`. It selected all 15 pages, saved one clipboard preference, cancelled another edit, verified the immediate profile-wide browser switch and reproduced a concurrent CLI change. The stale form refused to overwrite it. These controls were checked on a disposable display with a private session bus. The language test rendered all 15 pages at both 1366 × 768 and 925 × 560 across 31 catalogs plus expanded English. Rendering alone does not verify translations or clipping. Manual legibility review and native screen-reader trials remain open.

## Redirected range faults

Run `python3 tools/login_probe.py` after a debug build with a disposable GNOME keyring, D-Bus and OpenSSL. The fixture requires a generated bearer token on both endpoints of a same-origin 307 redirect. It changes the ETag and reverses the underlying bytes, ignores the second range, misstates the start, shortens the response or declares gzip on a requested range. Each fault ran directly and through authenticated HTTPS CONNECT. In all ten Linux trials the origin observed a probe, an If-Range request and exactly one unconditioned full download. Each file matched the expected 1 MiB, including the new content after the ETag change. Reopened jobs showed completion and single-stream mode. The fixture also checked that neither profile material nor proxy credentials appeared in CLI output or Drift storage.

## Text contrast

Run `cargo test --locked -p drift-ui contrast -- --nocapture` and `cargo test --locked --bin drift progress_label_stays_outside_the_accent_bar`. For dark, light, high contrast and both system preferences, the test checks each accent across text, muted labels, warnings, actions, selected rows and widget states. The 915 opaque color pairs measured at least 6.24 to 1 against the 4.5 to 1 target. Disabled controls, system dialogs and rendered antialiasing are outside this test.

A single percentage drawn over a partially filled progress bar could fall on a light accent or on a dark track. The table now reserves a separate label and the statistics view places the byte range and percentage above the bar. The layout test checks the painted bounds of the table label and bar in both reading directions, including empty, partial, nearly finished and complete transfers. The table uses integer arithmetic so a transfer one byte short of its total still reads 99%.

## History selection under load

The release `history_render_budget` test scrolls 10,000 jobs with zero, one and all jobs selected. The action bar now reuses visible indices and distinct statuses until the selection, queue snapshot, ordering or filter changes. Filtering hides jobs from actions without forgetting their selection. The regression test checks these invalidations, including an identical order with a changed status.

| Selection | Median layout before / after (ms) | p95 before / after (ms) |
|---|---|---|
| Empty | 0.51 / 0.45 | 1.06 / 2.05 |
| One | 1.12 / 0.52 | 2.96 / 0.88 |
| All | 1.98 / 0.45 | 4.77 / 0.74 |

These are individual runs on shared Linux hardware. Search with all rows selected took 2.06 ms after the change. Run `python3 tools/history_probe.py --select-all` to check Ctrl+A and observe scrolling on an isolated display. Pressing and releasing Ctrl in the same frame used to miss the shortcut. Dispatch now uses the key-down event's modifiers. The final build showed 74.59 distinct updates per second with all rows selected and 79.78 with none. Intervals reached 215.85 and 266.28 ms respectively, with p95 of 23.17 and 19.65 ms. Earlier runs were slower. Sustained 60 fps presentation still needs measurement on reference hardware.

## Recovery timing checkpoints

`python3 tools/crash_probe.py --binary target/release/drift --mib 96 --kills 5 --mbps 80 --seed 227 --trace-startup` enables `DRIFT_STARTUP_TIMING=1` for the child on each restart. The native matrix includes this for its 200 restarts. The CLI writes fixed phase names and microsecond timings to standard error. The probe keeps the first occurrence of each marker. Its optional process entry estimate compares wall clocks. The worker phases use elapsed time since entry, and the external measurement from launch to first payload stays monotonic. The standard matrix records digest verification separately from the two-second timing threshold.

On Linux, all five restarts reported 15 markers and the 96 MiB output matched its SHA-256. The slowest restart reached queue start at 0.004 s, candidate selection at 0.808 s, the first request at 0.814 s and data at 0.930 s. The source injects a disconnection and the queue preserves retry deadlines. The Windows cause remains unconfirmed.

## Native recovery and browser confirmation

At `898e70b`, each native release binary matched all three SHA-256 digests at 1 MiB, 4 GiB and 20 GiB. The 4 GiB fixture ran with 200 process terminations per OS. The earlier Windows outliers did not recur in this trial. The trace alone does not establish their cause.

| Hosted system | Restarts within 2 s | p95 | Slowest |
|---|---:|---:|---:|
| [Windows](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53236309883/job/164861020402) | 200 | 0.250 s | 1.250 s |
| [Ubuntu](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53236309883/job/164861020721) | 200 | 0.121 s | 0.918 s |
| [macOS](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53236309883/job/164861021258) | 200 | 0.567 s | 1.204 s |

[Chromium and Firefox on Ubuntu](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53236308924/job/164861013284) passed automatic capture and completed-history review. Chromium saved 100 files from 100 loopback origins with no pending reservations. Click to cancellation took 0.328 s cold. The 99 warm timings had a 0.124 s median, 0.150 s p95 and 0.235 s maximum. The confirmation test verified both a retained browser download and an approved takeover against the original bytes. These origins are local fixtures. The representative site corpus remains outstanding.

## Concurrent downloads and rate limits

Section 4.5 allows 1–50 active jobs. Fresh profiles start at five. Existing profiles retain their saved value. Named queues use the same range under the global job budget. Tests round-trip 50 and reject zero and 51 in the CLI and authenticated API. The default connection limits remain 16 globally and eight per host.

Run `python3 tools/soak_probe.py --jobs 10 --seconds 10` on Linux after building the release binary. A barrier waits for all ten jobs to request a probe byte. Each asks for four ranges from the same host. The global budget is 64 so the host's limit of 32 is the constraint. The release trial saw ten active jobs with 32 simultaneous ranges at the start and end of the hold and a peak of 32 through completion. Each 128 MiB file passed SHA-256 comparison.

Run `python3 tools/rate_probe.py --binary target/release/drift` to time the foreground process on a generated loopback source. The release build measured 98.7 KiB/s with a per-job limit of 100, 1,000.4 with a host limit of 1,024, 10,103.0 with a global limit of 10,240 and 2,019.4 with a scheduled limit of 2,048. All four measurements were within 2.4% of the configured rate. A separate 96 MiB transfer reached 32 parallel requests.

The manual benchmark workflow installs aria2 and compares the same generated payload with curl and `aria2c -x16` in each isolated traffic profile. The local unshaped 512 MiB check verified matching digests across clients. Use the hosted network profiles for throughput comparisons.

### Desktop language and view overrides

The CLI now round-trips 31 local settings. `drift settings choices` lists the built-in language codes, shortcut defaults, view names and column order. Both standalone and forwarded edits use the desktop shortcut parser. Invalid language codes, duplicate or reserved keys, unknown commands, unknown view fields, invalid column permutations and sorting by a hidden column reject the complete patch. Existing layouts and key bindings survive partial changes. The engine and browser host remain independent of the UI library.

The isolated Linux `--settings` accessibility trial switched a running desktop to French, found the Site column and localized shortcut hint, pressed Ctrl+Shift+D and located the French download link entry. The same trial checked all 15 settings pages, save, cancellation and a conflict with a CLI change.

### Localized desktop values

The desktop applies [language-specific conventions](languages.md#dates-and-numbers) to time, counts, sizes, rates and percentages. The generator reads the desktop language registry and records the ICU version. Run `cargo test --locked -p drift-ui registered_locales` for the registry and formatting examples. Run `cargo test --locked -p drift --bin drift progress_label_stays` for five progress states in 32 language settings and both layout directions. All 320 checks kept the label separate from the progress fill. These automated checks cannot establish translation quality or mixed-script legibility.

### Connection limits and throughput on a shaped link

The [hosted Linux link trial](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53266123760/job/164955894608) passed gate 8. On a 1 Gbps link all ten jobs ran concurrently at the 32-range host cap. All ten files verified, and a separate single download reached 32 concurrent ranges.

The job failed its separate speed thresholds. For the same 512 MiB file, curl reached 949.7 Mbps, aria2c with 16 connections reached 718.3 and Drift with 8 and 32 connections reached 881.1 and 881.2 respectively. The eight-connection goal is 900. At 100 Mbps with 40 ms RTT and 0.5% loss, seven connections on a CUBIC sender reached 40.0 Mbps, below 85. Even 32 reached only 73.6 (aria2c reached 74.3). With BBR on the fixture server, one connection reached 90.2 and seven reached 88.2. The client cannot select a remote server’s congestion control. File hashes matched across clients for each profile.

### Shared desktop settings validation

The desktop and CLI now use one language registry and one keyboard binding parser in `drift-core`. The dependency checker previously rejected a direct CLI dependency on the UI. Run `python3 tools/dependencies.py` to verify the workspace rules, `cargo test --locked -p drift-ui` to compare all key aliases and default actions with the desktop backend, and `cargo test --locked --test cli settings_patch` for standalone and connected edits. The initial round trip compares the resolved directories because macOS and Windows can spell the temporary directory differently after saving. Subsequent reads must reproduce every saved field exactly.

### Checkpoint overlap and timing

For segmented HTTP jobs up to 128 GiB, the engine can keep receiving data during periodic disk syncs. At most one writer per job holds a snapshot of previously completed blocks, limited to 256 KiB. It syncs the payload before replacing the recovery bitmap. A pause, error or final flush waits for that writer. Larger maps and imported data keep synchronous checkpoints.

Run `cargo test --locked -p drift-store sink::` for the ordering and disk error cases. All four CLI crash tests passed with `cargo test --locked --features crash-tests --test cli crash_points -- --test-threads=1`. In three local 512 MiB trials at a simulated 1 Gbps, rates ranged from 826–961 Mbps before and 781–843 Mbps after, with other build work running. The comparison did not establish a speed improvement. The hosted link trial now records the timestamps of the probe, allocation, last payload write and final sync using `--trace-startup`. The speed threshold still counts the entire process.

## Packaged playback and longer live capture

Run `python3 tools/media_probe.py --binary target/release/drift --reset-seconds 120` for the longer fixture. A local optimized Linux run verified 59 overlapping playlists, all 120 distinct segment requests in order, and all 1,200 video frames at 10 fps across 29 timestamp resets. The exported audio and video decoded through 120.021 seconds. The fixture advances two seconds of media at each playlist refresh, so this measures media duration rather than wall time. All six protected examples stopped before requesting keys or segments.

The test workflow accepts `playback=true` alone or with `recovery=true` to share one release build per operating system. The fixture runs after a byte comparison with the executable installed from the MSI, copied from a read-only DMG or extracted from the DEB. Windows removes the MSI in a cleanup block. macOS copies into a disposable directory and unmounts the disk before testing. Linux extracts without installing. These checks use development packages and do not establish signing or store approval.
