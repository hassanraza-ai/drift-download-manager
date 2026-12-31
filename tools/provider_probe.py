"""Run the optional video provider on synthetic loopback media only."""

from functools import partial
from hashlib import sha256
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread

with TemporaryDirectory() as folder:
    clip = Path(folder) / "clip.mp4"
    subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=10",
            "-t",
            "1",
            "-c:v",
            "mpeg4",
            clip,
        ],
        check=True,
    )
    requests = []

    class Handler(SimpleHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            super().do_GET()

    with ThreadingHTTPServer(
        ("127.0.0.1", 0), partial(Handler, directory=folder)
    ) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            subprocess.run(
                [
                    "cargo",
                    "test",
                    "--locked",
                    "-p",
                    "drift-media",
                    "provider_loopback",
                    "--",
                    "--ignored",
                    "--nocapture",
                ],
                env=dict(
                    os.environ,
                    NO_PROXY="127.0.0.1",
                    no_proxy="127.0.0.1",
                    DRIFT_TEST_VIDEO_PORT=str(server.server_port),
                    DRIFT_TEST_VIDEO_HASH=sha256(clip.read_bytes()).hexdigest(),
                ),
                check=True,
            )
        finally:
            server.shutdown()
        assert len(requests) >= 2 and set(requests) == {"/clip.mp4"}, requests
        print("Verified local metadata check and byte-identical MP4")
