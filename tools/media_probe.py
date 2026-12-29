"""Generate synthetic test video locally, then exercise both adaptive formats."""

from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
import functools
import json
import os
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
    full = (work / "encrypted.m3u8").read_text()
    (work / "live.m3u8").write_text(full[: full.rindex("#EXTINF")])
    requests = []

    class Handler(SimpleHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/redirect/playlist.m3u8":
                self.send_response(302)
                self.send_header("Location", "/encrypted.m3u8")
                self.end_headers()
                return
            if self.path == "/live.m3u8" and self.path in requests:
                (work / "live.m3u8").write_text(full.replace("#EXT-X-ENDLIST", ""))
            super().do_GET()

        def log_message(self, *args):
            requests.append(self.path)

    with ThreadingHTTPServer(
        ("127.0.0.1", 0), functools.partial(Handler, directory=d)
    ) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        for name in [
            "encrypted.m3u8",
            "redirect/playlist.m3u8",
            "live.m3u8",
            "separate.mpd",
            "protected.mpd",
        ]:
            url = f"http://127.0.0.1:{server.server_port}/{name}"
            result = subprocess.run(
                [binary, "add", url, "--stream", "--folder", d]
                + (["--record-seconds", "4"] if name == "live.m3u8" else []),
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            output = work / Path(name).with_suffix(".mp4").name
            if name == "protected.mpd":
                assert (
                    result.returncode
                    and "DRM" in result.stderr
                    and not output.exists()
                    and "/never.mp4" not in requests
                ), result
                print("Protected manifest refused before media fetch")
                continue
            assert result.returncode == 0, result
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
            assert 3.9 <= float(info["format"]["duration"]) <= 4.3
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
