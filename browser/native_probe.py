"""Linux native-host isolation trial. Use xvfb-run -a python3 browser/native_probe.py."""

import argparse
import csv
import os
import tempfile
import socket
import subprocess
import time
import struct
import json
from contextlib import ExitStack
from pathlib import Path
import capture_probe as cap


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--csv", type=Path, help="Write check-to-reservation times")
    args = parser.parse_args()
    profile = "release" if args.release else "debug"
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as sockets:
        root = Path(tmp)
        binary = (
            Path(__file__).resolve().parents[1]
            / "target"
            / profile
            / "drift-browser-host"
        )
        if binary.with_name("drift.portable").exists():
            parser.error("Use a non-portable build")
        host = cap.install(root, binary)
        env = dict(os.environ, HOME=tmp, XDG_DATA_HOME=tmp)

        def invoke(what, expected=True):
            body = json.dumps(what).encode()
            result = subprocess.run(
                [host],
                input=struct.pack("<I", len(body)) + body,
                capture_output=True,
                env=env,
                timeout=15,
            )
            assert (
                len(result.stdout) >= 4
                and struct.unpack("<I", result.stdout[:4])[0] == len(result.stdout) - 4
            )
            response = json.loads(result.stdout[4:])
            assert response.get("ok") == expected, (what["action"], response)
            return response

        def capture(operation, enabled):
            actual = subprocess.check_output(
                [binary.with_name("drift"), "browser-capture", operation],
                text=True,
                env=env,
                timeout=5,
            ).strip()
            assert actual == ("enabled" if enabled else "disabled")
            assert invoke({"action": "hello"})["automatic_capture"] is enabled

        try:
            capture("status", True)
            capture("disable", False)
            capture("status", False)
            with socket.socket() as origin:
                origin.bind(("127.0.0.1", 0))
                origin.listen()
                url = f"http://127.0.0.1:{origin.getsockname()[1]}/skipped"
                invoke({"action": "check", "url": url}, False)
                invoke({"action": "reserve", "url": url}, False)
                origin.setblocking(False)
                try:
                    accepted, _ = origin.accept()
                except BlockingIOError:
                    pass
                else:
                    accepted.close()
                    raise AssertionError("Global opt-out contacted the origin")
            capture("enable", True)
            print(
                "Global opt-out prevented both an origin request and a desktop launch."
            )
            assert {"progress", "open", "review"}.issubset(
                invoke({"action": "hello"})["caps"]
            )
            invoke({"action": "progress"}, False)
            assert not (root / "desktop.pid").exists()
            start = time.monotonic()
            timings = []
            for index in range(100):
                with cap.fixture(sockets, index) as (url, name, payload):
                    began = time.monotonic()
                    invoke(
                        dict(
                            action="check",
                            url=url,
                            size=len(payload) if index % 5 != 4 else None,
                        )
                    )
                    job = invoke(dict(action="reserve", url=url))["id"]
                    timings.append(time.monotonic() - began)
                    invoke(dict(action="finish", id=job, start=True))
                    deadline = time.monotonic() + 8
                    while True:
                        jobs = cap.jobs(root)
                        last = jobs[-1]
                        if last["status"] == "Completed":
                            break
                        assert time.monotonic() < deadline, (index, last["status"])
                        time.sleep(0.04)
                    assert (
                        len(jobs) == index + 1
                        and last["id"] == job
                        and last["handoff"] == "Accepted"
                    )
                    assert (root / "Downloads" / name).read_bytes() == payload
            assert len(list((root / "Downloads").iterdir())) == 100
            # Changing the policy after reservation must not strand an
            # already in-flight handoff or disable explicit manual actions.
            pending = invoke(dict(action="reserve", url=url))["id"]
            capture("disable", False)
            invoke(dict(action="finish", id=pending, start=False))
            assert len(cap.jobs(root)) == 100
            assert invoke({"action": "progress"})["active"] == []
            invoke({"action": "open"})
            review = dict(
                action="review",
                url="https://site.invalid/manual.pdf",
                user_agent="Browser/1",
                referer="https://site.invalid/",
            )
            invoke(dict(review, referer="https://other.invalid/"), False)
            invoke(review)
            assert len(cap.jobs(root)) == 100
            print("Review opened without creating another job.")
            if args.csv:
                with args.csv.open("x", newline="") as dest:
                    writer = csv.writer(dest, lineterminator="\n")
                    writer.writerow(["index", "desktop", "check_to_reserve_ms"])
                    for index, elapsed in enumerate(timings):
                        writer.writerow(
                            [
                                index,
                                "warm" if index else "cold",
                                f"{elapsed * 1000:.3f}",
                            ]
                        )
            cap.report_latency("Native check to reservation", timings)
            print(
                "100/100 origins, check, reserve, finish, saved bytes, zero pending; cold %.3fs total %.3fs"
                % (timings[0], time.monotonic() - start)
            )
        finally:
            cap.shutdown(root, binary)


if __name__ == "__main__":
    main()
