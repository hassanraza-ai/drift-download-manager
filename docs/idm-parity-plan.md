# Drift → IDM Parity: Engineering, Product, and Launch Plan

**Status:** Draft v1 · **Date:** 2026-12-10 · **Baseline:** Drift 0.4.0 (`0ba9a07`)

## Active assignments

**Use [parity/engine](https://github.com/hassanraza-ai/drift-download-manager/tree/parity/engine) for the current implementation.** The original 0.4 comparison below is historical. Look in [section 3](#3-competitive-baseline-what-idm-actually-does) for the **Work** column on all 84 features. [Feature verification](parity-checklist.md) lists the evidence and remaining gaps. [Release gates](release-gates.md) tracks the separate acceptance tests.

| Scope | Owner | Work in progress | Files or checks in use |
|---|---|---|---|
| Section 14.6 | Codex (parity/engine) | Diagnose throughput below the 900 Mbps LAN target | `crates/drift-engine`, `tools/link_probe.py` |
| B1 | Codex (parity/engine) | Test Firefox handoff on disposable Windows and macOS runners | `browser/firefox_probe.py`, `browser/capture_probe.py`, `.github/workflows/tests.yml` |
| Gate 17 | Codex (parity/engine) | Verify optimized HLS output on three operating systems | `tools/media_probe.py`, `.github/workflows/tests.yml` |
| Gate 18 | Codex (parity/engine) | Check optimized DASH playback and recovery | `tools/media_probe.py`, `.github/workflows/tests.yml` |
| Gate 19 | Codex (parity/engine) | Check protected fixture refusal in release builds | `tools/media_probe.py`, `.github/workflows/tests.yml` |
| Gate 20 | Codex (parity/engine) | Test rolling HLS with repeated timestamp resets over two minutes | `tools/media_probe.py`, `.github/workflows/tests.yml` |
| Gate 27 | Codex (parity/engine) | Check playback from the installed MSI, copied DMG app and extracted DEB | `packaging/windows.py`, `.github/workflows/tests.yml` |

### Coordinating changes

Check the latest branch before claiming work. Add a row above with your name, branch, scope and touched files. Mark the feature **Claimed** in section 3. For a release gate use its number. Use the numbered subsection for work outside the matrix, such as **Section 3.7** for shared settings. Keep the claim as narrow as possible. When finished, remove the assignment, update the Work cell and record the check or outstanding gap in the linked evidence. Run `python3 tools/parity_coverage.py` before pushing.

- **Done** means the feature target has an implementation and a focused passing check. Platform coverage and release approval may still be outstanding.
- **Claimed** means the named owner is working on the scope above. Coordinate before editing those files.
- **Partial** and **Open** are available. Partial work already has an implementation to build on. Read the evidence first.
- **External** needs a publisher, reviewer or other outside action. **Deferred** is outside the 1.0 scope.

---

## 1. Executive summary

Drift today is a credible v0.4 core: a Rust/egui desktop app that performs
segmented HTTP/HTTPS downloads (up to 8 connections, 2 MiB minimum segments),
resumes from validated byte ranges, persists a JSON queue, captures browser
downloads through a Chrome/Firefox extension plus a Linux native-messaging host,
and delegates video extraction to `yt-dlp`.

Internet Download Manager (IDM) is not one feature; it is roughly **seven
products sharing one database and one UI**:

1. A hardened multi-connection transfer engine.
2. A browser takeover layer with media sniffing.
3. A media/streaming extractor (HLS, DASH, progressive).
4. A recursive site grabber with offline rewriting.
5. A scheduler/queue/category automation system.
6. A site-credential and proxy/network manager.
7. A polished Windows desktop shell (tray, shell menus, notifications,
   installer, updater, ~50 languages).

IDM's moat is not any single algorithm. It is **breadth plus reliability on
hostile real-world servers** (expired signed URLs, ranges that lie, flaky
connections, captive portals, antivirus interference) and **zero-friction
browser capture**. A competitor wins by matching that breadth, then beating IDM
on the axes IDM ignores: Linux/macOS, price, privacy, open API, modern UI, and
maintainability.

**This plan targets full functional parity in ~52 weeks with 4 engineers**,
delivered in six phases, on a re-architected engine (Tokio + SQLite +
sparse-file resume). It explicitly excludes DRM circumvention and treats
YouTube support as an optional, user-installed sidecar because of legal risk.

### Decisions up front (recommended, with alternatives noted)

| Decision | Recommendation | Why | Alternative considered |
|---|---|---|---|
| Language | Stay Rust | Existing code, memory safety, single binary, strong async ecosystem | C++/Qt (IDM-like), .NET/Avalonia |
| Engine | Tokio + `hyper`/`reqwest` + `rustls`; replace `ureq` | Connection pooling, HTTP/2, proxies, cancellation, timeouts, per-host limits | Keep blocking `ureq` (caps throughput and feature ceiling) |
| Resume format | One preallocated sparse file + sidecar range bitmap | No assembly copy, instant resume, crash-consistent | Current per-part files + concatenate (2× disk I/O) |
| Metadata | SQLite (WAL) + per-job sidecar manifest | Queryable history, crash safety, 10k+ rows | Single `queue.json` (rewrites whole state) |
| Process model | One GUI process + tray; engine as a library; optional headless daemon | Ships fastest; daemon can be split later without redesign | Full client/server now (premature) |
| UI | Keep egui through 1.0; revisit after parity | Fast iteration, cross-platform, already working | Rewrite in Qt/Tauri immediately (18+ weeks lost) |
| Platforms | Linux first (current), Windows at 1.0, macOS post-1.0 | IDM parity requires Windows; Linux is the wedge | Windows-only (abandons existing users) |
| License | Keep core 0BSD; optional proprietary extras | Trust, distribution, community plugins | Closed source from day one |
| Monetization | Free core + paid "Pro" (scheduler, grabber, support) or $14.95 lifetime | Undercuts IDM's $11.95–$30 while funding maintenance | Pure donation (unsustainable) |

### Definition of done for "IDM parity"

A feature is at parity only when it passes its acceptance tests on **Windows 11
and Ubuntu 24.04**, through **Chrome, Edge, and Firefox**, across **direct,
HTTP-proxy, and SOCKS5** connections, and survives a **`kill -9` at any point**
with a byte-identical resumed file. Feature presence without those proofs is
tracked as "partial," not "done."

---

## 2. Scope and non-goals

### In scope (parity)

- HTTP/1.1, HTTP/2, HTTPS (TLS 1.2/1.3), FTP, FTPS, SFTP, WebDAV.
- Segmented downloads with **dynamic segmentation**, 1–32 connections per file,
  global and per-host connection caps.
- Crash-safe resume with strong validator checks; graceful restart when the
  server lies about ranges.
- Proxies (HTTP, HTTPS CONNECT, SOCKS4/4a/5), proxy auth, PAC (best effort),
  no-proxy lists.
- Auth: Basic, Digest, NTLM, Negotiate/Kerberos (Windows), bearer tokens,
  client certificates, form-login cookie import.
- Cookies, custom headers, Referer, User-Agent, per-site login profiles.
- Multiple mirrors per file, automatic failover, speed-based mirror selection.
- Batch downloads with wildcards and numeric/alphabetic ranges.
- Multiple queues, categories, priorities, per-queue concurrency and folders.
- Scheduler with one-shot and recurring rules, completion actions.
- Bandwidth limiting (global, per-job, time-of-day profiles).
- Browser takeover (downloads + media) and "download all links."
- Media grabber: progressive, HLS, DASH; separate audio/video muxing.
- Site grabber with filters, depth, rewriting for offline browsing.
- Import/export (URL lists, JSON, CSV, HTML; best-effort IDM list import).
- Tray, notifications, sounds, shell context menus, clipboard monitoring.
- Checksum verification, antivirus hook, post-download actions.
- CLI, deep links, local JSON API, remote web UI (differentiator).
- Installer, code signing, auto-update, crash reporting opt-in.
- Localization (30+ languages at 1.0), dark/light themes, accessibility.

### Out of scope (explicit)

- **DRM circumvention** (Widevine, PlayReady, FairPlay). Detect and refuse with
  a clear message. This is a legal and reputational line, not a technical one.
- Bundling `yt-dlp` or `ffmpeg` in the default installer (optional sidecars,
  user-installed or clearly licensed LGPL builds).
- BitTorrent in 1.0 (post-1.0 differentiator; FDM/Motrix own that space).
- Mobile apps in 1.0 (a PWA remote UI is cheaper and sufficient).
- Cloud transcoding, media library, or player functionality.

### Assumptions

- Team: 4 engineers (2 engine/platform, 1 frontend/UX, 1 integrations/QA),
  1 part-time designer, 1 part-time PM/support. Adjust linearly.
- Budget: see §13. Timeline assumes no hiring lag and one major OS rework.
- Existing Drift users must not lose queues on upgrade (migration required).

---

## 3. Competitive baseline: what IDM actually does

This is the checklist the rest of the plan implements. "Drift today" reflects
the 0.4.0 code as read.

### 3.1 Transfer engine

| # | Capability | IDM behavior | Drift 0.4 | Target | Work |
|---|---|---|---|---|---|
| E1 | Segmented download | Splits into parts, default 8, configurable 1–32 | ✅ up to 8, fixed at start | 1–32, configurable | Done |
| E2 | Dynamic segmentation | Splits busy parts mid-transfer to add connections | ❌ | Split/merge at runtime | Done |
| E3 | Resume | Resume after pause/reboot/crash from temp data | ✅ validated ranges | ✅ + sparse file, crash-safe | Done |
| E4 | Resume when server ignores Range | Restarts cleanly, warns | Partial (RangeMismatch → fail) | Auto-restart with preserved metadata | Done |
| E5 | Resume when file changed | Detects via ETag/Last-Modified/size | ✅ strong validators | ✅ + weak validator policy | Done |
| E6 | Retry/backoff | Retries transient failures | ❌ single attempt | Classified retries, jitter, cap | Done |
| E7 | Timeouts | Connect/read timeouts, configurable | ✅ fixed 10 s | Configurable + stall detection | Done |
| E8 | HTTP/2 | Not used (HTTP/1.1) | ❌ | ✅ with fallback | Done |
| E9 | Connection reuse | Keeps connections alive per host | Per-request agent | ✅ pooled, per-host caps | Done |
| E10 | Proxy support | HTTP/FTP/SOCKS, auth, exceptions | ❌ | ✅ all schemes | Done |
| E11 | Auth | Basic/Digest/NTLM/Kerberos, site logins | URL userinfo only | ✅ + OS keychain | Done |
| E12 | Cookies/headers | Cookie import, Referer, UA, custom | ❌ (browser path only) | ✅ per job/profile | Done |
| E13 | Mirrors | Multiple URLs per file | ❌ | ✅ probe + failover | Done |
| E14 | Checksum | Size/integrity checks | ❌ | MD5/SHA-1/SHA-256/CRC32 | Done |
| E15 | Disk safety | Temp folder, atomic publish | ✅ hard-link publish | ✅ + fsync, preallocate, disk-full handling | Done |
| E16 | Bandwidth limit | Global + per download | ❌ | ✅ + schedules | Done |
| E17 | File collision | Rename/number/overwrite/skip policies | ✅ numbered suffix | ✅ full policy set | Done |
| E18 | Redirects | Follows, preserves headers safely | ✅ limited | ✅ policy + cross-origin header stripping | Done |
| E19 | IPv6 / Happy Eyeballs | OS default | OS default | ✅ explicit | Done |
| E20 | Torrent | ❌ (IDM has none) | ❌ | Post-1.0 optional | Deferred |

### 3.2 Protocols and media

| # | Capability | IDM behavior | Drift 0.4 | Target | Work |
|---|---|---|---|---|---|
| M1 | HTTP/HTTPS | ✅ | ✅ | ✅ | Done |
| M2 | FTP/FTPS | ✅ passive/active, resume | ❌ | ✅ | Done |
| M3 | SFTP | ❌ (some builds via plugin) | ❌ | ✅ differentiator | Done |
| M4 | WebDAV | ❌ | ❌ | ✅ differentiator | Done |
| M5 | Progressive video | Sniffs MP4/WebM/FLV | Via yt-dlp only | ✅ direct | Done |
| M6 | HLS (m3u8) | ✅ | ❌ | ✅ VOD + live capture | Done |
| M7 | DASH (MPD) | ✅ | ❌ | ✅ | Done |
| M8 | Separate A/V mux | ✅ | ❌ | ✅ ffmpeg optional | Done |
| M9 | Quality/resolution picker | ✅ media panel | ❌ | ✅ | Done |
| M10 | Subtitles/thumbnails | Partial | ❌ | ✅ optional | Done |
| M11 | YouTube and similar | Removed/unreliable | ✅ via yt-dlp | Optional sidecar, clear legal notice | Partial |
| M12 | Live stream record | Partial | ❌ | ✅ with duration cap | Done |
| M13 | DRM content | Refuses/fails | ❌ | Detect and refuse explicitly | Done |

### 3.3 Browser integration

| # | Capability | IDM behavior | Drift 0.4 | Target | Work |
|---|---|---|---|---|---|
| B1 | Take over browser downloads | ✅ all major browsers | ✅ Chrome/Firefox (Linux) | ✅ Chrome/Edge/Brave/Opera/Firefox, Win/mac/Linux | Claimed |
| B2 | "Download with..." context menu | ✅ | Partial (YouTube button) | ✅ links, media, page | Done |
| B3 | Media panel / floating button | ✅ | ❌ | ✅ overlay + popup list | Done |
| B4 | Download all links | ✅ filtered dialog | ❌ | ✅ | Done |
| B5 | Capture exclusions | Site/type/size lists | ❌ | ✅ | Done |
| B6 | Pass cookies/referer/UA | ✅ | Headers passed | ✅ + encrypted storage | Partial |
| B7 | Private/incognito behavior | Configurable | Skipped | Configurable | Done |
| B8 | Extension auto-update | Via store | Manual sideload | Store + signed self-update | External |
| B9 | Native host install | Silent | DEB only | Per-user installer, all OSes | Done |
| B10 | Browser download history import | Partial | ❌ | ✅ (Chrome/Firefox APIs) | Done |

### 3.4 Queue, automation, and organization

| # | Capability | IDM behavior | Drift 0.4 | Target | Work |
|---|---|---|---|---|---|
| Q1 | Multiple queues | ✅ | ❌ single list | ✅ | Done |
| Q2 | Categories by file type | ✅ auto-folder | ❌ | ✅ rules engine | Done |
| Q3 | Per-queue concurrency/folder | ✅ | Global only | ✅ | Done |
| Q4 | Priorities | ✅ | ❌ | ✅ + fairness | Done |
| Q5 | Scheduler | ✅ time/queue/action | ❌ | ✅ recurring + completion actions | Done |
| Q6 | Start/stop all | ✅ | Per item | ✅ | Done |
| Q7 | Batch/wildcards | ✅ `*` + numeric ranges | ❌ | ✅ + preview/probe | Done |
| Q8 | Import/export | ✅ text/HTML | ❌ | ✅ JSON/CSV/HTML/text | Done |
| Q9 | Clipboard monitoring | ✅ prompt | ✅ prompt | ✅ patterns + rules | Done |
| Q10 | "Start on startup" | ✅ | ❌ | ✅ | Done |
| Q11 | Exit/hibernate/shutdown when done | ✅ | ❌ | ✅ | Done |
| Q12 | Run program after download | ✅ | ❌ | ✅ sandboxed | Done |
| Q13 | History/search/filter | ✅ | Filter only | ✅ full-text + filters | Done |
| Q14 | Statistics | ✅ per site/type | ❌ | ✅ dashboard | Done |
| Q15 | Persistent retry across restarts | ✅ | ❌ | ✅ | Done |

### 3.5 Site grabber

| # | Capability | IDM behavior | Drift 0.4 | Target | Work |
|---|---|---|---|---|---|
| G1 | Recursive crawl | ✅ levels, max pages | ❌ | ✅ BFS with frontier | Done |
| G2 | URL/type/size filters | ✅ | ❌ | ✅ regex + MIME | Done |
| G3 | Same-site restriction | ✅ | ❌ | ✅ host/domain/path | Done |
| G4 | robots.txt | Optional | ❌ | ✅ default respect | Done |
| G5 | Offline rewriting | ✅ HTML/CSS links | ❌ | ✅ + srcset, CSS `url()` | Done |
| G6 | Project resume | ✅ | ❌ | ✅ SQLite frontier | Done |
| G7 | Auth/cookies for crawl | ✅ | ❌ | ✅ | Done |
| G8 | Politeness/delay/concurrency | Partial | ❌ | ✅ per-host token bucket | Done |
| G9 | Asset dedupe/hashing | Partial | ❌ | ✅ content hash | Done |
| G10 | WARC export | ❌ | ❌ | ✅ differentiator | Done |

### 3.6 UI, platform, and operations

| # | Capability | IDM behavior | Drift 0.4 | Target | Work |
|---|---|---|---|---|---|
| U1 | Detailed list + columns | ✅ 10+ columns | ✅ basic | ✅ sortable, grouped | Done |
| U2 | Segment/progress visualization | ✅ blocks + graph | Progress bar | ✅ per-segment + speed graph | Done |
| U3 | Tray icon + speed | ✅ | ❌ | ✅ | Done |
| U4 | Notifications/sounds | ✅ | ❌ | ✅ native toasts | Done |
| U5 | Themes/DPI/RTL | ✅ | Light only | ✅ dark/light/system, RTL | Done |
| U6 | Localization | ~50 languages | English | 30+ at 1.0 | Done |
| U7 | Keyboard shortcuts | ✅ | Partial | ✅ full + customizable | Done |
| U8 | Accessibility | Weak | Weak | ✅ screen reader, contrast | Partial |
| U9 | Floating drop window | ✅ | ❌ | ✅ optional | Done |
| U10 | Shell integration | ✅ IE/Explorer menus | ❌ | ✅ Explorer/Finder/Nautilus | Done |
| U11 | Installer/updater | ✅ | DEB only | MSI/DMG/DEB/RPM/Flatpak + signed update | Done |
| U12 | Portable mode | Unofficial | ❌ | ✅ first-class | Done |
| U13 | Command line | ✅ `idman /d ...` | `--version` only | ✅ full + IDM-compatible shim | Done |
| U14 | Remote control | ❌ | ❌ | ✅ web UI/API (differentiator) | Done |
| U15 | Crash reporting | ✅ | ❌ | ✅ opt-in | Done |
| U16 | Multi-language help | ✅ | README | ✅ docs site | Done |

### 3.7 Settings surface (must exist, not just defaults)

Options tabs to implement: General, Downloads, Connection, Proxy/SOCKS, Site
Logins, File Types/Categories, Save To, Scheduler, Site Grabber, Browser
Integration, Sounds, Dial-up/Network, Advanced, Updates, Privacy. Each setting
needs: default, validation, migration, CLI/API override, and a test.

**2027-01-02 check.** The [15 settings pages](start.md#find-a-setting) and [31 local CLI preferences](automation.md#inspect-and-change-local-preferences) have focused checks, including [native accessibility actions](implementation-status.md#desktop-preferences). Proxy and login choices apply per download. Scheduler, category and site-project edits stay in their own editors. Network controls use connection and rate limits. No legacy dial-up connection manager is implemented. End-to-end coverage of every setting, migration and override remains open.

---

## 4. Target architecture

### 4.1 Current shape and its ceilings

```
src/main.rs      process entry, CLI flags, eframe bootstrap
src/ui.rs        egui app: list, dialogs, settings (968 lines)
src/queue.rs     Arc<Mutex<State>>, JSON persistence, worker threads
src/transfer.rs  blocking ureq, Range segments, part files, concat publish
src/browser.rs   native-messaging host + Unix-socket bridge (Linux only)
src/video.rs     yt-dlp invocation and output parsing
src/clipboard.rs clipboard polling
```

Structural limits to fix, not patch:

- **One mutex around all state**, held across disk writes; UI and workers contend.
- **Whole-file JSON rewrite** on every save (`queue.json`), no history/indexing.
- **Blocking I/O in `thread::scope`**; no cancellation tokens, no connection pool
  sharing across jobs, no HTTP/2, no proxy/auth/digest.
- **Fixed segment count** decided once from `total / 2 MiB`, capped at 8; no
  rebalancing, no work stealing; `connections` only caps concurrency *within*
  the already-fixed segment list.
- **Assembly copy** doubles write I/O and disk space at completion.
- **No retry classification**; a single transient reset fails the job.
- **Browser module is `#[cfg(target_os = "linux")]`**; Windows/macOS need it.
- **No scheduler, queues, categories, mirrors, checksums, headers, FTP**.

### 4.2 Workspace layout

Convert the single crate into a Cargo workspace. The binary stays `drift`; the
engine becomes reusable by the CLI, daemon, tests, and future mobile/remote.

```
crates/
  drift-core/        domain types, errors, config, events, IDs, time
  drift-http/        client factory, auth, proxies, cookies, validators, retries
  drift-engine/      job runner, segmentation, scheduling, rate limiting
  drift-store/       SQLite schema, migrations, repositories, manifests
  drift-ftp/         FTP/FTPS/SFTP/WebDAV backends implementing TransferSource
  drift-media/       HLS/DASH parsers, muxing, yt-dlp adapter, post-processing
  drift-grabber/     crawler, filters, rewriting, project persistence
  drift-ipc/         framed JSON protocol, Unix socket + Windows named pipe
  drift-browser-host/native-messaging host binary (small, fast startup)
  drift-cli/         `drift` subcommands and JSON output
  drift-platform/    tray, notifications, autostart, shell menus, power events
  drift-ui/          egui views, view-models, theming, i18n bindings
src/main.rs          thin composition root
```

Dependency rule: `drift-core` depends on nothing internal; UI depends on
`drift-core` + `drift-ipc` only; engine never depends on UI. Enforce with
`cargo-deny`/`cargo-machete` and a CI graph check.

### 4.3 Runtime model

```
                 ┌───────────── drift-ui (egui) ─────────────┐
                 │ view-models ← events ← command channel    │
                 └───────────────┬───────────────────────────┘
                                 │ in-process trait calls (1.0)
                    ┌────────────▼────────────┐
 native host ──────►│  EngineHandle (facade)  │◄──── drift-cli / local API
 (JSON frames)      └────────────┬────────────┘
                                 │ commands + snapshots
                 ┌───────────────▼───────────────────────────┐
                 │ Scheduler → JobRunner × N → SegmentWorker │
                 │        (Tokio multi-thread runtime)       │
                 └───────┬───────────────────┬───────────────┘
                         │                   │
                  drift-store (SQLite)   filesystem (sparse + sidecar)
```

- One Tokio runtime, `worker_threads = min(8, cores)`, created in `main`.
- UI runs on the main thread; it never blocks on engine I/O. It receives
  coalesced `EngineEvent` snapshots at 10 Hz (progress) and immediate events for
  state transitions.
- All mutations go through a single `EngineHandle` with an `mpsc` command channel;
  no shared `Mutex<State>`.
- Cancellation is a `CancellationToken` per job and per segment; pause =
  cancel-and-flush, not thread kill.
- Downloads continue with the window closed (tray-resident), matching IDM.
- Optional headless mode (`driftd`) reuses the same engine and IPC protocol for
  NAS/server deployments. Not built in 1.0, but the facade makes it a packaging
  exercise later.

### 4.4 Core traits (stability contract)

```rust
#[async_trait]
pub trait TransferSource: Send + Sync {
    fn display_url(&self) -> &Url;
    async fn probe(&self, ctx: &RequestContext) -> Result<SourceInfo, ProbeError>;
    /// Fetch `range` into `sink` at the given file offset.
    async fn fetch(
        &self,
        range: ByteRange,
        sink: &mut SegmentSink,
        ctx: &RequestContext,
        cancel: &CancellationToken,
    ) -> Result<FetchOutcome, FetchError>;
}

pub struct SourceInfo {
    pub total: Option<u64>,
    pub ranges: RangeSupport,        // Yes | No | Unknown
    pub validator: Option<Validator>, // strong ETag preferred
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub final_url: Url,              // after redirects
    pub accept_ranges: bool,
}

pub enum FetchOutcome {
    Complete,
    Rerouted { new_url: Url },       // redirect that changes identity
    RangeUnsupported,                // server returned 200 for a Range request
    Changed { validator: Validator },// content changed mid-flight
}
```

`SegmentSink` wraps a file handle and enforces `pwrite` at absolute offsets plus
range accounting. It is the only component allowed to write payload bytes.

### 4.5 Concurrency and scheduling

Three nested limiters, all token-based, all observable in the UI:

1. **Global active jobs** (default 5, 1–50).
2. **Global connections** across all jobs (default 16, 1–128).
3. **Per-host connections** (default 8, 1–32), keyed by `(scheme, host, port,
   proxy)` to avoid hammering one origin.

Job selection is **deficit round-robin by priority** with aging: each ready job
accumulates credit proportional to its priority; a job may start a segment when
it has credit and a per-host permit is free. This prevents a 32-connection job
from starving ten small ones.

Within a job, segments live in a `SegmentSet` guarded by a small `parking_lot`
mutex (not the global one). Transitions:

```
Pending → Active → (Done | Failed | Split | Merged)
Active  → Paused (job pause) | Rerouted (HTTP) | Failed (fatal)
Failed  → Pending (retry budget remains)
```

Every transition emits an event and is persisted in the same SQLite
transaction as the byte counters (progress counters may be flushed at 1 Hz,
state changes synchronously).

### 4.6 Dynamic segmentation algorithm

Goal: approach line-rate on variable servers without over-opening connections.

Constants (tunable, exposed in advanced settings):

```
MIN_SEGMENT      = 1 MiB          // never create smaller active segments
MAX_SEGMENT      = 256 MiB        // split candidates above this
SPLIT_COOLDOWN   = 2 s
SPLIT_GAIN       = 15%            // global speed improvement required
SAMPLE_WINDOW    = 3 s            // EWMA half-life ~1.5 s
MAX_PARTS        = 32             // user setting
```

Per job:

1. Probe. If `ranges == Yes` and `total > 2 * MIN_SEGMENT`, start
   `n0 = clamp(user_connections, 1, 32, floor(total / 16 MiB))`, but never more
   than the per-host permit allows *at that instant*. Requests beyond the permit
   wait, they are not dropped.
2. Each segment records `start`, `end`, `written`, `bytes_in_window`,
   `ewma_rate`, `last_split_at`.
3. On each 500 ms tick, compute global `ewma_rate`. Let `slowest` be the active
   segment with the **largest remaining bytes** whose rate is below 60% of the
   median. If:
   - `slowest.remaining > 2 * MIN_SEGMENT`,
   - `parts < min(user_max, 32)`,
   - global speed rose ≥ `SPLIT_GAIN` after the previous split **or** this is
     the first split,
   - `now - last_split_at > SPLIT_COOLDOWN`,
   then split `slowest` at its midpoint: shrink it to `[start, mid)`, enqueue a
   new `Pending` segment `[mid, end)`.
4. When a segment finishes, a worker immediately claims the largest `Pending`
   segment (work stealing). Finished segments never strand capacity.
5. If a segment's remaining bytes < `MIN_SEGMENT`, merge it into the adjacent
   pending range instead of opening a connection.
6. If a split fails to improve global throughput twice in a row (measured over
   two windows), increase `SPLIT_GAIN` for that host to 25% and stop splitting
   for 30 s. Adapt per host, persist the hint in SQLite (`host_hints`).
7. If `ranges == No`, run a single stream and expose "Server does not support
   acceleration" in the details pane (IDM does the same).

Edge cases that must be tested:

- `total` unknown / chunked: single stream, no segmentation, resume disabled
  unless the server later reveals a length.
- `total` changes between probe and fetch: abort, re-probe once, restart,
  report "file changed on server."
- 206 with wrong `Content-Range`, short reads, or `Content-Encoding: gzip`:
  treat as fatal for the segment; restart whole job without `Accept-Encoding`.
- Server returns 200 to a range request: mark host `RangeUnsupported`, collapse
  to one segment, keep already-written prefix if it matches.
- 416 `Range Not Satisfiable`: clamp to total; if past EOF, verify size.
- Redirect to another origin: re-evaluate cookies/authorization, drop
  `Authorization` on cross-origin redirects (security), re-probe identity.

### 4.7 Resume format and crash consistency

Per job directory: `<data>/jobs/<uuid>/`

```
file.part          preallocated to `total` (sparse on ext4/APFS/NTFS)
manifest.json      identity, validator, total, creation time, version
ranges.bin         compact bitmap of completed 64 KiB blocks (Roaring bitmap)
journal.log        optional append-only intent log for last 2 s
```

Why a bitmap rather than ranges: retries and splits create arbitrary completed
subranges; a 64 KiB block bitmap is 2 bytes per MiB (a 100 GB file needs ~3 MB)
and is trivially crash-safe with atomic rename. A sidecar `.bak` protects against
torn writes; on open, if the bitmap is unreadable, fall back to a full re-probe
and re-download affected blocks (never silently truncate).

Write protocol:

1. Worker `pwrite`s payload at absolute offset, fsyncs only on pause/complete.
2. Every 2 s (and on every state transition) the engine writes a new bitmap
   generation to `ranges.bin.tmp`, fsyncs, renames over `ranges.bin`, fsyncs the
   directory. Max loss on power cut: 2 s of bytes, which are simply re-fetched.
3. On completion: `ftruncate(total)`, fsync, verify optional checksum, set
   mtime from `Last-Modified` if present, then atomic publish.
4. Publish policy: `rename` within the same filesystem; if cross-device, copy to
   a temp file in the destination and rename (never partial visible files).
   Windows: `MoveFileEx(MOVEFILE_REPLACE_EXISTING)` after closing handles.
5. On startup, reconcile: file size vs `total`, bitmap vs file length, manifest
   validator vs job row. Any mismatch marks the job `NeedsRepair` and offers
   "verify and continue" — never auto-deletes user data.

Sparse-file caveat: some network shares and exFAT do not support sparse writes
efficiently. Probe once per destination (`fallocate`/`FSCTL_SET_SPARSE`), fall
back to sequential preallocation, and surface a one-time notice.

### 4.8 HTTP stack requirements

Use `reqwest` 0.12 (hyper 1.x underneath) with `rustls-tls`, `http2`, `cookies`,
`socks`, `gzip`/`brotli` **disabled by default for range requests** (content
encoding breaks byte offsets; only enable for single-stream and decompress while
counting compressed bytes for progress).

Client construction per *profile*, not per request:

```rust
Client::builder()
    .pool_max_idle_per_host(16)
    .pool_idle_timeout(Duration::from_secs(90))
    .connect_timeout(15s)
    .read_timeout(None)              // custom stall detector instead
    .redirect(Policy::custom(...))   // cap 10, strip auth on cross-origin
    .proxy(proxy_for(profile)?)
    .danger_accept_invalid_certs(profile.insecure) // explicit, warned
    .http1_only()                    // per-job fallback when ranges misbehave
    .build()
```

Stall detection: a watchdog aborts a segment if `written` is unchanged for
`stall_timeout` (default 30 s) **while the socket is readable**, distinguishing
"slow server" from "dead server." On abort, retry the remaining range with
exponential backoff.

Auth:

- Basic/Digest: `reqwest` built-in; Digest requires a challenge round-trip, so
  probe with the challenge first and cache the nonce per job.
- NTLM: use a small NTLMv2 implementation or `ntlmclient` (verify license);
  needed for corporate IIS. Kerberos/Negotiate on Windows via SSPI (`sspi` crate).
- Form login: a "site login" record stores URL, method, field names, and either
  credentials or a captured cookie jar. Login executes in a hidden context, never
  in the UI thread; cookies persist encrypted.
- Bearer tokens: per-host header profile, rotatable by the user.

Cookies: `cookie_store` per job seeded from (a) browser extension capture,
(b) site login profile, (c) manual header. Never log cookie values; redact in
exports and crash reports.

### 4.9 Retry and error taxonomy

```rust
pub enum FetchError {
    Transient(TransientKind), // timeout, reset, 408, 429, 5xx, DNS temp
    Auth(AuthKind),           // 401/407 after retries → prompt
    Forbidden,                // 403 → stop, suggest refresh address
    NotFound,                 // 404/410 → stop
    RangeInvalid,             // bad Content-Range → restart job
    RangeUnsupported,         // 200 for range → collapse
    Changed,                  // validator mismatch → restart
    Disk(DiskKind),           // full, permission, IO → pause, notify
    Tls(TlsKind),             // cert/handshake → explain, optional override
    Cancelled,
    Provider(String),         // yt-dlp / media errors
}
```

Policy (defaults, configurable):

| Class | Attempts | Backoff | Notes |
|---|---|---|---|
| Transient network | 10 | 1s, 2s, 4s… cap 60s, ±20% jitter | Reset budget after 60 s of progress |
| 429 | 10 | honor `Retry-After`, else 30s | Per-host circuit breaker at 5 jobs |
| 5xx | 5 | `Retry-After` or 5s | 503 with `Retry-After` respected |
| Auth | 1 | none | Prompt for credentials, retry once |
| 403/404 | 0 | none | Offer "refresh download address" |
| Disk full | 0 | none | Pause all, toast, resume when space frees |
| TLS | 0 | none | Explain cert error; per-host override |

Job-level "refresh address": if a signed URL expires, the browser extension can
re-resolve it from the originating tab (message `refresh_url`), or the user
pastes a new URL; the engine validates the new source has the same size/validator
before swapping.

### 4.10 FTP/FTPS/SFTP/WebDAV backends

- FTP/FTPS (`suppaftp` async or a thin custom client): passive by default,
  `REST` for resume, `SIZE`/`MDTM` for identity, explicit and implicit TLS,
  directory listing parser for the "FTP browse" dialog, ASCII mode only for
  `.txt`/`.csv` when the user opts in (binary default).
- SFTP (`russh` + `russh-sftp`): key-based and password auth, known_hosts
  verification with TOFU prompt, `stat` for size, `pread` for ranged reads,
  resume by offset.
- WebDAV: `PROPFIND` for metadata/listing, `GET` with `Range`, `HEAD`.
- All implement `TransferSource`; the engine is protocol-agnostic. FTP/SFTP
  segmenting depends on server support: FTPS `REST` is usually sequential, so
  these default to 1–4 connections with a warning.

### 4.11 Bandwidth limiting

Token bucket, 100 ms tick, three layers: global, per-job, per-host. Algorithm:
each active segment holds a permit for `rate * dt / active_segments` bytes; a
central limiter refills at the configured rate and workers block on it. Limits:
1 KiB/s–1 GiB/s, "unlimited" = 0. Profiles:

```toml
[[limit_profile]]
name = "Work hours"
days = ["Mon","Tue","Wed","Thu","Fri"]
from = "09:00"
to = "18:00"
rate = "2 MiB/s"
```

The scheduler switches profiles on boundary events and on wake-from-sleep (missed
boundaries evaluated at wake, not replayed).

### 4.12 Logging and observability

- `tracing` with a ring buffer (last 5,000 events) exposed in the UI,
  plus rotating files (7 days, 20 MB cap) in the data dir.
- Per-job event timeline (created, probed, split, retried, paused, completed)
  stored in SQLite; powers a "why is this slow?" panel.
- Anonymous aggregate metrics only if the user opts in; never URLs, filenames,
  cookies, or headers. Local "download health" counters always available.

---

## 5. Media grabber (HLS, DASH, progressive)

### 5.1 Detection pipeline

Three independent detectors feed one ranked candidate list per tab:

1. **Network observer (extension).** `chrome.webRequest.onBeforeRequest` /
   `onCompleted` (observational, allowed in MV3) and Firefox `webRequest`
   filter for `media`, `xmlhttprequest`, `other`; match URLs ending in
   `.m3u8`, `.mpd`, `.mp4`, `.webm`, `.mkv`, `.flv`, `.ts`, `.m4s`, `.mp3`,
   `.m4a`, `.aac`, `.ogg`, or with `Content-Type` starting `video/`/`audio/`.
   Capture request headers (Referer, UA, Cookie, Authorization only with
   explicit user permission) and response `Content-Length`.
2. **DOM scan (content script).** `<video>`, `<audio>`, `<source>`, `<track>`,
   `poster`, `data-*` attributes, `blob:` URLs mapped back through
   `performance.getEntriesByType("resource")`, and same-origin `fetch`/XHR
   interception for manifest bodies.
3. **Manifest expansion (desktop).** For each candidate manifest, fetch and
   parse variants; merge duplicates by normalized URL and content hash.

Candidates are ranked by: playable duration, resolution, bitrate, protocol
support, and whether audio is included. The popup shows a single "best" entry
plus a quality dropdown, mirroring IDM's media panel.

### 5.2 HLS

Parse master and media playlists (RFC 8216):

- Master: `EXT-X-STREAM-INF` (`BANDWIDTH`, `AVERAGE-BANDWIDTH`, `RESOLUTION`,
  `CODECS`, `FRAME-RATE`), `EXT-X-MEDIA` (`TYPE=AUDIO/SUBTITLES`, `GROUP-ID`,
  `URI`, `DEFAULT`), `EXT-X-I-FRAME-STREAM-INF` (ignore for download).
- Media: `EXTINF`, `EXT-X-BYTERANGE` (`length@offset`), `EXT-X-MAP`
  (`URI`, `BYTERANGE`), `EXT-X-KEY` (`METHOD=NONE/AES-128/SAMPLE-AES`,
  `URI`, `IV`), `EXT-X-DISCONTINUITY`, `EXT-X-DISCONTINUITY-SEQUENCE`,
  `EXT-X-MEDIA-SEQUENCE`, `EXT-X-ENDLIST`, `EXT-X-PLAYLIST-TYPE`.
- `AES-128`: fetch key with the same cookie/header context, cache per
  `(uri, iv)`, decrypt CBC/PKCS7. IV defaults to the 128-bit big-endian media
  sequence number.
- `SAMPLE-AES`, `KEYFORMAT=com.apple.streamingkeydelivery`, or any
  `ContentProtection` scheme other than `cenc`-free → **refuse** with
  "protected stream; Drift does not bypass DRM."
- Byte-range segments reuse the range engine directly; regular segments are
  queued as small jobs under one parent job with a shared connection budget.
- Audio group: download the selected audio rendition separately; mux in
  post-processing. If the variant already contains audio, skip the extra track.
- Live: poll the playlist at `targetDuration/2`, append new segments until
  `ENDLIST`, user stop, or a configurable cap (default 2 h / 4 GB). On stop,
  remux the captured prefix.

### 5.3 DASH

Parse MPD (ISO/IEC 23009-1):

- `@type` static/dynamic; `BaseURL` inheritance; `Period` and
  `AdaptationSet` (`contentType`, `mimeType`, `lang`, `Role`);
  `Representation` (`bandwidth`, `width`, `height`, `codecs`, `sar`);
  segment addressing in preference order: `SegmentTemplate` with
  `$Number$`/`$Time$`/`$RepresentationID$`/`$Bandwidth$` and
  `SegmentTimeline` (`S@t`, `@d`, `@r`), then `SegmentList`, then
  `SegmentBase@indexRange` (sidx parsing), then single-file `BaseURL`.
- Init segment (`Initialization`) fetched first; media segments appended.
- `ContentProtection` with `urn:uuid:edef8ba9-…` (Widevine),
  `9a04f079-…` (PlayReady), or `cenc:default_KID` → refuse, same wording as HLS.
- Dynamic MPDs: refresh at `minimumUpdatePeriod`, treat as live capture.

### 5.4 Progressive and muxing

Progressive media (MP4/WebM/FLV/MP3) is a normal download with the captured
headers; the only special handling is filename/metadata and optional
"stop after N seconds" trimming.

Muxing is an optional post-process:

```text
ffmpeg -hide_banner -nostdin -y \
  -i video.mp4 -i audio.m4a \
  -map 0:v:0 -map 1:a:0 -c copy -movflags +faststart \
  -metadata title="<sanitized>" out.mp4
```

- Detect `ffmpeg` on PATH and in app-managed tools dir; show a guided install
  if missing. Never bundle a GPL build with the installer; if a sidecar is
  offered, use an LGPL build and document it.
- Validate output duration against the expected total (`ffprobe -show_format`)
  before deleting source tracks.
- If muxing is unavailable, keep `name.video.mp4` + `name.audio.m4a`, mark the
  job "completed (unmerged)", and offer retry after install.

### 5.5 yt-dlp adapter (optional)

Keep the current capability but harden it:

- Resolve the binary only from an allowlist: managed tools dir, `PATH`, or a
  user-configured absolute path. Never from the download folder.
- Invoke with `std::process::Command` (no shell), explicit args, a temp working
  dir, `--no-playlist`, `--newline`, `--no-progress` where possible, and a
  JSON metadata probe (`-J`) before download.
- Enforce timeout, output size cap, and a cancellation kill (process group /
  `taskkill /T` on Windows) so pause works.
- Pin a minimum tested version; warn on old/new major versions; never
  auto-update the binary silently.
- Legal: first-run notice that site terms apply, YouTube support is
  user-enabled, and Drift ships no site-specific circumvention code.

---

## 6. Browser integration

### 6.1 Extension scope

One codebase, two manifests:

- `manifest.chromium.json` (MV3): Chrome, Edge, Brave, Opera, Vivaldi.
- `manifest.firefox.json` (MV3 with `background.scripts` fallback or MV2 if
  Firefox MV3 gaps bite; decide after a spike).

Permissions, minimized and justified:

```json
{
  "permissions": ["downloads", "downloads.open", "contextMenus", "storage",
                  "nativeMessaging", "notifications", "scripting", "tabs"],
  "host_permissions": ["<all_urls>"],
  "optional_permissions": ["cookies", "webRequest"]
}
```

`cookies` is optional and requested only when the user enables "pass site
cookies" — it is the single most sensitive permission and must be explained.

### 6.2 Download takeover flow (race-safe)

MV3 cannot block a download before it starts, so use the current proven
pattern, hardened:

1. `chrome.downloads.onCreated` fires with `DownloadItem`.
2. Extension sends `reserve` to the native host with URL, filename, referrer,
   tab URL, incognito flag, and (if enabled) cookie header.
3. Host performs a lightweight `HEAD`/`GET Range: bytes=0-0` probe:
   - direct HTTP/HTTPS, no auth challenge, not `blob:`/`data:`/`file:`,
     size above threshold, scheme allowed, site not excluded → accept.
   - otherwise → decline, let the browser continue.
4. On accept, extension calls `chrome.downloads.cancel(id)` then `erase({id})`;
   if cancel fails or the item completes first, send `release` so the host
   discards the reservation.
5. Host creates a `Queued` job immediately (durable before ACK), returns the
   job id; extension shows a badge/toast "Sent to Drift."
6. If the desktop app is closed, the native host launches it (`--notify`),
   waits up to 6 s for the socket, then replays the reservation; if launch
   fails, decline and let the browser keep the download.

Additional entry points:

- Context menu on links: "Download with Drift", "Download all links…",
  "Download video/audio…".
- Toolbar popup: capture toggle, active downloads with progress, "open Drift",
  media candidates for the current tab.
- Content-script overlay on `<video>`: small "Download" button with quality
  menu, shown on hover, dismissible, disabled on excluded sites.
- `drift://add?url=…&referer=…` deep link for other apps and bookmarklets.

### 6.3 Capture rules (must match IDM's configurability)

- Master switch per browser and globally.
- Include/exclude site lists (glob + regex), "skip private/incognito."
- File-type include list (default: archives, documents, media, installers) and
  a size threshold.
- Behavior: take over silently / ask / only on explicit click.
- "Intercept `blob:`" is not possible reliably; show a hint to use the media
  panel or the page's own download button.
- Per-site auth: reuse cookies from the browser only for that job, with a
  visible indicator in the details pane.

### 6.4 Native messaging protocol

Framing: 4-byte little-endian length + UTF-8 JSON, exactly as Chrome/Firefox
specify. Host→browser messages capped at 1 MiB; browser→host capped at 64 MiB
but Drift rejects >1 MiB defensively.

```jsonc
// hello (host → extension) — version negotiation
{"t":"hello","proto":2,"app":"0.5.0","caps":["reserve","media","refresh","batch"]}

// reserve (extension → host)
{"t":"reserve","id":"r-7f3a","url":"https://…","filename":"x.zip",
 "referer":"https://…","tab":"https://…","incognito":false,
 "size":123456,"mime":"application/zip","headers":{"Cookie":"…"}}

// reserve result (host → extension)
{"t":"reserved","id":"r-7f3a","job":"…","action":"accepted"}
{"t":"reserved","id":"r-7f3a","action":"declined","reason":"auth"}

// release (extension → host) — browser won the race
{"t":"release","id":"r-7f3a"}

// media candidates (extension → host)
{"t":"media","tab":"https://…","items":[{"url":"…m3u8","kind":"hls",
 "title":"…","duration":634,"headers":{"Referer":"…"}}]}

// refresh a signed URL (host → extension, request/response)
{"t":"refresh","job":"…","page":"https://…"}
{"t":"refreshed","job":"…","url":"https://…","headers":{…}}
```

The host validates every field: scheme allowlist, URL length, header name
syntax, no CR/LF injection, job id format, and a per-extension caller check
(Chrome passes the extension origin on stdin's first message; Firefox uses the
`allowed_extensions` manifest field).

### 6.5 Host registration and installation

The app installer writes host manifests for every detected browser, per user
(no admin required):

| Browser | Linux | macOS | Windows |
|---|---|---|---|
| Chrome/Chromium | `~/.config/google-chrome/NativeMessagingHosts/` | `~/Library/Application Support/Google/Chrome/NativeMessagingHosts/` | `HKCU\Software\Google\Chrome\NativeMessagingHosts\ai.drift.host` |
| Edge | `~/.config/microsoft-edge/NativeMessagingHosts/` | same pattern | `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\…` |
| Brave | `~/.config/BraveSoftware/Brave-Browser/NativeMessagingHosts/` | same pattern | `HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\…` |
| Firefox | `~/.mozilla/native-messaging-hosts/` | `~/Library/Application Support/Mozilla/NativeMessagingHosts/` | `HKCU\Software\Mozilla\NativeMessagingHosts\…` |

Manifest fields: `name`, `description`, `path` (absolute), `type: "stdio"`,
`allowed_origins` (Chrome: `chrome-extension://<id>/`) or
`allowed_extensions` (Firefox: extension id). The host binary is a tiny
separate executable (`drift-browser-host`) so startup is <50 ms and a host
crash cannot take down the UI.

Store distribution: Chrome Web Store and Edge Add-ons (review time, privacy
policy, single-purpose justification), Firefox AMO (source upload for
review), and a self-hosted signed XPI/CRX for enterprise. Keep sideload
instructions for Linux distro packages.

### 6.6 IPC between host, app, and CLI

- Unix: `$XDG_RUNTIME_DIR/drift/engine.sock`, mode 0600, peer credentials
  checked (`SO_PEERCRED`) against the same UID.
- Windows: named pipe `\\.\pipe\drift-engine-<sid>` with a DACL restricted to
  the current user; verify client PID.
- macOS: Unix socket in the app group container or `~/Library/Application
  Support/Drift/`.
- Protocol: length-prefixed JSON, request/response plus a subscription stream
  for progress. Backpressure: host subscribes only while its browser is open.
- Single-instance: a lock file with PID + start time; second launch forwards
  argv to the running instance and exits.

Security invariants:

- Never accept a filesystem path from the extension; only URLs and metadata.
- Reject URLs with credentials in the userinfo for capture (warn instead).
- Never write outside the configured download roots.
- Rate-limit reservations (e.g., 20/s) to contain a malicious page.

---

## 7. Site grabber

### 7.1 Project model

A grabber project is a saved, resumable crawl:

```json
{
  "name": "docs.example.com",
  "start_urls": ["https://docs.example.com/"],
  "levels": 5,
  "max_pages": 5000,
  "max_bytes": 2000000000,
  "same_host": true,
  "path_prefix": "/docs/",
  "include": ["\\.(html?|css|js|png|jpe?g|svg|woff2?)$"],
  "exclude": ["/api/", "\\?print="],
  "mime_allow": ["text/html", "text/css", "image/*", "font/*"],
  "respect_robots": true,
  "delay_ms": 200,
  "concurrency": 4,
  "rewrite_links": true,
  "convert_links": "relative",
  "auth_profile": null,
  "output_dir": "~/Downloads/docs.example.com"
}
```

### 7.2 Crawl algorithm

1. Normalize and enqueue start URLs (`url` crate): lowercase scheme/host,
   drop fragments, remove default ports, resolve `.`/`..`, keep query,
   percent-encode consistently. Deduplicate by SHA-256 of the normalized URL.
2. For each URL, check scope (host/domain/path prefix), depth, `robots.txt`
   (cached 24 h per host, `User-agent: Drift`), and filters.
3. Fetch with the shared engine (single connection per asset, per-host cap).
4. Classify by `Content-Type` and extension. HTML → parse and extract links;
   CSS → parse `url(...)` and `@import`; everything else → store.
5. Rewrite as you go, not at the end: maintain `url → local path` map in
   SQLite so cyclic links and duplicate assets resolve deterministically.
6. Persist frontier state (`pending|fetching|done|failed|skipped`) in a
   transaction per fetch; resuming continues from `pending`/`failed`.
7. Politeness: per-host token bucket (`delay_ms`), global concurrency cap,
   stop on 429 with backoff, honor `Retry-After`.
8. Finish: write a manifest report (pages, bytes, failures), optionally zip
   the output, optionally emit WARC 1.1 (`request`/`response` records).

### 7.3 Rewriting rules

- HTML: `<a href>`, `<link href>`, `<script src>`, `<img src/srcset>`,
  `<source src/srcset>`, `<video poster>`, `<iframe src>` (optional),
  inline `style="url(...)"`, `<base>` removal.
- CSS: `url()`, `@import`, `image-set()`.
- Path mapping: preserve directory structure when safe; otherwise hash long
  names (`sha256[..16] + ext`); avoid case collisions on Windows/macOS by
  lowercasing the collision key, not the visible name.
- Unresolved external links: leave absolute by default, optionally rewrite to
  an "external link" warning page.
- Query strings: keep a stable hash suffix (`page.html@q=abc123` sanitized to
  `page.html_q_abc123.html`) so distinct content does not collide.
- Never execute JavaScript. Dynamic sites are out of scope; document that.

### 7.4 Safety

- SSRF guard: resolve hostnames and refuse private/loopback/link-local/
  multicast addresses unless the project explicitly allows a local host.
- Cap per-file (default 2 GiB), per-project (default 20 GiB), total pages,
  and redirects (10).
- Strip `Set-Cookie` persistence per project unless the user opts in.
- Filename sanitization shared with the engine (reserved Windows names, path
  traversal, control characters, trailing dots/spaces, Unicode normalization).

---

## 8. Queues, categories, batch, scheduler

### 8.1 Queues and categories

- Queues are ordered containers with: name, folder, max parallel, per-queue
  speed limit, schedule binding, post-completion action, and "start order"
  (FIFO or priority).
- Exactly one "Main" queue exists; users can add more.
- Categories are rules that route new jobs into a queue/folder:

```toml
[[category]]
name = "Video"
extensions = ["mp4","mkv","webm","avi","mov"]
mime_prefix = "video/"
queue = "Media"
folder = "~/Downloads/Video"

[[category]]
name = "Programs"
extensions = ["exe","msi","dmg","deb","rpm","appimage"]
queue = "Main"
folder = "~/Downloads/Programs"
```

First matching rule wins; unmatched → "Other." Rules are editable in Options
and via the API. Per-file "save as" always overrides.

### 8.2 Batch downloads

Grammar (superset of IDM's numeric wildcard, compatible with common usage):

```
https://example.com/file*.zip          → from/to numeric, optional padding
https://example.com/file[001-100].zip  → explicit range with padding
https://example.com/[a-z]/index.html   → alphabetic range
https://example.com/img/{1..12}.jpg    → brace range
```

Multiple wildcards produce a Cartesian product, capped at 10,000 with a clear
error. The dialog shows a preview table (URL, status from a HEAD probe, size,
existing-file conflict) before enqueueing; probes run at 8-way concurrency with
a 5 s timeout and can be skipped.

### 8.3 Scheduler

```rust
pub struct Schedule {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,          // Once(DateTime<Tz>) | Cron(String) | Every(Duration)
    pub queue: Option<Uuid>,
    pub action: Action,            // StartQueue | PauseAll | ResumeAll | StartJob
    pub on_missed: MissedPolicy,   // RunNow | Skip | RunIfWithin(1h)
    pub after: Vec<CompletionAction>, // Exit | Shutdown | Sleep | Hibernate |
                                      // RunProgram(path,args) | Notify | None
    pub timezone: Tz,
}
```

- Evaluate on a 30 s tick plus system wake/resume events (Linux
  `logind`/`PrepareForSleep`, Windows `WM_POWERBROADCAST`, macOS
  `NSWorkspaceWillSleep`).
- DST: skip nonexistent local times, run ambiguous times once, log the choice.
- Completion actions require an explicit confirmation checkbox the first time;
  shutdown/sleep is cancellable during a 60 s countdown.
- "Run program" uses an absolute path allowlist, no shell, inherited
  environment scrubbed of secrets, and a visible log line.

### 8.4 Clipboard monitoring

Current polling works; upgrade to:

- Platform clipboard events where available (Windows
  `AddClipboardFormatListener`, X11/Wayland via `arboard` polling fallback).
- Extract URLs with a conservative parser; ignore the app's own writes.
- Optional patterns: only files with extensions, only from certain hosts,
  minimum count, "never for these sites."
- Prompt is non-modal and remembers "don't ask for this host again."

---

## 9. UI and UX

### 9.1 Main window

- Left sidebar: All, Downloading, Queued, Completed, Failed, then queues and
  categories with counts and aggregate speed.
- Toolbar: Add, Batch, Paste, Start/Pause all, Remove, Scheduler, Grabber,
  Options, speed-limit dropdown, search.
- Virtualized table with columns: file name, size, status, progress, speed,
  time left, queue/category, added, completed, description, URL host.
  Sortable, reorderable, persisted per view. Group by queue/category/site.
- Details pane (toggleable): per-segment block map (green done, blue active,
  grey pending, red failed), speed sparkline, connection count, validator,
  resolved URL, retry log, checksum, "why is this slow?" explanation.
- Status bar: total speed, active/total counts, limit indicator, network state.
- Drag and drop: URLs, `.txt`/`.csv` lists, `.torrent` (post-1.0), files onto
  the window; drop onto a queue in the sidebar to route.

### 9.2 Dialogs

- **Add download**: URL (multi-line paste), save path, filename, queue,
  category, start now/later, description, advanced (headers, cookies, auth,
  proxy override, checksum, connections, speed limit, referer, UA).
- **Batch**: wildcard builder + preview.
- **Options**: tabs from §3.7; searchable; "restore defaults" per tab.
- **Scheduler**: list + editor with timezone and completion actions.
- **Site grabber**: project wizard (URL, scope, filters, limits, politeness,
  output), progress view, failure list, "open folder"/"zip"/"WARC."
- **Properties**: full job metadata, editable URL/headers, checksum verify.
- **Import/export**: format picker, conflict policy, dry-run summary.
- **About/updates**: version, channel, licenses, "check now."

### 9.3 Interaction and polish

- Keyboard: Ctrl+N, Ctrl+V, Ctrl+Shift+V (batch), Space pause/resume,
  Del remove, Ctrl+F search, F2 rename, Ctrl+A, Ctrl+Q, F1 help; all
  rebindable.
- Context menus: Open, Open folder, Copy URL, Resume, Pause, Remove,
  Remove from list, Refresh address, Properties, Move to queue, Limit speed.
- Native notifications with "Open"/"Show in folder" actions; sounds optional
  and per-event.
- Tray: icon with aggregate speed, menu (show, pause all, limit submenu,
  scheduler status, exit). Close button behavior configurable
  (tray/minimize/exit).
- Floating drop window: small always-on-top target, remembers position,
  auto-hides when downloads finish.
- Themes: light/dark/system, accent color, compact/comfortable density,
  high-contrast; 100–200% scaling; RTL layout.
- Accessibility: keyboard focus order, labels for screen readers
  (`egui` accesskit), min contrast 4.5:1, no color-only status.
- i18n: Fluent (`fluent-bundle`) with a translation pipeline, pseudo-locale
  in CI, plural/gender rules, per-language date/number formatting. Ship 30
  languages at 1.0: the top 20 by download-manager audience plus community
  contributions, with a public translation repo.

### 9.4 Onboarding and migration

First run: choose folder → offer browser extension install → detect
`yt-dlp`/`ffmpeg` → offer import (Drift JSON, URL list, browser history via
extension, best-effort IDM export) → done. Never block the UI on network.

Migration from 0.4: read `queue.json`, map statuses, import validators and
part manifests; if a partial is incompatible, offer "restart" or "keep
partial." Keep a backup of the old file for one release.

---

## 10. CLI, local API, and remote control

### 10.1 CLI surface

```text
drift add URL... [--folder DIR] [--name NAME] [--queue Q] [--category C]
                 [--later] [--connections N] [--header 'K: V']...
                 [--referer URL] [--user-agent UA] [--checksum sha256:HEX]
                 [--proxy URL] [--json]
drift batch 'https://x/file[001-100].zip' [--folder DIR] [--dry-run]
drift list [--status S] [--queue Q] [--json]
drift show ID [--json]
drift pause|resume|remove ID...
drift pause-all | resume-all
drift speed [--global 2MiB] [--job ID 500KiB]
drift import FILE [--format auto|json|csv|text|html|idm] [--dry-run]
drift export FILE [--format json|csv|html|text] [--status completed]
drift grab PROJECT.toml [--start|--resume]
drift schedule list|add|remove
drift status [--json]
drift serve [--port 0] [--token-file PATH]
drift --version | --help
```

- Exit codes: 0 success, 2 usage, 3 not found, 4 conflict, 5 engine unavailable.
- `--json` prints stable machine-readable objects (schema versioned).
- If the GUI is running, the CLI forwards commands over IPC; otherwise it
  either starts a headless engine (for `add --later`) or errors clearly.
- IDM compatibility shim (optional, differentiator for migration):
  `drift /d URL /p PATH /f NAME /q /n` maps to `add`; documented as
  best-effort, not a promise of 100% IDM CLI parity.

### 10.2 Local API

- Transport: loopback HTTP on an ephemeral port, plus a Unix socket/named
  pipe; a token file (`0600`) in the data dir provides bearer auth. Bound to
  `127.0.0.1`/`::1` only.
- Style: REST for CRUD, SSE (`/v1/events`) for progress; JSON schema published.
- Endpoints: `/v1/jobs`, `/v1/jobs/{id}`, `/v1/jobs/{id}/pause|resume|retry`,
  `/v1/queues`, `/v1/schedules`, `/v1/settings`, `/v1/media/probe`,
  `/v1/grabber/projects`, `/v1/stats`, `/v1/health`.
- Rate limit 100 req/s; request size cap 1 MiB; no CORS by default; CSRF token
  for the web UI.
- Remote web UI (`drift serve --remote`): explicit opt-in, HTTPS required
  unless bound to loopback, password + TOTP, session cookies `Secure`/
  `HttpOnly`/`SameSite=Strict`, no arbitrary file browsing outside download
  roots. Recommend Tailscale/WireGuard instead of exposing a port; document it.

### 10.3 Integrations

- Deep links `drift://add?...`, `drift://grab?...`.
- Shell menus: Windows Explorer "Download with Drift" for files/links,
  macOS Finder Quick Action, Linux Nautilus/Nemo/Dolphin service menus.
- "Send to Drift" browser bookmarklet.
- Optional watch folder: drop `.url`/`.txt`/`.metalink` files into a folder to
  enqueue (useful for automation).

---

## 11. Data model

SQLite, WAL, `synchronous=NORMAL`, `foreign_keys=ON`, `user_version` migrations
(forward-only; backup before migrate).

```sql
CREATE TABLE jobs (
  id TEXT PRIMARY KEY,                 -- uuid v7 (time-sortable)
  url TEXT NOT NULL,
  final_url TEXT,
  name TEXT NOT NULL,
  folder TEXT NOT NULL,
  queue_id TEXT REFERENCES queues(id),
  category TEXT,
  status TEXT NOT NULL,                -- queued|downloading|pausing|paused|
                                       -- cancelling|cancelled|failed|completed|repair
  total INTEGER,
  received INTEGER NOT NULL DEFAULT 0,
  validator_kind TEXT,                 -- etag|last-modified|none
  validator_value TEXT,
  content_type TEXT,
  checksum_algo TEXT,
  checksum_expected TEXT,
  checksum_actual TEXT,
  priority INTEGER NOT NULL DEFAULT 0,
  connections INTEGER NOT NULL DEFAULT 8,
  speed_limit INTEGER,                 -- bytes/s, null = inherit
  headers_json TEXT,                   -- redacted in exports
  auth_profile_id TEXT,
  referer TEXT,
  user_agent TEXT,
  description TEXT,
  created_at INTEGER NOT NULL,
  started_at INTEGER,
  completed_at INTEGER,
  retry_count INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  sort_order INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE job_sources (             -- mirrors
  job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
  url TEXT NOT NULL,
  rank INTEGER NOT NULL,
  healthy INTEGER NOT NULL DEFAULT 1,
  last_error TEXT,
  PRIMARY KEY (job_id, url)
);

CREATE TABLE segments (
  job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
  idx INTEGER NOT NULL,
  start INTEGER NOT NULL,
  end INTEGER NOT NULL,
  written INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL,                 -- pending|active|done|failed
  PRIMARY KEY (job_id, idx)
);

CREATE TABLE queues (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, folder TEXT,
  max_parallel INTEGER, speed_limit INTEGER, schedule_id TEXT,
  sort_order INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE categories (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, extensions TEXT,
  mime_prefix TEXT, url_pattern TEXT, queue_id TEXT, folder TEXT,
  priority INTEGER NOT NULL DEFAULT 100
);

CREATE TABLE schedules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
  trigger_kind TEXT NOT NULL, trigger_value TEXT NOT NULL,
  timezone TEXT NOT NULL, queue_id TEXT, action TEXT NOT NULL,
  on_missed TEXT NOT NULL DEFAULT 'skip', after_json TEXT
);

CREATE TABLE site_projects (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, config_json TEXT NOT NULL,
  status TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER
);

CREATE TABLE site_urls (
  project_id TEXT NOT NULL REFERENCES site_projects(id) ON DELETE CASCADE,
  url_hash TEXT NOT NULL, url TEXT NOT NULL, depth INTEGER NOT NULL,
  state TEXT NOT NULL, local_path TEXT, bytes INTEGER, error TEXT,
  PRIMARY KEY (project_id, url_hash)
);

CREATE TABLE events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  job_id TEXT, at INTEGER NOT NULL, kind TEXT NOT NULL, detail TEXT
);

CREATE TABLE host_hints (
  host TEXT PRIMARY KEY, range_supported INTEGER, max_parallel INTEGER,
  split_gain REAL, updated_at INTEGER
);

CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE INDEX jobs_status ON jobs(status, sort_order);
CREATE INDEX jobs_completed ON jobs(completed_at DESC);
CREATE INDEX events_job ON events(job_id, at);
```

Notes:

- Progress writes are batched (1 Hz) in one transaction per tick; state
  transitions are immediate. `received` is derived from the bitmap on recovery.
- `segments` is the authoritative live view; `ranges.bin` is the crash-safe
  artifact. They are reconciled on startup.
- Credentials never live in SQLite: `auth_profile_id` references an OS-keyring
  entry; only non-secret metadata (host, username, auth kind) is stored.
- Retention: history configurable (30/90/365 days/forever); prune events first,
  then completed jobs, never while files are referenced by the grabber.
- Import/export schema versioned; export redacts cookies/tokens by default.

---

## 12. Security, privacy, and legal

### 12.1 Threat model

| Adversary | Capability | Primary controls |
|---|---|---|
| Malicious server | Crafted headers, ranges, redirects, TLS | Strict parsing, validator checks, no header injection, rustls |
| Malicious web page | Drive-by reservations, huge media lists, SSRF via grabber | Rate limits, scheme allowlist, size caps, private-IP block, user prompt |
| Local unprivileged user | Connect to IPC, read data | 0600 sockets, peer credentials, named-pipe DACL, keyring secrets |
| Network attacker | MITM, downgrade | TLS verify on, HSTS-honoring client, no silent insecure mode |
| Supply chain | Malicious dependency/update | `cargo-audit`/`deny`, lockfile, SBOM, signed updates, 2-person release |
| Malicious plugin/sidecar | Arbitrary code | Only `yt-dlp`/`ffmpeg` allowlisted, no shell, sandboxed workdir |

### 12.2 File safety

- Sanitize: control chars, `/ \ : * ? " < > |`, reserved DOS names
  (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`, `LPT1-9`), trailing dots/spaces,
  NTFS alternate data streams (`:`), Unicode normalization (NFC) and
  bidirectional override characters.
- Reject or rewrite path traversal after percent-decoding; resolve the final
  canonical path and assert it is inside the destination root.
- Open files with `O_NOFOLLOW` where possible; check for symlink/reparse-point
  races; on Windows use `FILE_FLAG_OPEN_REPARSE_POINT` checks.
- Long paths: use `\\?\` prefix internally on Windows; surface friendly names.
- Never overwrite a user file without the configured policy (ask, rename,
  overwrite, skip).
- Downloads never execute automatically; "Run program after" is explicit.

### 12.3 Secrets and privacy

- Credentials/cookies in OS keyring (`keyring` crate: Secret Service, Credential
  Manager, Keychain); fallback: AES-256-GCM with a key derived from machine
  identifiers + a user passphrase prompt, never plaintext.
- Memory hygiene: `zeroize` on secret buffers; redact `Authorization`,
  `Cookie`, `Set-Cookie`, query tokens (`sig`, `token`, `X-Amz-*`) in logs,
  crash reports, exports, and the UI's copy-URL action.
- Telemetry: **off by default**; opt-in crash reports only, scrubbed of URLs,
  filenames, headers, and usernames; a visible "what will be sent" preview.
- Local-only by default. No account, no cloud, no analytics SDK.
- Data controls: export all local data, delete history, "forget site logins."

### 12.4 Legal review checklist

1. **Patents**: freedom-to-operate search on segmented/accelerated download
   patents (many core patents expired, but verify jurisdictions). Budget
   $10–15k for a counsel opinion before 1.0.
2. **DRM/anti-circumvention**: explicit refusal path; no key extraction, no
   decryption of protected tracks; document in the EULA and UI.
3. **Site terms**: YouTube and similar extractors remain user-installed
   sidecars; no bundled site-specific bypass code; clear notice.
4. **Trademark**: name/logo search in target markets; avoid "IDM" in product
   name and metadata; nominative comparison in marketing only.
5. **Licenses**: keep 0BSD core; audit every dependency (some crates are
   MPL/LGPL); if shipping `ffmpeg`, use LGPL and dynamic linking; publish
   third-party notices (the DEB already generates them).
6. **Privacy**: GDPR/CCPA-ready privacy policy even with telemetry off; data
   processing agreement if enterprise.
7. **Export/crypto**: standard TLS is fine; no custom crypto export issues.
8. **Consumer law**: clear refund policy, trial terms, auto-renew disclosure
   if subscription.

---

## 13. Packaging, updates, and platform integration

### 13.1 Build and release pipeline

```
push tag v* → CI matrix (linux x86_64/aarch64, windows x86_64/arm64, macos universal)
  → fmt + clippy -D warnings + tests + cargo-deny + fuzz smoke
  → build release (LTO, strip, reproducible flags)
  → sign (Authenticode / notarize / minisign) → SBOM + checksums
  → publish artifacts → update manifest (signed) → smoke-test channel
  → staged rollout 5% → 25% → 100%
```

- Reproducible builds: pinned toolchain (`rust-toolchain.toml`), `--locked`,
  `SOURCE_DATE_EPOCH`, strip paths, document non-reproducible SDK bits.
- SBOM: CycloneDX per artifact; attach to release.
- Checksums: SHA-256 + minisign signature; update manifest includes version,
  channel, min-os, sha256, signature, notes URL.

### 13.2 Per-platform packaging

| Platform | Primary | Also | Notes |
|---|---|---|---|
| Windows | WiX MSI (per-user, no admin) | MSIX, portable zip, winget | Authenticode + Azure Trusted Signing; SmartScreen reputation ramp; Explorer menu via registry; autostart via `Run` key toggle |
| macOS | Universal DMG + Sparkle 2 | Homebrew cask | Notarization, hardened runtime, `SMAppService` login item, Finder Quick Action |
| Linux | DEB + RPM | Flatpak, AppImage, AUR, Snap | Native messaging works in DEB/RPM/AppImage; Flatpak needs the portal; document Firefox Snap caveat |
| Server/NAS | Static `driftd` (post-1.0) | Docker image | Headless engine + web UI |

Portable mode: `drift --portable` stores DB, logs, and partials under
`./data/`, disables autostart and shell registration, and shows a badge.

### 13.3 Update system

- Check on startup (jittered), every 24 h, and on demand; never block startup.
- Manifest signature verified with an embedded Ed25519 public key; artifact
  hash verified before execution; downgrade refused unless explicitly forced.
- Windows: close app, run signed installer silently, relaunch; never replace a
  running exe.
- macOS: Sparkle handles staged rollout and delta updates.
- Linux: package manager owns updates for repo installs; self-update only for
  portable/AppImage.
- Rollback: keep the previous version's installer and a `last-good` marker;
  auto-pause rollout if crash rate exceeds threshold (requires opt-in metrics).

### 13.4 Antivirus and OS integration

- Sign every binary (including the browser host and uninstaller). Submit early
  builds to Microsoft for reputation; avoid UPX/packers; stable install path.
- Windows Defender: no exclusion requests; instead ensure the temp directory
  is inside the user profile and files are written normally (no memory-only
  tricks).
- Antivirus hook: after completion, run a configured scanner (`MpCmdRun.exe
  -Scan -ScanType 3 -File <path>` or a user command), capture exit code, and
  mark "scanned"/"threat found"; never auto-delete without confirmation.
- Power management: prevent sleep during active downloads (opt-in), resume
  after wake, recompute ETA, and detect network changes to pause/resume.
- Metered connections: detect (Windows `NetworkCostType`) and honor "pause on
  metered network."

---

## 14. Testing and quality engineering

### 14.1 Deterministic test server (build this first)

A Rust test harness (in `drift-testkit`) that serves files over HTTP/1.1,
HTTP/2, HTTPS (self-signed CA), FTP, and a SOCKS5/HTTP proxy, with a scenario
DSL:

```yaml
scenario: lying-ranges
  routes:
    /file.bin: { size: 64MiB, ranges: accepted, etag: '"v1"' }
  faults:
    - at: segment=2, after: 1MiB, action: reset
    - at: request=3, action: return-200
    - at: request=5, action: short-body
    - rate: 2MiB/s per connection
```

Required scenarios: range supported/ignored/partial, wrong `Content-Range`,
changing ETag/size, gzip on ranges, chunked without length, 302/307 chains
(same/cross origin), 401 Basic/Digest/NTLM, 407 proxy auth, 429 with
`Retry-After`, 503 storms, slowloris, zero-byte files, 4 GiB+ files (sparse),
UTF-8/percent-encoded filenames, `Content-Disposition` variants, IPv6-only,
TLS 1.2/1.3, expired cert, TLS reset mid-body, FTP passive/active/REST, SFTP
offset reads, and disk-full (small tmpfs).

### 14.2 Invariant and property tests

- **Byte-identity**: for every scenario, final file hash == source hash.
- **Resume idempotence**: pause/resume at N random points yields the same hash.
- **Bitmap consistency**: completed blocks ⊆ file, no block marked done without
  matching bytes (verified by hashing block ranges).
- **No orphan state**: after cancel+remove, job dir and DB rows are gone.
- **Scheduler determinism**: property-test cron evaluation across DST boundaries.
- **URL/filename fuzzing**: `cargo-fuzz` targets for URL normalization, header
  parsing, manifest (m3u8/MPD) parsers, and native-messaging frames.

### 14.3 Crash and chaos testing

- `DRIFT_FAULT=write:1234:abort` / `sync:abort` hooks compile only in test
  builds; loop over thousands of kill points and assert recovery.
- Kill -9 during: probe, first write, split, bitmap rename, publish rename,
  checksum, unzip preview, DB migration.
- Simulate power loss with a FUSE/overlay layer that reorders writes (Linux);
  on Windows use a VM snapshot loop.
- Network chaos: `tc netem` (loss 1–5%, 100 ms jitter, duplication), proxy
  flapping, DNS failure, captive portal.

### 14.4 Test matrix

| Axis | Values |
|---|---|
| OS | Windows 11 23H2/24H2, Windows 10 22H2, Ubuntu 22.04/24.04, Fedora 40, macOS 14/15 |
| Arch | x86_64, arm64 |
| FS | NTFS, ReFS (smoke), ext4, btrfs, APFS, exFAT, SMB share |
| Browser | Chrome, Edge, Firefox, Brave, Opera |
| Network | direct, HTTP proxy, SOCKS5, VPN, IPv6-only, metered |
| Locale | en, de, ar (RTL), ja, hi, pt-BR |
| Scale | 1 job, 100 jobs, 10k history rows, 32 connections |

### 14.5 UI and accessibility

- `egui_kittest` for snapshot/interaction tests of key flows; golden images
  per theme and locale.
- Manual accessibility pass with NVDA (Windows), Orca (Linux), VoiceOver
  (macOS) before 1.0; keyboard-only run-through of every dialog.
- Localization CI: missing keys fail the build; pseudo-locale (long strings,
  RTL) screenshot review.

### 14.6 Benchmarks and budgets

| Metric | Target | Measurement |
|---|---|---|
| Throughput, 1 Gbps LAN, 8 conns | ≥ 900 Mbps | `drift` vs `curl`/`aria2` on same file |
| Throughput, 100 Mbps WAN sim | ≥ 85 Mbps | netem 40 ms RTT, 0.5% loss |
| CPU per 100 Mbps | < 3% of one core | `pidstat`/ETW |
| RAM, 5 jobs | < 120 MB | RSS after 10 min |
| RAM, 50 jobs | < 250 MB | RSS |
| Startup (warm) | < 300 ms | trace from exec to first frame |
| UI frame, 10k rows | < 16 ms p95 | frame timing |
| Resume to first byte | < 500 ms | event timeline |
| Crash recovery | < 2 s | launch to queue restored |
| Installer size | < 25 MB | artifact |
| Binary size | < 15 MB | stripped release |

---

## 15. Roadmap and delivery plan

**2027-01-01 review.** The [assignment board](#active-assignments) tracks ownership and the [feature inventory](parity-checklist.md) records focused checks for 78 of 84 items. Browser coverage, login handoff, provider review and assistive technology remain partial. Store approvals require publishers. E20 remains deferred. The [release gates](release-gates.md) track the separate phase exits, including real-site trials and native performance. Phases 5 and 6 still require outside reviews, a beta and launch decisions.

Assumes 4 engineers + 0.5 designer + 0.5 PM, 2-week sprints, no hiring lag.
Parallel tracks are marked; dependencies are explicit.

### Phase 0 — Foundations (weeks 1–6)

**Goal:** replace the engine's structural limits without changing the UI.

- Workspace split (§4.2), `EngineHandle` facade, event stream.
- `drift-store`: SQLite schema + migrations + import of `queue.json`.
- Sparse-file resume + bitmap manifest + crash tests.
- Tokio/hyper client: probe, ranges, validators, retries, stall detection,
  cancellation, per-host limits.
- `drift-testkit` with the top 15 scenarios.
- CI: fmt/clippy/test/deny/fuzz smoke, matrix on 3 OSes.

**Exit:** Drift 0.5 keeps all 0.4 features, passes byte-identity and kill-9
suites, and saturates a 100 Mbps link with fewer than 8 connections.

### Phase 1 — Engine parity (weeks 7–16)

- Dynamic segmentation + work stealing + adaptivity.
- Proxies (HTTP/SOCKS), auth (Basic/Digest/NTLM), cookies/header profiles,
  site logins (keyring).
- FTP/FTPS/SFTP/WebDAV backends.
- Mirrors, checksums, bandwidth limiter + profiles.
- Quota/disk-full handling, collision policies, atomic publish on all OSes.
- Queues, categories, priorities, batch parser + preview.
- Scheduler + completion actions.
- Import/export (JSON/CSV/text/HTML; best-effort IDM list).
- CLI (add/list/pause/resume/import/export) + IPC forwarding.

**Exit:** feature matrix E1–E20, Q1–Q15 green on Linux + Windows; torture suite
green; 10k-job scale test passes.

### Phase 2 — Browser and media (weeks 17–26)

- Extension rewrite (MV3 Chromium + Firefox), popup, context menus, options,
  capture rules, cookie passing, private-mode handling.
- `drift-browser-host` binary + installers for all browser/OS combinations.
- Media detection (network + DOM + manifest), HLS/DASH parsers, live capture.
- Media panel UI, quality picker, mux pipeline, yt-dlp hardening.
- "Download all links" dialog.
- Store submissions (Chrome/Edge/Firefox) + review fixes.

**Exit:** capture success ≥ 98% on a 100-site corpus; HLS/DASH downloads play
end-to-end; no orphan reservations after 1,000 races; store listings approved.

### Phase 3 — Site grabber (weeks 27–34)

- Frontier, normalization, robots, scope/filters, politeness.
- HTML/CSS rewriting, collision-safe paths, zip/WARC export.
- Project wizard + progress/failure UI.
- SSRF and size caps; resumable crawl tests.

**Exit:** mirror 10 real documentation sites to byte-complete offline copies;
resume after kill; no path escapes; crawl obeys configured limits.

### Phase 4 — Desktop parity and polish (weeks 35–42)

- Tray, notifications, sounds, floating window, autostart, close behavior.
- Shell menus (Explorer/Finder/Nautilus), deep links, single instance.
- Full settings surface, themes, DPI, RTL, keyboard map.
- 30-language localization + pseudo-locale CI.
- Windows MSI, macOS DMG (if staffed), Linux DEB/RPM/Flatpak/AppImage.
- Signed auto-update, crash reporting (opt-in), docs site.

**Exit:** design review sign-off; accessibility audit pass; installers on all
three OSes; update from N-1 works and rolls back.

### Phase 5 — Hardening and beta (weeks 43–50)

- Fuzzing (URLs, manifests, frames), chaos matrix, security review
  (internal + external pen test of IPC/API/update).
- Performance tuning against budgets; 10k-row UI; 32-connection soak.
- Bug bash, telemetry-free beta with 200–500 users, support runbooks.
- Legal review (patents, trademark, EULA, privacy), store assets, pricing.
- Release candidate freeze; disaster recovery drill.

**Exit:** zero P0/P1 bugs for 2 consecutive weeks; crash-free sessions ≥ 99.5%
in beta; all acceptance tests green; signed 1.0 artifacts.

### Phase 6 — Launch and post-launch (weeks 51+)

- 1.0 launch (Windows + Linux), staged rollout, status page.
- 6-week bug-fix cadence; then monthly.
- Post-1.0 candidates, in priority order: macOS, torrent/magnet, remote web UI
  GA, headless `driftd`/Docker, plugin API for hosters, mobile PWA, Metalink,
  scheduled cloud offload, password-protected archive handling.

### Critical path and parallelism

```
P0 engine ─┬─ P1 protocols/queues ─┬─ P2 browser/media ─┬─ P4 polish ─ P5 beta
           └─ P0 store/tests ───────┴─ P3 grabber ───────┘
```

- P2 depends on P1's header/cookie/auth model but can start the extension
  shell in week 12.
- P3 depends on the engine (P1) and reuses it; one engineer can start the
  crawler against the 0.5 engine in week 14.
- P4's localization should start by week 20 to avoid a translation crunch.

### Effort summary

| Workstream | Person-weeks | Notes |
|---|---|---|
| Engine + store + tests | 34 | 2 engineers × 17 weeks |
| Protocols/auth/proxy | 12 | overlaps engine |
| Browser + media | 24 | 2 engineers × 12 weeks |
| Grabber | 10 | 1 engineer × 10 weeks |
| UI/UX + platform | 20 | 1 engineer + designer |
| Packaging/update/i18n | 10 | shared |
| QA/security/legal/beta | 14 | 1 QA + contractors |
| **Total** | **~124 person-weeks** | ~31 engineer-months |

At 4 engineers this is ~31 weeks of pure engineering, stretched to ~50 calendar
weeks by review, store latency, and beta. A 3-engineer team should plan 15–18
months; a 6-engineer team can compress to ~9 months but will collide on UI and
test infrastructure.

---

## 16. Team, cost, and operating model

### 16.1 Roles

| Role | FTE | Responsibilities |
|---|---|---|
| Engine engineer | 1.0 | HTTP stack, segmentation, resume, protocols, performance |
| Platform engineer | 1.0 | OS integration, browser host, installers, updates, security |
| UI engineer | 1.0 | egui views, UX flows, accessibility, i18n plumbing |
| Integrations/QA engineer | 1.0 | testkit, media, grabber, CI matrix, release validation |
| Product/design | 0.5 | specs, wireframes, usability tests, store assets |
| Support/community | 0.5 | beta triage, docs, translations coordination |

### 16.2 Budget (rough, 12–14 months)

| Line | Low | High | Notes |
|---|---|---|---|
| Salaries (31 engineer-months, loaded) | $380k | $560k | $12k–18k/month loaded |
| Design/product (6 months) | $40k | $80k | contractor or part-time |
| Legal (FTO, EULA, privacy, trademark) | $20k | $45k | FTO opinion is the big item |
| Security pen test | $15k | $35k | IPC, API, update channel |
| Code signing | $0.5k | $2k | OV/EV certs, Apple developer |
| Infrastructure (CI, CDN, store, docs) | $6k | $15k | GitHub Actions minutes, hosting |
| Localization (30 languages) | $5k | $15k | community + paid review |
| Beta incentives/support | $5k | $15k | gift cards, bug bounties |
| Marketing/launch | $20k | $80k | optional; organic first |
| **Total** | **~$490k** | **~$850k** | Excludes founders' opportunity cost |

Bootstrapped alternative: 2 engineers, 18–20 months, ~$280k–$350k, cut grabber
and macOS from 1.0, monetize earlier with a Pro tier.

Revenue model options:

1. **Freemium**: free core (engine, browser capture, media VOD), Pro $14.95
   lifetime or $9.99/yr (scheduler, grabber, 32 connections, priority support).
2. **Open core**: 0BSD engine + paid UI/integrations; hardest to enforce,
   best trust.
3. **Support/enterprise**: free app, paid SLA and deployment for teams.

Recommendation: freemium with a **lifetime license**, undercutting IDM, plus a
7-day trial of Pro. No ads, no bundleware — that is the differentiator IDM
cannot match without breaking its business model.

---

## 17. Risks and mitigations

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | MV3/browser policy changes break capture | High | High | Abstract detection; ship both MV3 and MV2 builds; store compliance owner; 2-week canary |
| R2 | Antivirus/SmartScreen flags the installer | High | High | Sign early, submit builds, stable paths, no packers, reputation ramp, MSI + winget |
| R3 | YouTube/site legal pressure | Medium | High | Optional user-installed sidecar, no bundled bypass, legal notice, response plan |
| R4 | Patent on segmentation/acceleration | Low–Med | High | FTO review before 1.0; design-around documented; venue-specific launch gating |
| R5 | Server anti-download behavior (token expiry, fingerprinting) | High | Medium | Validator-driven refresh, browser-assisted URL refresh, realistic headers, no evasion claims |
| R6 | Scope creep (torrent, mobile, cloud) | High | High | Explicit non-goals; post-1.0 gate; monthly scope review |
| R7 | Single-maintainer bus factor | Medium | High | Document runbooks, pair on engine, CI-enforced tests, 2-person release approval |
| R8 | Windows testing gap | High | High | Physical + VM matrix from Phase 0; Windows engineer from day one; nightly smoke |
| R9 | Performance regression | Medium | Medium | Benchmarks in CI with budgets; soak tests; flamegraphs each phase |
| R10 | Data loss on upgrade/crash | Low | Critical | Migrations with backups, kill-9 suite, no auto-delete, "repair" state |
| R11 | Store review rejection (permissions) | Medium | Medium | Minimal permissions, privacy policy, single-purpose justification, review buffer |
| R12 | Dependency license/supply-chain issue | Low | High | `cargo-deny`, SBOM, pinned deps, vendoring for critical crates |
| R13 | Translation quality/burnout | Medium | Low | Community repo, paid review for top 10, pseudo-locale CI |
| R14 | Support load after launch | High | Medium | In-app diagnostics bundle, FAQ, known-issues page, tiered triage |

---

## 18. Success metrics

**2027-01-02 measurements.** The latest [600/600 restarts](implementation-status.md#native-recovery-and-browser-confirmation) reached payload in under two seconds across Windows, Ubuntu and macOS. All 4 GiB digests matched. Earlier Windows runs missed the deadline. On hosted Chromium, [100/100 loopback origins](release-gates.md#browser-and-media) completed with no pending reservations. Representative websites remain unmeasured. [20 warm launches](evidence/startup-release-89e6e9f.csv) on a virtual display took 246 ms at the median and 561 ms at p95. [Software rendering](implementation-status.md#visible-scroll-updates) missed the 10,000-row frame target. The remaining beta and business metrics require a user cohort or launch.

**Engineering**

- Crash-free sessions ≥ 99.5% (opt-in reports) and ≥ 99.9% in internal soak.
- Resume success ≥ 99.5% across the torture suite; zero data-loss reports.
- Capture success ≥ 98% on the 100-site corpus; reservation leaks = 0.
- Throughput ≥ 90% of a reference `aria2c -x16` on the same host/file.
- p95 UI frame < 16 ms with 10k rows; startup < 300 ms.

**Product**

- Time from click to queue entry < 1.5 s (browser capture, warm app).
- First-run to first completed download < 3 minutes, no docs needed.
- Settings-to-feature coverage: 100% of §3.7 implemented with tests.
- Localization coverage ≥ 95% of UI strings in 30 languages.

**Business**

- 10k installs in the first 90 days (organic + stores).
- 3–5% free→Pro conversion; < 5% refund rate.
- Support first-response < 24 h; median resolution < 3 days.
- NPS ≥ 40 among beta users.

---

## 19. Migration map from Drift 0.4.0

| Current | Target | Concrete change |
|---|---|---|
| `src/transfer.rs` (`download`, `ranged`, `Segment`, `stream`, `publish`) | `drift-engine` + `drift-http` | Keep `validate_url`, `safe_name`, `disposition_filename`, `filename`; replace part files with `SegmentSink` + bitmap; add retries/validators/proxies; move atomic publish to `drift-store::publish` |
| `src/queue.rs` (`Job`, `Status`, `Settings`, `Inner`, worker threads) | `drift-core` types + `drift-store` + `drift-engine::Scheduler` | Split domain from persistence; SQLite repositories; status enum extended (`NeedsRepair`, `Verifying`, `Extracting`); settings become a typed config with migration |
| `src/browser.rs` (native host, `Bridge`, Unix socket) | `drift-ipc` + `drift-browser-host` | Move framed JSON to shared crate; add Windows named pipe + macOS socket; version the protocol; add reserve/release/media/refresh messages |
| `src/video.rs` (`youtube_host`, `run_provider`) | `drift-media::ytdlp` | Keep URL normalization; add `-J` probe, timeouts, kill tree, allowlisted path, version check |
| `src/clipboard.rs` | `drift-platform::clipboard` | Add native listeners; keep polling fallback |
| `src/ui.rs` (single `Drift` app) | `drift-ui` views + view-models | Extract `JobsView`, `Sidebar`, `DetailsPane`, dialogs; add virtualized table, theme, i18n; no engine calls from paint code |
| `src/tests.rs` (500 lines, inline) | `drift-testkit` + integration tests | Keep existing cases; add scenario server, invariants, crash points |
| `queue.json` | SQLite + one-time importer | Import on first run, back up `queue.json.bak`, map partials by validator, mark incompatible as `NeedsRepair` |
| `packaging/build-deb.sh` | CI release pipeline | Add RPM/Flatpak/AppImage; Windows MSI; macOS DMG; signing + SBOM |

**Compatibility promise:** 0.4 queues and resumable partials must survive the
upgrade. If a partial cannot be validated, keep the bytes and offer a manual
"restart" rather than deleting.

---

## 20. Acceptance test catalog (release gate)

Each item is automated unless marked *manual*. A release cannot ship with an
open P0/P1 item.

**Engine**

1. Byte-identical result for 1 MiB, 4 GiB, and 20 GiB sparse files.
2. Kill -9 at 200 random points → resume → identical SHA-256, ≤ 2 s recovery.
3. Server ignores Range → single-stream fallback, no corruption, clear notice.
4. ETag changes between probe and fetch → restart once, then succeed.
5. Wrong `Content-Range` / short body / gzip-on-range → detected, restarted.
6. 401 Basic, Digest, NTLM; 407 proxy auth; credentials never logged.
7. HTTP proxy, SOCKS5, and PAC (best effort) pass the same suite.
8. 32 connections on a 1 Gbps host; per-host cap enforced under 10 jobs.
9. Bandwidth limit accuracy ±10% at 100 KiB/s, 1 MiB/s, 10 MiB/s.
10. Disk full → all jobs pause, toast, resume after space is freed.
11. Mirror failover: primary 500s, secondary completes identical bytes.
12. Checksum mismatch → job fails with expected/actual, file retained.
13. Resume across reboot and across app upgrade.
14. FTP/FTPS/SFTP/WebDAV resume and publish.

**Browser/media**

15. 100-site capture corpus ≥ 98 accepted, zero orphan reservations.
16. Chrome/Edge/Firefox/Brave: cancel race, app-closed launch, incognito skip.
17. HLS VOD with AES-128, byte-range segments, discontinuities → playable MP4.
18. DASH with SegmentTemplate/Timeline and separate audio → muxed MP4.
19. Widevine/PlayReady stream → explicit refusal, nothing downloaded.
20. Live HLS capture capped and remuxed on stop.
21. "Download all links" filters produce the expected set.
22. Extension upgrade from 0.4 protocol → graceful version negotiation.

**Grabber**

23. Mirror 10 documentation sites; offline copy opens with working links/CSS.
24. SSRF guard blocks `127.0.0.1`, `169.254.169.254`, `[::1]`.
25. Kill during crawl → resume without refetching completed pages (ETag/hash).
26. Path collisions, Unicode names, and long paths stay inside output root.

**Product/platform**

27. Installer on clean Windows 11/Ubuntu 24.04/macOS 15; uninstall leaves no
    services; portable mode writes only under `./data`.
28. Update N-1 → N preserves queue and settings; signature failure aborts.
29. Scheduler across DST and sleep/wake runs exactly once.
30. 10k-row history scrolls at 60 fps; search < 100 ms.
31. Screen-reader pass of add/pause/remove flows *(manual)*.
32. 30 locales render without truncation; RTL layout correct *(manual)*.

---

## 21. First 30 days (concrete starting tasks)

**Week 1**

- Create the workspace and move modules without behavior changes; keep `cargo
  test` green. Add `rust-toolchain.toml`, CI on Linux + Windows.
- Write `drift-core` types (Job, Status, SourceInfo, errors, events) and freeze
  the IPC protocol v2 draft.
- Stand up `drift-testkit` with a hyper server: fixed-size file, range support,
  ETag, one fault (reset after N bytes).

**Week 2**

- Implement `SegmentSink` + bitmap manifest + sparse file; port the current
  downloader behind the new trait; pass byte-identity and one kill-9 test.
- Add SQLite schema v1 and the `queue.json` importer with a round-trip test.

**Week 3**

- Replace `ureq` with `reqwest`/hyper; add probe, validators, retry
  classification, cancellation, and per-host semaphore.
- Extend testkit: ignored ranges, wrong `Content-Range`, gzip, 401, 429.

**Week 4**

- Dynamic segmentation v1 (split + work stealing) with a benchmark harness
  comparing 1/2/4/8/16 connections on a rate-limited local server.
- Draft the Windows browser-host registration and named-pipe transport; spike
  a Windows VM in CI.

**Definition of phase-0 demo:** the 0.5 engine downloads a 4 GiB file over a
flaky local server, survives three kill -9s, resumes in under 2 s, and reaches
≥ 90% of link rate with 8 connections — all visible in a minimal debug UI.

---

## 22. Open decisions (need owners before Phase 1)

1. **Windows-first or Linux-first launch?** Parity claims require Windows, but
   the existing audience is Linux. Recommendation: Linux beta through Phase 4,
   Windows 1.0 launch.
2. **UI endgame**: egui through 1.0, then evaluate a native shell (Tauri/Qt) for
   2.0. Decide by week 30 based on design-review feedback.
3. **Pro feature line**: scheduler + grabber + 32 connections, or grabber only?
   Affects free-tier value and support load.
4. **macOS in 1.0?** Costs ~8 engineer-weeks (notarization, AppKit integration,
   Sparkle). Recommendation: post-1.0 unless a macOS engineer is hired.
5. **Torrent**: post-1.0, or partner with an existing engine? Recommendation:
   post-1.0, isolated optional component.
6. **yt-dlp**: keep as optional sidecar (recommended) vs remove entirely.
7. **Telemetry**: stay opt-in-only, or add anonymous aggregate performance
   metrics? Recommendation: opt-in only; it is a marketing asset.
8. **License**: 0BSD core + proprietary Pro vs fully open. Recommendation:
   open core, paid convenience.

---

## 23. What not to copy from IDM

- Ad-supported installer and bundled offers.
- IE-era UI density and modal-heavy flows.
- Registry sprawl and machine-wide install requirements.
- Silent browser extension behavior with no visible capture indicator.
- Fragile site-specific hacks that break weekly and are invisible to users.
- Windows-only lock-in.

The winning combination is IDM's **reliability and breadth**, delivered with
modern UX, cross-platform support, transparent capture, and no dark patterns.

---

## Appendix A — Glossary

| Term | Meaning |
|---|---|
| Segment / part | A contiguous byte range fetched by one connection |
| Dynamic segmentation | Splitting an in-flight segment to add parallelism |
| Strong validator | ETag (not `W/`) or Last-Modified used to prove identity across requests |
| Sparse file | File with holes; unwritten ranges consume no disk blocks |
| Bitmap manifest | Per-64 KiB-block completion map enabling crash-safe resume |
| Range support | Server honors `Range` with `206` and correct `Content-Range` |
| Mirror | Alternate URL serving identical bytes |
| HLS / DASH | HTTP adaptive streaming manifest formats |
| MV3 | Chrome Manifest V3 extension platform |
| Native messaging | Browser↔desktop stdio protocol with length-prefixed JSON |
| Capture | Taking over a browser download |
| Grabber | Recursive site download with offline rewriting |
| Validator refresh | Re-resolving an expired signed URL via the browser |

## Appendix B — Reference reading

- RFC 9110 (HTTP semantics), RFC 9111 (caching), RFC 7233 (ranges), RFC 6266
  (Content-Disposition), RFC 8216 (HLS), ISO/IEC 23009-1 (DASH).
- Chrome Native Messaging and `downloads` API docs; Firefox WebExtensions
  native messaging docs.
- SQLite WAL and `PRAGMA synchronous` documentation.
- `reqwest`, `hyper`, `tokio`, `rustls`, `egui`, `rusqlite`, `keyring`,
  `suppaftp`, `russh` crate docs.
- IDM's public feature list and options documentation (for parity checks only;
  no code or assets copied).

---

*End of plan. Living document: update §15 weekly, §18 monthly, and record
architecture decisions as ADRs in `docs/adr/`.*




