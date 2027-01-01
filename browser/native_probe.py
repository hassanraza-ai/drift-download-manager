"""Linux native-host isolation trial. Use xvfb-run -a python3 browser/native_probe.py."""

import os
import tempfile
import subprocess
import time
import struct
import json
from contextlib import ExitStack
from pathlib import Path
import capture_probe as cap


def main():
    with tempfile.TemporaryDirectory() as tmp, ExitStack() as sockets:
        root = Path(tmp)
        binary = Path(__file__).resolve().parents[1] / "target/debug/drift-browser-host"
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

        try:
            assert {"progress", "open", "review"}.issubset(
                invoke({"action": "hello"})["caps"]
            )
            invoke({"action": "progress"}, False)
            assert not (root / "desktop.pid").exists()
            start = time.monotonic()
            cold = None
            for index in range(100):
                with cap.fixture(sockets, index) as (url, name, payload):
                    invoke(
                        dict(
                            action="check",
                            url=url,
                            size=len(payload) if index % 5 != 4 else None,
                        )
                    )
                    job = invoke(dict(action="reserve", url=url))["id"]
                    if cold is None:
                        cold = time.monotonic() - start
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
            print(
                "100/100 origins, check, reserve, finish, saved bytes, zero pending; cold %.3fs total %.3fs"
                % (cold, time.monotonic() - start)
            )
        finally:
            cap.shutdown(root, binary)


if __name__ == "__main__":
    main()
