"""Generate synthetic test video locally, then exercise both adaptive formats."""

from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
import argparse
import functools
import json
import os
import re
import subprocess
import threading
import xml.etree.ElementTree as ET

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--binary",
    type=Path,
    default=Path(__file__).resolve().parents[1]
    / "target/debug"
    / ("drift.exe" if os.name == "nt" else "drift"),
    help="Drift executable to test (defaults to the debug build)",
)
parser.add_argument(
    "--reset-seconds",
    type=int,
    choices=(12, 120),
    default=12,
    help="Live recording duration with timestamp resets every four seconds",
)
args = parser.parse_args()
binary = args.binary.resolve(strict=True)
reset_seconds = args.reset_seconds
if not binary.is_file():
    parser.error("Expected a Drift executable")
print(f"Testing adaptive media with {binary}", flush=True)
if binary.with_name("drift.portable").exists():
    raise SystemExit("Use a non-portable test build")
with TemporaryDirectory() as d, TemporaryDirectory() as helpers:
    work = Path(d)
    env = dict(os.environ, HOME=d, XDG_DATA_HOME=d, LOCALAPPDATA=d, USERPROFILE=d)
    base = [
        "ffmpeg",
        "-nostdin",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x90:rate=10",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=r=48000:cl=stereo",
        "-t",
        "4",
        "-c:v",
        "libx264",
        "-threads",
        "1",
        "-g",
        "10",
        "-sc_threshold",
        "0",
        "-c:a",
        "aac",
    ]
    (work / "key").write_bytes(os.urandom(16))
    (work / "keys.txt").write_text("key\nkey\n")
    subprocess.run(
        base
        + [
            "-f",
            "hls",
            "-hls_time",
            "1",
            "-hls_key_info_file",
            "keys.txt",
            "encrypted.m3u8",
        ],
        cwd=d,
        check=True,
    )
    subprocess.run(
        base
        + ["-f", "dash", "-seg_duration", "1", "-use_timeline", "1", "separate.mpd"],
        cwd=d,
        check=True,
    )

    # Derive the expected byte ranges independently of the sidx references:
    # inspect the top-level MP4 box boundaries of each synthetic track.
    indexed = {}
    index_requests = []
    expected_ranges = []
    representations = []
    for kind, flag in [("video", "-an"), ("audio", "-vn")]:
        filename = f"indexed-{kind}.mp4"
        subprocess.run(
            base
            + [
                flag,
                "-movflags",
                "+frag_keyframe+empty_moov+default_base_moof+global_sidx",
                "-frag_duration",
                "1000000",
                filename,
            ],
            cwd=d,
            check=True,
        )
        data = (work / filename).read_bytes()
        key = "/" + filename
        indexed[key] = data
        boxes = []
        offset = 0
        while offset < len(data):
            length = int.from_bytes(data[offset : offset + 4], "big")
            assert 8 <= length <= len(data) - offset
            boxes.append((data[offset + 4 : offset + 8], offset, offset + length - 1))
            offset += length
        [(start, end)] = [(a, b) for tag, a, b in boxes if tag == b"sidx"]
        expected_ranges += [(key, start, end), (key, 0, start - 1)]
        fragments = [
            (key, a, boxes[i + 1][2])
            for i, (tag, a, _) in enumerate(boxes)
            if tag == b"moof" and boxes[i + 1][0] == b"mdat"
        ]
        assert len(fragments) >= 4
        expected_ranges.extend(fragments)
        height = 'height="90"' if kind == "video" else ""
        representations.append(
            f'<AdaptationSet contentType="{kind}"><Representation id="{kind}" {height}>'
            f'<BaseURL>{filename}</BaseURL><SegmentBase indexRange="{start}-{end}">'
            f'<Initialization range="0-{start-1}"/></SegmentBase></Representation></AdaptationSet>'
        )
    (work / "indexed.mpd").write_text(
        '<MPD mediaPresentationDuration="PT4S"><Period>'
        + "".join(representations)
        + "</Period></MPD>"
    )

    def dash_window(index):
        # Reuse real FFmpeg segments. Each rendition has its own timescale
        # and the last audio segment can be shorter than the video segment.
        root = ET.parse(work / "separate.mpd").getroot()
        if index < 2:
            root.set("type", "dynamic")
            root.set("minimumUpdatePeriod", "PT0.5S")
            root.attrib.pop("mediaPresentationDuration", None)
        for template in root.iterfind(".//{*}SegmentTemplate"):
            timeline = template.find("{*}SegmentTimeline")
            pos = 0
            segments = []
            for entry in list(timeline):
                pos = int(entry.get("t", pos))
                step = int(entry.get("d"))
                for _ in range(1 + int(entry.get("r", 0))):
                    segments.append((pos, step))
                    pos += step
            timeline.clear()
            template.set("startNumber", str(1 + index))
            for start, length in segments[index : index + 2 if index < 2 else None]:
                ET.SubElement(timeline, entry.tag, t=str(start), d=str(length))
        return ET.tostring(root)

    (work / "preview.mpd").write_bytes(dash_window(0))
    protected = {
        "protected.mpd": '<MPD><Period><ContentProtection schemeIdUri="urn:uuid:edef8ba9"/><BaseURL>never.mp4</BaseURL></Period></MPD>',
        "playready.mpd": '<MPD><Period><ContentProtection schemeIdUri="urn:uuid:9a04f079-9840-4286-ab92-e65be0885f95"/><BaseURL>never.mp4</BaseURL></Period></MPD>',
        "default-key.mpd": '<MPD xmlns:cenc="urn:mpeg:cenc:2013"><Period><AdaptationSet cenc:default_KID="00000000-0000-0000-0000-000000000000"/></Period></MPD>',
        "sample.m3u8": '#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI="never.key"\n#EXTINF:1,\nnever.ts\n#EXT-X-ENDLIST\n',
        "session.m3u8": '#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI="never.key"\n#EXT-X-STREAM-INF:BANDWIDTH=10000\nnever.m3u8\n',
        "fairplay.m3u8": '#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,KEYFORMAT="com.apple.streamingkeydelivery",URI="never.key"\n#EXTINF:1,\nnever.ts\n#EXT-X-ENDLIST\n',
    }
    for name, body in protected.items():
        (work / name).write_text(body)
    long_video = base.copy()
    long_video[long_video.index("-t") + 1] = "12"
    subprocess.run(
        long_video
        + ["-f", "hls", "-hls_time", "1", "-hls_list_size", "0", "window.m3u8"],
        cwd=d,
        check=True,
    )
    window = (work / "window.m3u8").read_text()
    header, *chunks = window.split("#EXTINF:")
    assert len(chunks) == 12

    # Independently timed four-second periods. The first packet of each starts
    # at the same transport timestamp, even though sequence numbers advance.
    for index in range(reset_seconds):
        (work / f"reset{index}.ts").write_bytes(
            (work / f"window{index%4}.ts").read_bytes()
        )

    def sliding(offset, *, changed=False, reset=False):
        periods = range(4, reset_seconds, 4) if reset else (3, 7)
        length = reset_seconds if reset else len(chunks)
        first = sum(i < offset for i in periods)
        result = re.sub(
            r"#EXT-X-MEDIA-SEQUENCE:\d+", f"#EXT-X-MEDIA-SEQUENCE:{offset}", header
        )
        result += f"#EXT-X-DISCONTINUITY-SEQUENCE:{first}\n"
        for index in range(offset, min(offset + 4, length)):
            if index in periods:
                result += "#EXT-X-DISCONTINUITY\n"
            if reset:
                result += f"#EXTINF:1.000000,\nreset{index}.ts\n"
            else:
                result += "#EXTINF:" + chunks[index]
        if changed:
            result = result.replace("window3.ts", "replaced.ts")
        return result

    (work / "capped.m3u8").write_text(sliding(0))
    limit_kib = (
        sum((work / f"window{i}.ts").stat().st_size for i in range(2)) + 1023
    ) // 1024
    full = (work / "encrypted.m3u8").read_text()
    # Repack the original encrypted segments into one addressable resource.
    # Keep every key and IV directive. The third segment marks a new period.
    packed = bytearray()
    ranged = []
    count = 0
    ranges = []
    for line in full.splitlines():
        if line.startswith("#EXT-X-VERSION:"):
            line = "#EXT-X-VERSION:4"
        if line.startswith("#EXTINF") and count == 2:
            ranged.append("#EXT-X-DISCONTINUITY")
        if line.endswith(".ts"):
            part = (work / line).read_bytes()
            start = len(packed)
            packed.extend(part)
            ranges.append((start, len(packed) - 1))
            ranged.append(
                f"#EXT-X-BYTERANGE:{len(part)}" + ("@0" if count == 0 else "")
            )
            line = "bundle.ts"
            count += 1
        ranged.append(line)
    assert count == 4
    (work / "ranges.m3u8").write_text("\n".join(ranged) + "\n")
    observed = []
    (work / "live.m3u8").write_text(full[: full.rindex("#EXTINF")])
    requests = []
    in_flight = threading.Event()
    release = threading.Event()
    ready_to_kill = threading.Event()
    restarted = threading.Event()
    assert "encrypted3.ts" in full
    (work / "early.m3u8").write_text(
        full.replace("#EXT-X-ENDLIST", "").replace("encrypted3.ts", "in-flight.ts")
    )

    (work / "quality.m3u8").write_text(
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000,RESOLUTION=1280x720\nnever.m3u8?token=private-preview\n"
        "#EXT-X-STREAM-INF:BANDWIDTH=120000,RESOLUTION=160x90\nencrypted.m3u8\n"
    )

    class Handler(SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/in-flight.ts":
                self.send_response(200)
                self.send_header("Content-Length", "100000")
                self.end_headers()
                self.wfile.write(b"unfinished")
                in_flight.set()
                release.wait(15)
                return
            if self.path in indexed:
                header = re.fullmatch(
                    r"bytes=(\d+)-(\d+)", self.headers.get("Range", "")
                )
                if not header:
                    self.send_error(416)
                    return
                start, end = map(int, header.groups())
                entry = (self.path, start, end)
                index_requests.append(entry)
                if entry not in expected_ranges:
                    self.send_error(416)
                    return
                data = indexed[self.path]
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{len(data)}")
                self.send_header("Content-Length", str(end - start + 1))
                self.end_headers()
                self.wfile.write(data[start : end + 1])
                return
            if self.path == "/bundle.ts":
                header = re.fullmatch(
                    r"bytes=(\d+)-(\d+)", self.headers.get("Range", "")
                )
                if not header:
                    self.send_error(416)
                    return
                start, end = map(int, header.groups())
                if (start, end) not in ranges:
                    self.send_error(416)
                    return
                observed.append((start, end))
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{len(packed)}")
                self.send_header("Content-Length", str(end - start + 1))
                self.end_headers()
                self.wfile.write(packed[start : end + 1])
                return
            if self.path == "/redirect/playlist.m3u8":
                self.send_response(302)
                self.send_header("Location", "/encrypted.m3u8")
                self.end_headers()
                return
            if self.path in ("/restart.m3u8", "/continued.mpd"):
                if self.path in requests and not restarted.is_set():
                    ready_to_kill.set()
                    restarted.wait(15)
                    return
            if self.path in ("/dynamic.mpd", "/continued.mpd"):
                (work / self.path[1:]).write_bytes(
                    dash_window(requests.count(self.path))
                )
            if self.path == "/restart.m3u8":
                (work / "restart.m3u8").write_text(
                    sliding(min(requests.count(self.path) * 2, 8))
                )
            if self.path == "/changed.m3u8":
                changed = self.path in requests
                (work / "changed.m3u8").write_text(
                    sliding(2 if changed else 0, changed=changed)
                )
            if self.path == "/reset.m3u8":
                (work / "reset.m3u8").write_text(
                    sliding(
                        min(requests.count(self.path) * 2, reset_seconds - 4),
                        reset=True,
                    )
                )
            if self.path == "/moving.m3u8":
                (work / "moving.m3u8").write_text(
                    sliding(min(requests.count(self.path) * 2, 8))
                )
            if self.path == "/live.m3u8" and self.path in requests:
                (work / "live.m3u8").write_text(full.replace("#EXT-X-ENDLIST", ""))
            super().do_GET()

        def log_message(self, *args):
            requests.append(self.path)

    with ThreadingHTTPServer(
        ("127.0.0.1", 0), functools.partial(Handler, directory=d)
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for manifest, heights in [
            ("quality.m3u8", [720, 90]),
            ("early.m3u8", []),
            ("separate.mpd", [90]),
            ("indexed.mpd", [90]),
            ("preview.mpd", [90]),
            *((name, None) for name in protected),
        ]:
            before = len(requests)
            result = subprocess.run(
                [
                    binary,
                    "inspect-stream",
                    f"http://127.0.0.1:{server.server_port}/{manifest}",
                    "--json",
                ],
                env=env,
                text=True,
                capture_output=True,
                timeout=10,
            )
            assert requests[before:] == [
                "/" + manifest
            ], "A preview fetched more than the manifest"
            assert "private-preview" not in result.stdout + result.stderr
            if heights is None:
                assert result.returncode and "DRM" in result.stderr
            else:
                assert result.returncode == 0, result
                assert json.loads(result.stdout)["heights"] == heights, result
                assert json.loads(result.stdout)["live_playlist"] == (
                    manifest in ("early.m3u8", "preview.mpd")
                )
        print(
            "Verified manifest-only HLS and DASH previews, advertised heights and protection checks"
        )
        for name in [
            "quality.m3u8",
            "encrypted.m3u8",
            "ranges.m3u8",
            "redirect/playlist.m3u8",
            "live.m3u8",
            "capped.m3u8",
            "moving.m3u8",
            "reset.m3u8",
            "restart.m3u8",
            "early.m3u8",
            "separate.mpd",
            "indexed.mpd",
            "dynamic.mpd",
            "continued.mpd",
            "changed.m3u8",
            *protected,
        ]:
            before = len(requests)
            url = f"http://127.0.0.1:{server.server_port}/{name}"
            if name in ("restart.m3u8", "continued.mpd"):
                ready_to_kill.clear()
                restarted.clear()
                process = subprocess.Popen(
                    [binary, "add", url, "--record-seconds", "12", "--folder", d],
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                try:
                    assert ready_to_kill.wait(10), "no second window requested"
                finally:
                    if process.poll() is None:
                        process.kill()
                    process.wait(timeout=5)
                    restarted.set()
                if name == "restart.m3u8":
                    (marker,) = work.rglob("recording.json")
                    cursor = json.loads(marker.read_text())
                    assert cursor["next"] == 4 and cursor["elapsed"] == 4, cursor
                else:
                    markers = list(work.rglob("*.dash.json"))
                    assert len(markers) == 2, markers
                    marker = markers[0]
                    for m in markers:
                        cursor = json.loads(m.read_text())
                        assert 0 < cursor["elapsed"] <= 2 and cursor["bytes"], cursor
                for path in marker.parent.glob("track*.bin"):
                    with path.open("ab") as track:
                        track.write(b"uncommitted next segment")
                jobs = json.loads(
                    subprocess.check_output(
                        [binary, "list", "--json"], env=env, timeout=5
                    )
                )["jobs"]
                job = next(job for job in jobs if job["url"] == url)
                result = subprocess.run(
                    [binary, "resume", job["id"]],
                    env=env,
                    text=True,
                    capture_output=True,
                    timeout=30,
                )
            elif name == "early.m3u8":
                process = subprocess.Popen(
                    [binary, "add", url, "--record-seconds", "60", "--folder", d],
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                try:
                    assert in_flight.wait(10), "did not begin fourth segment"
                    jobs = json.loads(
                        subprocess.check_output(
                            [binary, "list", "--json"], env=env, timeout=5
                        )
                    )["jobs"]
                    job = next(job for job in jobs if job["url"] == url)
                    subprocess.run(
                        [binary, "finish-recording", job["id"]],
                        env=env,
                        check=True,
                        timeout=5,
                        capture_output=True,
                    )
                    stdout, stderr = process.communicate(timeout=8)
                    result = subprocess.CompletedProcess(
                        process.args, process.returncode, stdout, stderr
                    )
                finally:
                    release.set()
                    if process.poll() is None:
                        process.kill()
                        process.wait()
            else:
                result = subprocess.run(
                    [binary, "add", url, "--stream", "--folder", d]
                    + (["--record-seconds", "4"] if name == "live.m3u8" else [])
                    + (
                        ["--record-seconds", "60", "--record-kib", str(limit_kib)]
                        if name == "capped.m3u8"
                        else []
                    )
                    + (
                        [
                            "--record-seconds",
                            str(reset_seconds if name == "reset.m3u8" else 12),
                        ]
                        if name in ("moving.m3u8", "reset.m3u8", "changed.m3u8")
                        else []
                    )
                    + (
                        ["--record-seconds", "8", "--max-height", "90"]
                        if name == "dynamic.mpd"
                        else []
                    )
                    + (["--max-height", "90"] if name == "quality.m3u8" else []),
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=reset_seconds + 30 if name == "reset.m3u8" else 30,
                )
            output = work / Path(name).with_suffix(".mp4").name
            if name == "changed.m3u8":
                assert result.returncode and not output.exists(), result
                entries = requests[before:]
                assert entries == [
                    "/changed.m3u8",
                    *(f"/window{i}.ts" for i in range(4)),
                    "/changed.m3u8",
                ], entries
                (marker,) = work.rglob("recording.json")
                cursor = json.loads(marker.read_text())
                assert cursor["next"] == 4 and cursor["elapsed"] == 4, cursor
                (track,) = marker.parent.glob("track*.bin")
                assert track.read_bytes() == b"".join(
                    (work / f"window{i}.ts").read_bytes() for i in range(4)
                )
                print(
                    "Changed HLS overlap stopped before appending, retained four verified segments"
                )
                continue
            if name in protected:
                assert (
                    result.returncode
                    and "DRM" in result.stderr
                    and not output.exists()
                    and requests[before:] == ["/" + name]
                ), result
                print(name, "refused before a key or media fetch")
                continue
            assert result.returncode == 0, result
            if name in ("dynamic.mpd", "continued.mpd"):
                entries = requests[before:]
                assert entries.count("/" + name) == 3, entries
                assert sorted(p for p in entries if p.endswith(".m4s")) == sorted(
                    "/" + p.name for p in work.glob("*.m4s")
                ), entries
            if name == "indexed.mpd":
                assert index_requests == expected_ranges, index_requests
                print(
                    f"Verified {len(index_requests)} exact DASH index, initialization and fragment ranges"
                )
            if name == "ranges.m3u8":
                assert sorted(observed) == ranges, observed
            info = json.loads(
                subprocess.check_output(
                    [
                        "ffprobe",
                        "-loglevel",
                        "error",
                        "-show_streams",
                        "-show_format",
                        "-of",
                        "json",
                        output,
                    ]
                )
            )
            assert {s["codec_type"] for s in info["streams"]} == {"video", "audio"}
            expected = {
                "early.m3u8": 3,
                "capped.m3u8": 2,
                "moving.m3u8": 12,
                "reset.m3u8": reset_seconds,
                "restart.m3u8": 12,
            }.get(name, 4)
            if name == "reset.m3u8":
                entries = requests[before:]
                assert (
                    entries.count("/" + name) == 1 + (reset_seconds - 4) // 2
                ), entries
                assert [p for p in entries if p.endswith(".ts")] == [
                    f"/reset{i}.ts" for i in range(reset_seconds)
                ], entries
                frames = json.loads(
                    subprocess.check_output(
                        [
                            "ffprobe",
                            "-v",
                            "error",
                            "-select_streams",
                            "v:0",
                            "-show_entries",
                            "frame=best_effort_timestamp_time",
                            "-of",
                            "json",
                            output,
                        ]
                    )
                )["frames"]
                stamps = [float(f["best_effort_timestamp_time"]) for f in frames]
                assert len(stamps) == reset_seconds * 10 and all(
                    0.08 <= b - a <= 0.12 for a, b in zip(stamps, stamps[1:])
                ), stamps
                print(
                    f"Verified {len(stamps)} frames across {reset_seconds // 4 - 1} HLS timestamp resets",
                    flush=True,
                )
            if name in ("moving.m3u8", "restart.m3u8"):
                entries = requests[before:]
                assert entries.count("/" + name) == 5, entries
                assert [p for p in entries if p.endswith(".ts")] == [
                    f"/window{i}.ts" for i in range(12)
                ], entries
            if name == "capped.m3u8":
                assert "/window3.ts" not in requests[before:]
                print(f"Stopped before exceeding {limit_kib} KiB of staged media")
            assert (
                expected - 0.1 <= float(info["format"]["duration"]) <= expected + 0.3
            ), info["format"]
            subprocess.run(
                [
                    "ffmpeg",
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-xerror",
                    "-i",
                    output,
                    "-f",
                    "null",
                    "-",
                ],
                check=True,
            )
            print(name, info["format"]["duration"], "seconds, video and audio verified")
        # Keep both tracks even on systems that have the helpers installed.
        # The first name is occupied and must survive a retry and a later mux.
        (work / "tracks.mpd").write_bytes((work / "separate.mpd").read_bytes())
        occupied = work / "tracks.video.mp4"
        occupied.write_bytes(b"keep this")
        url = f"http://127.0.0.1:{server.server_port}/tracks.mpd"
        subprocess.run(
            [binary, "add", url, "--keep-tracks", "--folder", d],
            env=env,
            timeout=30,
            check=True,
            capture_output=True,
        )
        jobs = json.loads(
            subprocess.check_output([binary, "list", "--json"], env=env, timeout=5)
        )["jobs"]
        job = next(job for job in jobs if job["url"] == url)
        assert job["status"] == "Unmerged", job
        video = Path(job["path"])
        audio = work / "tracks.audio.m4a"
        assert video.samefile(work / "tracks (1).video.mp4") and audio.is_file()
        assert (
            not (work / "tracks.mp4").exists() and occupied.read_bytes() == b"keep this"
        )
        (saved,) = work.rglob("mux.json")
        for index, (public, kind) in enumerate([(video, "video"), (audio, "audio")]):
            private = saved.parent / f"track{index}.bin"
            assert private.read_bytes() == public.read_bytes()
            assert not public.samefile(private)
            streams = json.loads(
                subprocess.check_output(
                    ["ffprobe", "-v", "error", "-show_streams", "-of", "json", public]
                )
            )["streams"]
            assert [stream["codec_type"] for stream in streams] == [kind]
        before = len(requests)
        (work / "tracks.mpd").unlink()
        subprocess.run(
            [binary, "resume", job["id"]],
            env=env,
            timeout=20,
            check=True,
            capture_output=True,
        )
        assert len(requests) == before and not saved.exists()
        assert (
            occupied.read_bytes() == b"keep this" and video.exists() and audio.exists()
        )
        assert (work / "tracks.mp4").stat().st_size > 0
        print(
            "Verified separate track publication, collision handling and offline merge"
        )
        if os.name != "nt":
            # Report a bogus duration once. Real media tools must be able to
            # finish the same job after the origin becomes unavailable.
            (work / "retry.mpd").write_bytes((work / "separate.mpd").read_bytes())
            stub = Path(helpers) / "ffprobe"
            stub.write_text("#!/bin/sh\necho 999\n")
            stub.chmod(0o700)
            url = f"http://127.0.0.1:{server.server_port}/retry.mpd"
            failed = subprocess.run(
                [binary, "add", url, "--stream", "--folder", d],
                env=dict(env, PATH=str(stub.parent) + os.pathsep + env["PATH"]),
                timeout=30,
                text=True,
                capture_output=True,
            )
            assert (
                failed.returncode and "duration check failed" in failed.stderr
            ), failed
            assert not (work / "retry.mp4").exists()
            (marker,) = work.rglob("mux.json")
            assert len(list(marker.parent.glob("track*.bin"))) == 2
            assert url not in marker.read_text()
            jobs = json.loads(
                subprocess.check_output([binary, "list", "--json"], env=env, timeout=5)
            )["jobs"]
            job = next(job for job in jobs if job["url"] == url)
            before = len(requests)
            (work / "retry.mpd").unlink()
            subprocess.run(
                [binary, "resume", job["id"]],
                env=env,
                timeout=15,
                check=True,
                capture_output=True,
            )
            assert len(requests) == before and not marker.exists()
            subprocess.run(
                [
                    "ffmpeg",
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-xerror",
                    "-i",
                    work / "retry.mp4",
                    "-f",
                    "null",
                    "-",
                ],
                check=True,
            )
            print(
                "Refused incorrect duration and verified offline retry from both saved tracks"
            )
        server.shutdown()
