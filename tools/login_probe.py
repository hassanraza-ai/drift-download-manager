"""Verify the CLI against a temporary Linux keyring and a local HTTPS server."""

from pathlib import Path
import base64
import hashlib
import time
import http.server
import socket
import select
import json
import os
import re
import secrets
import ssl
import subprocess
import tempfile
import threading

from proxy_faults import verify_tunnels

BINARY = Path("target/debug/drift").resolve()


def verify_mirrors(root, tls, env):
    """Two independent loopback origins sharing a disposable certificate."""
    payload = bytes(range(256)) * 4096
    digest = "sha256:" + hashlib.sha256(payload).hexdigest()
    visits = []

    class Mirror(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_HEAD(self):
            self.do_GET()

        def do_GET(self):
            requested = self.headers.get("Range")
            private = (
                bool(self.headers.get("Referer"))
                or self.headers.get("User-Agent") == "private-fixture"
            )
            visits.append((self.path, requested, private))
            if self.path == "/offline":
                self.send_response(503)
                self.send_header("Retry-After", "0")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if self.path == "/slow":
                time.sleep(0.5)
            body = payload
            if requested:
                first, last = map(int, requested.removeprefix("bytes=").split("-"))
                body = payload[first : last + 1]
                self.send_response(206)
                self.send_header(
                    "Content-Range", f"bytes {first}-{last}/{len(payload)}"
                )
            else:
                self.send_response(200)
            self.send_header("ETag", '"fixture"')
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)

    with http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Mirror
    ) as primary, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Mirror) as fast:
        for listener in (primary, fast):
            listener.socket = tls.wrap_socket(listener.socket, server_side=True)
            threading.Thread(target=listener.serve_forever, daemon=True).start()
        origin = f"https://127.0.0.1:{primary.server_port}"
        backup = f"https://127.0.0.1:{fast.server_port}/file?private-query"
        try:
            for path in ["slow", "offline"]:
                visits.clear()
                target = root / (path + ".bin")
                result = subprocess.run(
                    [
                        BINARY,
                        "add",
                        origin + "/" + path,
                        "--mirror",
                        backup,
                        "--checksum",
                        digest,
                        "--referer",
                        origin + "/private-fixture",
                        "--user-agent",
                        "private-fixture",
                        "--folder",
                        str(root),
                        "--name",
                        target.name,
                        "--json",
                        *(["--fastest-mirror"] if path == "slow" else []),
                    ],
                    env=env,
                    timeout=45,
                    capture_output=True,
                    text=True,
                )
                assert result.returncode == 0, result
                assert "private-query" not in result.stdout + result.stderr
                assert target.read_bytes() == payload
                original = [r for r in visits if r[0] == "/" + path]
                alternate = [r for r in visits if r[0].startswith("/file")]
                assert alternate and not any(r[2] for r in alternate), visits
                if path == "slow":
                    assert original == [("/slow", "bytes=0-131071", True)], visits
                    assert alternate[0][1] == "bytes=0-131071"
                else:
                    assert len(original) == 5, visits
                print(
                    "Verified 1 MiB TLS mirror",
                    path,
                    "primary attempts",
                    len(original),
                    "with private headers confined to primary",
                )
        finally:
            primary.shutdown()
            fast.shutdown()


def certificates(root):
    def openssl(*args):
        subprocess.run(
            ["openssl", *args], cwd=root, stderr=subprocess.DEVNULL, check=True
        )

    openssl(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Drift test CA",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
    )
    openssl(
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=localhost",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
    )
    (root / "ext").write_text(
        "subjectAltName=IP:127.0.0.1,DNS:localhost,DNS:files.invalid\nbasicConstraints=CA:FALSE\n"
    )
    openssl(
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "server.pem",
        "-days",
        "1",
        "-extfile",
        "ext",
    )


def probe(root):
    certificates(root)
    key = secrets.token_hex()
    proxy_key = secrets.token_hex()
    header_key = secrets.token_hex()
    initial = secrets.token_hex()
    renewed = secrets.token_hex()
    form_key = secrets.token_hex()
    form_cookie = secrets.token_hex()
    artifacts = subprocess.check_output(
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "drift-http",
            "--lib",
            "--no-run",
            "--message-format=json",
        ],
        text=True,
        timeout=300,
    )
    (tests,) = [
        msg["executable"]
        for msg in map(json.loads, artifacts.splitlines())
        if msg.get("executable") and msg["target"]["name"] == "drift_http"
    ]
    encoded = base64.b64encode(("demo:" + proxy_key).encode()).decode()
    events = []
    payload = b"authenticated test download"
    range_data = bytes(range(256)) * 4096
    replacement = range_data[::-1]
    visits = {}
    proxy_count = 0

    class Server(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def proxy_allowed(self):
            if "Authorization" in self.headers or "X-Api-Key" in self.headers:
                events.append("site secret sent outside tunnel")
                return False
            if self.headers.get("Proxy-Authorization") != "Basic " + encoded:
                events.append("407")
                self.send_response(407)
                self.send_header("Proxy-Authenticate", 'Basic realm="fixture"')
                self.end_headers()
                return False
            return True

        def do_CONNECT(self):
            nonlocal proxy_count
            # The only allowed upstream is this fixture's own loopback TLS listener.
            if self.path != f"127.0.0.1:{self.server.server_port}":
                return self.send_error(404)
            if not self.proxy_allowed():
                return
            proxy_count += 1
            events.append("connect")
            with socket.create_connection(
                self.server.server_address, timeout=5
            ) as local:
                self.send_response_only(200, "Connection established")
                self.end_headers()
                try:
                    while True:
                        sockets = [local, self.connection]
                        ready, _, _ = select.select(sockets, [], [], 5)
                        if not ready:
                            return
                        for source in ready:
                            chunk = source.recv(16384)
                            if not chunk:
                                return
                            (
                                local if source == self.connection else self.connection
                            ).sendall(chunk)
                except OSError:
                    return

        def do_POST(self):
            events.append(self.path)
            if self.path not in ("/signin", "/reject"):
                return self.send_error(404)
            body = self.rfile.read(int(self.headers["Content-Length"]))
            if (
                self.headers.get("Content-Type") != "application/x-www-form-urlencoded"
                or body
                != (
                    "account=drift%40example.invalid&pass=" + form_key + "%2B%26"
                ).encode()
                or "Cookie" in self.headers
                or "Authorization" in self.headers
            ):
                return self.send_error(400)
            if self.path == "/reject":
                return self.send_error(403)
            self.send_response(303)
            self.send_header("Location", "/must-not-follow")
            self.send_header("Set-Cookie", "unrelated=ignored; Path=/; Secure")
            self.send_header(
                "Set-Cookie",
                "sid=" + form_cookie + "; Secure; Path=/; HttpOnly; Max-Age=300",
            )
            self.send_header("Content-Length", "0")
            self.end_headers()

        def range_trial(self):
            # Called only after both the bearer token and tunnel boundary
            # have been checked. Never record the authorization headers.
            _, action, name = self.path.split("/")
            _, mode = name.split("-")
            requested = self.headers.get("Range")
            validator = self.headers.get("If-Range")
            visits.setdefault(name, []).append(
                (action, requested, validator, proxy_count)
            )
            if action == "redirect":
                self.send_response(307)
                self.send_header("Location", "/content/" + name)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            probe = requested == "bytes=0-0" and not validator
            changed = mode == "change" and not probe
            data = replacement if changed else range_data
            body = data
            if not requested or (mode == "ignore" and not probe):
                self.send_response(200)
            else:
                match = re.fullmatch(r"bytes=(\d+)-(\d+)", requested)
                if not match:
                    return self.send_error(416)
                start, end = map(int, match.groups())
                body = data[start : end + 1]
                self.send_response(206)
                if not probe:
                    if mode == "bounds":
                        start += 1
                    if mode == "short":
                        body = body[:-1]
                    if mode == "gzip":
                        self.send_header("Content-Encoding", "gzip")
                self.send_header("Content-Range", f"bytes {start}-{end}/{len(data)}")
            self.send_header("ETag", '"replacement"' if changed else '"original"')
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            try:
                self.wfile.write(body)
            except OSError:
                # The client drops the defective response before retrying.
                pass

        def do_GET(self):
            if self.path == "http://origin.invalid/forward":
                if not self.proxy_allowed():
                    return
                events.append("forward")
            else:
                if "Proxy-Authorization" in self.headers:
                    events.append("proxy secret sent to site")
                    return self.send_error(403)
                if self.path in ("/renew-a", "/renew-b", "/site", "/robots.txt"):
                    anonymous = self.path == "/robots.txt"
                    if self.headers.get("Cookie") != (
                        None if anonymous else "sid=" + initial
                    ):
                        return self.send_error(401)
                    events.append(self.path)
                    self.send_response(200 if anonymous else 302)
                    if not anonymous:
                        self.send_header("Location", "/members/content")
                    self.send_header(
                        "Set-Cookie",
                        "sid="
                        + ("anonymous" if anonymous else renewed)
                        + "; Secure; HttpOnly; Path=/",
                    )
                    self.send_header(
                        "Set-Cookie", "unrelated=ignored; Secure; Path=/outside"
                    )
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                if self.path == "/signed-in":
                    if self.headers.get("Cookie") != "sid=" + form_cookie:
                        return self.send_error(401)
                elif self.path == "/must-not-follow":
                    events.append(self.path)
                    return self.send_error(400)
                elif self.path == "/members/content":
                    if self.headers.get("Cookie") != "sid=" + renewed:
                        return self.send_error(401)
                elif self.path == "/headers":
                    if (
                        self.headers.get("X-Api-Key") != header_key
                        or self.headers.get("Accept-Language") != "en"
                        or "Authorization" in self.headers
                    ):
                        return self.send_error(401)
                elif (
                    self.headers.get("Authorization") != "Bearer " + key
                    or "X-Api-Key" in self.headers
                ):
                    return self.send_error(401)
                if self.path.startswith(("/redirect/", "/content/")):
                    return self.range_trial()
                events.append(self.path)
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "server.pem", root / "server.key")
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Server) as server:
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        origin = f"https://127.0.0.1:{server.server_port}"
        script = """
        set -eu
        printf '%s' 'disposable test keyring' | gnome-keyring-daemon --unlock --components=secrets >/dev/null
        IFS= read -r site
        IFS= read -r proxy
        IFS= read -r fields
        IFS= read -r session
        IFS= read -r form
        printf '%s' "$form" | "$1" login form member "$2/signin" --stdin
        if printf '%s' "$form" | "$1" login form member "$2/reject" --stdin; then exit 1; fi
        "$1" add "$2/signed-in" --login member --folder "$HOME"
        "$1" login forget member
        printf '%s' "$session" | "$1" login set session-fixture "$2" --stdin
        printf '%s' "$fields" | "$1" login set headers "$2" --stdin
        printf '%s' "$site" | "$1" login set fixture "$2" --stdin
        printf '%s' "$proxy" | "$1" login set tunnel "$2" --stdin
        "$1" add "$2/blob" --login fixture --folder "$HOME"
        if "$1" add http://origin.invalid/forward --proxy "$2" --folder "$HOME"; then exit 1; fi
        "$1" add http://origin.invalid/forward --proxy "$2" --proxy-login tunnel --folder "$HOME"
        "$1" add "$2/tunnel" --proxy "$2" --proxy-login tunnel --login fixture --folder "$HOME"
        "$1" add "$2/direct" --proxy "$2" --proxy-login tunnel --no-proxy 127.0.0.1 --login fixture --folder "$HOME"
        "$1" add "$2/headers" --proxy "$2" --proxy-login tunnel --login headers --folder "$HOME"
        "$1" add "$2/renew-a" --login session-fixture --folder "$HOME" --name renew-a
        "$1" add "$2/renew-b" --login session-fixture --folder "$HOME" --name renew-b
        "$3" --exact auth::tests::site_session_on_private_tls_fixture --ignored
        "$1" login forget session-fixture
        for route in direct proxy; do
            for mode in change ignore short bounds gzip; do
                target="$route-$mode"
                proxy_args=()
                if [ "$route" = proxy ]; then
                    proxy_args=(--proxy "$2" --proxy-login tunnel)
                fi
                "$1" add "$2/redirect/$target" --name "$target" --login fixture --connections 1 --folder "$HOME" "${proxy_args[@]}"
            done
        done
        "$1" list --json > "$HOME/list.json"
        "$1" login forget headers
        "$1" login forget tunnel
        "$1" login forget fixture
        if "$1" add "$2/removed" --login fixture --folder "$HOME"; then exit 1; fi
        """
        env = dict(
            os.environ,
            HOME=str(root),
            XDG_DATA_HOME=str(root / "share"),
            XDG_RUNTIME_DIR=str(root / "run"),
            XDG_CONFIG_HOME=str(root / "config"),
            XDG_CACHE_HOME=str(root / "cache"),
            SSL_CERT_FILE=str(root / "ca.pem"),
            NO_PROXY="127.0.0.1",
            DRIFT_TEST_SESSION_PORT=str(server.server_port),
        )
        for name in [
            "DBUS_SESSION_BUS_ADDRESS",
            "GNOME_KEYRING_CONTROL",
            "GNOME_KEYRING_PID",
            "DISPLAY",
            "WAYLAND_DISPLAY",
        ]:
            env.pop(name, None)
        (root / "run").mkdir(mode=0o700)
        result = subprocess.run(
            [
                "dbus-run-session",
                "--",
                "bash",
                "-c",
                script,
                "drift-test",
                BINARY,
                origin,
                tests,
            ],
            env=env,
            capture_output=True,
            timeout=45,
            input=(
                json.dumps({"method": "bearer", "token": key})
                + "\n"
                + json.dumps(
                    {"method": "proxy_basic", "username": "demo", "password": proxy_key}
                )
                + "\n"
                + json.dumps(
                    {
                        "method": "headers",
                        "fields": [
                            {"name": "X-Api-Key", "value": header_key},
                            {"name": "Accept-Language", "value": "en"},
                        ],
                    }
                )
                + "\n"
                + json.dumps(
                    {"method": "cookie", "value": "sid=" + initial, "renew": True}
                )
                + "\n"
                + json.dumps(
                    dict(
                        username_field="account",
                        password_field="pass",
                        username="drift@example.invalid",
                        password=form_key + "+&",
                        cookie_name="sid",
                    )
                )
                + "\n"
            ).encode(),
        )
        secrets_to_check = [
            s.encode()
            for s in (
                key,
                proxy_key,
                encoded,
                header_key,
                initial,
                renewed,
                form_key,
                form_cookie,
            )
        ]
        for secret in secrets_to_check:
            assert secret not in result.stdout + result.stderr
        if result.returncode:
            raise RuntimeError(result.stderr.decode()[-512:])
        assert (root / "blob").read_bytes() == payload and not (
            root / "removed"
        ).exists()
        for target in [
            "signed-in",
            "forward",
            "tunnel",
            "direct",
            "headers",
            "renew-a",
            "renew-b",
        ]:
            assert (root / target).read_bytes() == payload
        expected_events = [
            "/signin",
            "/reject",
            "/signed-in",
            "/blob",
            "407",
            "forward",
            "connect",
            "/tunnel",
            "/direct",
            "connect",
            "/headers",
            "/renew-a",
            "/members/content",
            "/renew-b",
            "/members/content",
            "/site",
            "/robots.txt",
            "/members/content",
        ]
        assert events[: len(expected_events)] == expected_events, events
        assert all(
            event == "connect" for event in events[len(expected_events) :]
        ), events
        records = (root / "list.json").read_bytes()
        assert all(value not in records for value in secrets_to_check)
        jobs = {j["name"]: j for j in json.loads(records)["jobs"]}
        previous = expected_events.count("connect")
        for route in ("direct", "proxy"):
            for mode in ("change", "ignore", "short", "bounds", "gzip"):
                name = f"{route}-{mode}"
                expected = replacement if mode == "change" else range_data
                assert (root / name).read_bytes() == expected, name
                assert (
                    jobs[name]["single_stream"] and jobs[name]["status"] == "Completed"
                ), name
                path = visits[name]
                content = [(r, v) for action, r, v, _ in path if action == "content"]
                assert len(content) == 3 and content[0] == ("bytes=0-0", None), path
                assert content[1][0] and content[1][1] == '"original"', path
                assert content[2] == (None, None), path
                assert path[0][0] == "redirect" and path[-2][0] == "redirect", path
                count = path[-1][-1]
                assert (count > previous) == (route == "proxy"), path
                previous = count
        print(
            "Verified ten redirected and authenticated range fallbacks with one full retry each"
        )
        print(
            "Verified two independent HTTPS session renewals, crawl cookie scope and anonymous robots"
        )
        print(
            "Verified explicit sign-in, no redirect replay and retained profile on refusal"
        )
        assert b"HTTP 407" in result.stderr
        files = list((root / "share" / "Drift").rglob("*"))
        assert files
        for p in files:
            if p.is_file():
                contents = p.read_bytes()
                assert all(secret not in contents for secret in secrets_to_check)
        server.shutdown()
        verify_mirrors(root, tls, env)
        verify_tunnels(BINARY, root, tls, env)
        subprocess.run(
            ["node", Path(__file__).resolve().with_name("http2_probe.cjs"), BINARY],
            env=env,
            cwd=root,
            check=True,
            timeout=115,
        )
        print(
            "Verified isolated keyring, header profiles, HTTP 407, TLS proxy forwarding, CONNECT, exceptions, removal and queue redaction"
        )


if __name__ == "__main__":
    if BINARY.with_name("drift.portable").exists():
        raise SystemExit("Build a non-portable test binary first")
    with tempfile.TemporaryDirectory() as tmp:
        probe(Path(tmp))
