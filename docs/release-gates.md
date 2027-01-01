# Release gate checklist

See the [feature inventory](parity-checklist.md) for individual features. This checklist follows [section 20 of the plan](idm-parity-plan.md#20-acceptance-test-catalog-release-gate). **Release remains blocked.** Each row records the strongest evidence available and the follow-up it still needs. A fixture pass applies to the specific scenario and platform exercised. Final sign-off also needs the supported system and connection matrix in the plan. See the [verification records](implementation-status.md) for commands, versions, exceptions and raw measurements.

## Engine

| Gate | Evidence | Outstanding |
|---|---|---|
| 1. File identity | A 1 MiB mirror fixture and 4 and 20 GiB Linux process tests verified completed bytes. | Repeat all sizes on release builds across platforms. |
| 2. Recovery within two seconds | The 12 and 20 GiB Linux repeats passed 200 kills each with worst times of 0.530 s and 0.448 s. Earlier trials exceeded two seconds. | Repeat on Windows and macOS. |
| 3. Ignored ranges | Both an initial 200 and a later rejected range produce identical bytes. The desktop and CLI report a single stream. A restart test checks the saved notice. | Verify the notice while resuming on each desktop. |
| 4. Changed ETag | The change between probe and range triggers one full retry. A separate case replaces the file while paused. | Include redirects and authenticated origins in the matrix. |
| 5. Invalid ranges | Wrong bounds, short EOF and compressed ranges exercise fallback and byte comparison. A TLS fixture covers HTTP/2 negotiation and HTTP/1.1 recovery. | Repeat with production proxies and authenticated redirects. |
| 6. Authentication | Basic, Digest, bearer and cookie profiles use the [system keyring](logins.md). A Linux fixture exercises 407 and a proxy-specific Basic login. | Live Windows NTLM and Negotiate domain trials and the wider keyring matrix. |
| 7. Proxies | 110 byte-identity cases cover HTTP, SOCKS5h, HTTPS CONNECT, SOCKS4 and SOCKS4a with manual and [local PAC](logins.md#use-a-local-pac-file) routes, plus manual SOCKS5 with local lookup. Separate fixtures cover proxy exceptions. | Real proxy appliances, authenticated fault cases and wider PAC compatibility. |
| 8. Connection caps | The rate probe observed 32 simultaneous requests. A test shares host and global permits across ten jobs. | Sustained 1 Gbps trial with contention. |
| 9. Bandwidth | Job, host and global repeats met the tolerance. Earlier trials missed it. | Repeat on controlled hardware, including scheduled rates. |
| 10. Full disk | [Hosted Linux trials](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52950605417/job/163939040993) verified the live desktop warning, automatic recovery and a separate full profile volume during publication. Manually paused jobs stayed paused in the engine trial. | Repeat on Windows and macOS, including storage quotas, physical exFAT and network volumes. |
| 11. Mirror | After five primary failures, a killed CLI resumed the waiting mirror without contacting the primary again and verified the 1 MiB SHA-256. | Linux TLS trials passed with both speed comparison and five-attempt failover. Repeat on the full OS matrix. |
| 12. Checksum | A Linux AT-SPI trial read both digests, retained the mismatched partial, confirmed discard, then retried and verified the corrected file. | Repeat on Windows and macOS with screen readers. |
| 13. Reboot and upgrade | The published Linux 0.4.0 desktop was killed mid-transfer. A development CLI imported four parts, resumed and verified the result. The portable updater has a separate trial. [macOS portable import crash recovery](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53067011407/job/164325369679) passed with the canonical temporary directory. | Real OS reboot, same test through the platform updaters and more packaged versions. |
| 14. Remote protocols | Linux resumed five local [file protocol fixtures](remote-files.md) at checkpoint offsets and verified SHA-256. Passive FTP, FTPES and FTPS also resumed through a local HTTP CONNECT relay, with direct exceptions checked separately. Separate Linux tests covered FTP directory listings and pinned SFTP password authentication. | Verify hosted Windows and macOS runs and trusted encrypted FTP on Windows. |

## Browser and media

| Gate | Evidence | Outstanding |
|---|---|---|
| 15. Capture rate | 1,000 simulated races check a single final disposition. [100/100 Chromium handoffs](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52906643021/job/163793927929) from a single loopback origin preserved all bytes with no pending reservations. A separate Linux native host run saved 100 distinct payloads from 100 loopback origins across five server behaviors, including unsupported HEAD and missing lengths. | Obtain the representative 100-site corpus, measure at least 98 successes and audit orphan reservations. |
| 16. Browser matrix | Chromium exercised desktop cold launch, cancellation, the native host and popup. [Firefox 161 on Ubuntu](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52948837071/job/163933097480) reported cancellation and left no duplicate file after a cold launch. Two simulated WebExtension environments exercise cancellation and private-mode skip. | Repeat across sites and operating systems, including stable Chrome, Edge and Brave. |
| 17. HLS | A generated AES-128 VOD playlist with four byte ranges and a discontinuity decoded with sound and video tracks. | [Hosted Windows, Ubuntu and macOS playback steps passed](implementation-status.md#hosted-playback-matrix). Repeat for release binaries. |
| 18. DASH | Separate tracks using SegmentTemplate and SegmentTimeline decoded after static capture, dynamic refresh and a forced restart. Separate MP4 and M4A outputs also passed an offline merge test. A Linux SegmentBase trial matched all 13 expected ranges and decoded both tracks (4.032 s). | [Hosted Windows, Ubuntu and macOS playback steps passed](implementation-status.md#hosted-playback-matrix). Repeat for release binaries. |
| 19. Protected streams | Preview and capture refused six synthetic cases including Widevine, PlayReady, default_KID, SAMPLE-AES, session keys and FairPlay after just one manifest request each. | Repeat protection checks with the final packaged builds. |
| 20. Live capture | Duration, early finish, a 26 KiB payload cap and five overlapping windows produced playable files. All 12 sliding-window segments arrived in order without duplicates, including after a process kill and a simulated torn write. | Longer recordings, discontinuities across window changes and release binaries. |
| 21. Link filtering | Tests exercise domains, extensions, URL parameters, credentials, fragments and duplicate links. | Repeat with real pages in each browser. |
| 22. Upgrade | The current extension scripts left private and unspecified privacy events alone and handed off an explicitly normal download to the published Linux 0.4.0 host. The new build imported and reopened its queue. | Repeat in actual browser installations and on other supported platforms. |

## Offline sites

| Gate | Evidence | Outstanding |
|---|---|---|
| 23. Ten documentation sites | [10/10 bounded samples](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/52906299466) passed offline navigation and stylesheet checks after earlier 8/10 and 9/10 trials. | Verify full copies with permission, beyond the 20-entry sample cap. |
| 24. Network restrictions | Address tests reject local, link-local, private and transition addresses. The resolver refuses mixed results and uses the initially validated answers for repeat lookups. Scoped redirect tests include robots rules. | Repeat with an isolated DNS server and real connection changes. |
| 25. Interrupted crawl | A real process kill during a synthetic fetch preserved the committed page and hash. The interrupted fetch restarted exactly once. | A live Rust manual restart preserved the index timestamp and hash. Repeat on additional platforms. |
| 26. Output paths | A nested site and ZIP resolved relative references after resuming, with distinct query variants, local warnings, blocked directory links and a case-conflict fallback. Linux site and ZIP exports verified distinct bytes for twelve names including equivalent Unicode spellings, case variants, query variants, reserved names and a 7,800-character path. A separate test rejected a symlinked site folder. | Repeat on Windows and macOS. |

## Desktop and release

| Gate | Evidence | Outstanding |
|---|---|---|
| 27. Install and uninstall | Hosted MSI installation and removal, [disposable Unix browser registration and removal](browser.md#connect-a-browser), Ubuntu DEB smoke test, DMG verification and portable relocation tests. | Clean Windows 11, Ubuntu 24.04 and macOS 15 installation, removal and write audit. |
| 28. Updates | A disposable [Linux portable update](updates.md) preserved queue and settings, rejected tampering and rolled back. A [Windows MSI trial](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53140270998/job/164556223416) retained a paused job and speed limit, refused downgrade, then checked the native host and uninstall. Both packages contained the same development binary. The [unsigned Windows updater](https://github.com/hassanraza-ai/drift-download-manager/actions/runs/53140590416/job/164557220144) stopped before contacting a feed. | Real previous-version upgrades, publisher signing and platform updaters. |
| 29. Scheduling | A [suspended Linux desktop](../tools/schedule_probe.py) coalesced two missed intervals, ran one late job and skipped an expired job. Restarting kept the decisions. Simulated clock rewind and all 60 minute offsets across both New York DST transitions passed. | Actual system sleep and wake on each operating system. |
| 30. History | Hosted 10,000-row CPU layout and search timings met the targets. | GPU frame presentation and scroll measurements. |
| 31. Screen readers | A Linux AT-SPI client located named fields, started a loopback transfer, read its status, paused it and confirmed removal. [Orca 48.1](implementation-status.md#orca-speech-and-keyboard-focus) generated English names, roles and states. Forward and reverse tab order passed in the add dialog. | Manual checks with Orca, NVDA and VoiceOver, including spoken output and focus order. |
| 32. Languages | 31 draft catalogs of 357 messages and expanded English render at two widths. The trial includes all 16 history columns, statistics, recording settings, setup, scheduling, finish actions, proxy and transfer settings and the site wizard. | Measure the 95% target including dynamic labels and errors. Review translations, truncation, RTL and mixed-script input. |

## Beyond the acceptance catalog

Track the remaining phase requirements separately. These include settings coverage, sustained performance and fuzz testing, design and accessibility review, independent security and legal reviews, a two-week beta with 200–500 participants, crash and severity thresholds, store approvals, signed releases and staged rollout. The [support runbook](runbook.md) describes triage. No release or store submission has been made from this branch.
