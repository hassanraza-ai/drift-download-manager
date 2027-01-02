# Capture an authorized video stream

Use this feature only for media you are authorized to save. For a single MP4, install FFmpeg with ffprobe and put both executables on your PATH. Open **Setup and import** to check that Drift can find them. Drift refuses protected streams. It does not acquire licenses or bypass access controls.

## Check available resolutions

Paste one manifest link, choose **Capture HLS or DASH** and click **Check qualities**. Select a maximum height from the advertised choices. A direct media playlist may have no alternative resolutions. Set a recording duration for live HLS media playlists and dynamic DASH manifests.

Run `drift inspect-stream URL --json` for the same check from the command line. It reports the format, advertised heights and whether the root is live. The preview reads only the root manifest, up to 4 MiB, with the chosen connection settings. It cannot verify the availability or protection status of child playlists until capture. A selected height cap excludes variants with unknown heights. A cap below all advertised video heights stops the download.

## Start a capture

Choose **Capture HLS or DASH** when adding a manifest, or select one manifest in the extension's Media list. A maximum height chooses the highest advertised bitrate at or below that height. Leave the desktop limit at zero for the highest available variant. Ordinary file downloads still save the original bytes.

```sh
drift add https://example.org/video/master.m3u8 --stream --max-height 1080
drift add https://example.org/video/movie.mpd --stream
drift add https://example.org/live/channel.mpd --record-seconds 600 --max-height 720
drift add https://example.org/live/channel.m3u8 --record-seconds 600 --record-kib 102400
```

For a live stream, choose a duration from 1 to 7,200 seconds.

- HLS requires a direct **media playlist**. Drift follows media sequence numbers across playlist refreshes.
- DASH requires a dynamic manifest with a single period and a continuous, explicit SegmentTimeline for each selected track. Drift starts at the first listed segment and uses the minimum update period, with a half-second minimum and a five-second default. It finishes when the presentation becomes static or reaches a limit. A gap or a change of representation stops capture. The two tracks share one size limit.

The duration is an upper bound on the sum of complete segments. A 4 GiB payload cap also applies. In the desktop, enter **Live HLS or DASH recording** seconds when adding a stream. Zero selects on-demand mode. To reduce the cap, set **Maximum recorded payload** or use `--record-kib` with a value from 1 to 4,194,304. The example caps the recorded payload at 100 MiB. Drift counts complete media data before FFmpeg packaging. A segment may be fetched and discarded if it cannot fit. The final MP4 size and network usage can differ from this limit.

Select the active job and choose **Finish recording** to save the completed segments early. From another terminal, find the job with `drift list` and run `drift finish-recording JOB_ID`. Drift drops any unfinished segment, synchronizes the last complete prefix and runs FFmpeg. The job reports an error if no media segment has finished yet. Wait for **Completed** before opening the MP4.

**Pause** stops without muxing. After a pause or process interruption, choose **Resume / Retry** while the playlist still includes the last completed segment of each recorded track. Drift verifies the saved bytes, matches that segment in the current playlist and discards any incomplete tail before continuing. Time and size limits include the saved portion. Verification can take a while on large recordings.

During an active HLS recording, Drift checks the last completed segment whenever it reappears in a refreshed playlist. It stops if the sequence moves backward past that segment or if the reference changes. This includes changes to query parameters on signed URLs. A valid discontinuity marker on a new segment can advance the period without changing the previous segment.

If the playlist moved past the saved segment, the source changed, or validation failed, Drift keeps the staged files. Old recordings without a checkpoint cannot be resumed safely. Copy any partial recording you need before choosing **Cancel**, which discards the staged files.

## Save separate audio and video

If a manifest supplies separate video and audio tracks and either helper is missing, Drift saves both and marks the job **Completed (unmerged)**. You can also request this explicitly with `drift add URL --keep-tracks`. This option requires two tracks and cannot be combined with a checksum for the combined file. A stream with one track still needs the helpers.

For MP4 inputs look for `movie.video.mp4` and `movie.audio.m4a` in the destination folder. Other formats can have different suffixes. Unknown containers use `.bin`. Drift numbers the separate files independently on a collision, even when the final MP4 has a different collision policy. Their names appear in the job details. The CLI JSON status is `Unmerged`.

Choose **Resume / Retry** after installing the helpers to create the combined movie. Drift verifies and uses private copies of the tracks so editing a public copy does not alter the merge. Removing the job discards the private copies. The separate files remain available after a merge or removal. Allow room for all three copies during the merge.

## Retry packaging

When all tracks finish, Drift saves their SHA-256 checksums and uses FFmpeg to put them into one MP4. Before publishing, it uses ffprobe to read the output duration. When a duration is available from the manifest or recorded segments, the allowed difference is 0.5%, with a minimum allowance of 0.25 seconds and a maximum of 2 seconds. A missing or nonpositive output duration always fails.

If the stream needs the helpers and one is missing, or if packaging fails, the job stays in **Failed** and keeps its source tracks. Install or fix the tools, restart Drift if you changed PATH, then select **Resume / Retry**. As long as the source, options and saved tracks still match, Drift retries locally. It does not need another request for the manifest or segments. If the saved bytes changed, the job needs repair. Choosing **Cancel** removes staged files.

## Optional video helper

To use the separate YouTube integration, install yt-dlp 2025.11.12 or later and a supported JavaScript runtime outside your download folder. Drift never installs or updates the tool for you. Open **Settings → All downloads** or **Setup and import**, select **Enable YouTube downloads with yt-dlp** and save. The profile setting starts off, including for upgraded profiles. The external tool receives the single video link. Only download videos you have permission to save under the site’s terms.

From the terminal use `drift video-helper status`, `drift video-helper enable` or `drift video-helper disable`. Turning it off blocks new launches, including queued items. Pause an already running job to stop its process.

Drift checks the version, asks for up to 8 MiB of JSON metadata and rejects playlists, live items and protected results. The metadata check has a 90-second deadline. The download has a two-hour deadline and a 64 GiB limit. An unknown-size transfer may temporarily overshoot between checks. Raw provider diagnostics and metadata are not saved in the profile. Download errors use general messages to avoid disclosing temporary links.

## Compatibility

- HLS supports VOD master and media playlists, separate audio renditions, byte ranges, initialization maps, unencrypted segments and standard AES-128 playlists. SAMPLE-AES and nonidentity key formats are refused.
- DASH supports single-period static MPDs, separate audio/video, inherited BaseURL, SegmentTemplate, SegmentTimeline, SegmentList, SegmentBase with an MP4 index and simple whole-file representations. Drift prefers a main role over alternate commentary, then selects by bandwidth within the height limit. A static index range must contain one complete flat sidx box (version 0 or 1, up to 1 MiB). Separate indexes, nested references and overlapping initialization ranges are refused. Live resume checks also bind width, sample aspect ratio and role when advertised. Older recordings with these attributes may require a fresh capture. Dynamic MPDs need the timeline described above. Multiple periods and subtitle selection are not implemented.
- For both formats, segment, playlist, key and redirect targets must stay on the original origin. Multi-CDN playlists can fail. Manifest size is limited to 4 MiB and each media resource to 128 MiB. Partial files remain staged on errors. Muxing uses stream copy into MP4 and cannot convert incompatible codecs.
- A successful stream capture may need roughly twice the final file size for tracks and the muxed file. HTTP file downloads use a separate sparse-file path.

## Local verification

Use `cargo build --locked` and `python3 tools/media_probe.py` with FFmpeg, ffprobe and a build of FFmpeg that includes libx264. The script generates four seconds of test video and silent audio, serves it on loopback and verifies the output duration and both tracks. The range fixture serves four encrypted segments from a single resource and inserts a discontinuity boundary. The test checks each requested offset and decodes the muxed file. Six HLS and DASH protection markers are tested in preview and capture. No key, child manifest or media request may follow a refusal.

The early finish trial holds the fourth segment open with an incomplete body, sends the finish command through IPC, and verifies the three-second MP4 before releasing the test server.


The sliding playlist test serves five overlapping windows of four seconds each. It checks that all twelve media segments arrive exactly once, in order. The size test sets a budget for the first two complete segments, then checks duration and decodes the resulting clip.
