"""Generate synthetic test video locally, then exercise both adaptive formats."""

from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
import functools
import json
import os
import re
import subprocess
import threading

binary = Path(__file__).resolve().parents[1] / "target/debug/drift"
if binary.with_name("drift.portable").exists():
    raise SystemExit("Use a non-portable test build")
with TemporaryDirectory() as d:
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
    (work / "protected.mpd").write_text(
        '<MPD><Period><ContentProtection schemeIdUri="urn:uuid:edef8ba9"/><BaseURL>never.mp4</BaseURL></Period></MPD>'
    )
    (work / "playready.mpd").write_text(
        '<MPD><Period><ContentProtection schemeIdUri="urn:uuid:9a04f079-9840-4286-ab92-e65be0885f95"/><BaseURL>never.mp4</BaseURL></Period></MPD>'
    )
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

    def sliding(offset):
        return re.sub(
            r"#EXT-X-MEDIA-SEQUENCE:\d+", f"#EXT-X-MEDIA-SEQUENCE:{offset}", header
        ) + "".join("#EXTINF:" + c for c in chunks[offset : offset + 4])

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
            if self.path == "/restart.m3u8":
                if self.path in requests and not restarted.is_set():
                    ready_to_kill.set()
                    restarted.wait(15)
                    return
                (work / "restart.m3u8").write_text(
                    sliding(min(requests.count(self.path) * 2, 8))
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
            ("protected.mpd", None),
            ("playready.mpd", None),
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
                    manifest == "early.m3u8"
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
            "restart.m3u8",
            "early.m3u8",
            "separate.mpd",
            "protected.mpd",
            "playready.mpd",
        ]:
            before = len(requests)
            url = f"http://127.0.0.1:{server.server_port}/{name}"
            if name == "restart.m3u8":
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
                (marker,) = work.rglob("recording.json")
                cursor = json.loads(marker.read_text())
                assert cursor["next"] == 4 and cursor["elapsed"] == 4, cursor
                with (marker.parent / "track0.bin").open("ab") as track:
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
                    + (["--record-seconds", "12"] if name == "moving.m3u8" else [])
                    + (["--max-height", "90"] if name == "quality.m3u8" else []),
                    env=env,
                    capture_output=True,
                    text=True,
                    timeout=30,
                )
            output = work / Path(name).with_suffix(".mp4").name
            if name in ("protected.mpd", "playready.mpd"):
                assert (
                    result.returncode
                    and "DRM" in result.stderr
                    and not output.exists()
                    and "/never.mp4" not in requests
                ), result
                print("Protected manifest refused before media fetch")
                continue
            assert result.returncode == 0, result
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
                "restart.m3u8": 12,
            }.get(name, 4)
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
        server.shutdown()
