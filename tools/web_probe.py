"""Exercise the private web preview on disposable loopback listeners."""

import argparse
import asyncio
from contextlib import AsyncExitStack, contextmanager, ExitStack
import base64
import hmac
import http.client
import http.server
import threading
import json
import os
from pathlib import Path
import signal
import ssl
import subprocess
import tempfile
import time
from urllib.parse import urlsplit

binary = Path(__file__).resolve().parents[1] / "target/debug/drift"
parser = argparse.ArgumentParser()
parser.add_argument("--browser", action="store_true")
parser.add_argument(
    "--tunnel",
    action="store_true",
    help="Forward only the HTTPS port between two Linux loopback addresses",
)
options = parser.parse_args()
LOCAL = "127.0.0.1"
DASHBOARD = "127.0.0.2" if options.tunnel else LOCAL


async def open_tunnel(stack, web_port, api_port):
    """Use disposable keys and deny all destinations except this web listener."""
    import asyncssh

    server_key = asyncssh.generate_private_key("ssh-ed25519")
    client_key = asyncssh.generate_private_key("ssh-ed25519")
    allowed = []

    class Gateway(asyncssh.SSHServer):
        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "fixture" and key == client_key.convert_to_public()

        def connection_requested(self, host, port, *_):
            if (host, port) != (LOCAL, web_port):
                raise asyncssh.ChannelOpenError(
                    asyncssh.OPEN_ADMINISTRATIVELY_PROHIBITED, "Web port only"
                )
            allowed.append(port)
            return True

    server = await stack.enter_async_context(
        asyncssh.listen(
            LOCAL, 0, server_factory=Gateway, server_host_keys=[server_key], config=None
        )
    )
    client = await stack.enter_async_context(
        asyncssh.connect(
            LOCAL,
            server.get_port(),
            username="fixture",
            client_keys=[client_key],
            known_hosts=([server_key.convert_to_public()], [], []),
            agent_path=None,
            config=None,
        )
    )
    try:
        await client.open_connection(LOCAL, api_port)
    except asyncssh.ChannelOpenError as error:
        assert error.code == asyncssh.OPEN_ADMINISTRATIVELY_PROHIBITED
    else:
        raise AssertionError("Unexpected API tunnel")
    await stack.enter_async_context(
        await client.forward_local_port(DASHBOARD, web_port, LOCAL, web_port)
    )
    return allowed


async def tunneled_trial(root, port):
    loop = asyncio.get_running_loop()
    async with AsyncExitStack() as stack:

        @contextmanager
        def forward(web, api):
            try:
                yield asyncio.run_coroutine_threadsafe(
                    open_tunnel(stack, web, api), loop
                ).result(timeout=10)
            finally:
                asyncio.run_coroutine_threadsafe(stack.aclose(), loop).result(
                    timeout=10
                )

        await asyncio.to_thread(trial, root, port, forward)


def totp(key, counter):
    tag = hmac.digest(
        base64.b32decode(key + "===="), counter.to_bytes(8, "big"), "sha256"
    )
    start = tag[-1] & 15
    return f"{(int.from_bytes(tag[start:start+4],'big')&0x7fffffff)%1000000:06}"


class Source(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(1024 * 1024))
        self.end_headers()
        try:
            for _ in range(128):
                self.wfile.write(b"x" * 8192)
                time.sleep(0.05)
        except (ConnectionError, BrokenPipeError):
            pass

    def log_message(self, *args):
        pass


def trial(root, port, forward=None):
    cmd = [binary, "--portable"]

    def invoke(*args, expected=2):
        result = subprocess.run(
            cmd + list(args), cwd=root, capture_output=True, timeout=10
        )
        assert result.returncode == expected, (args, result.returncode)
        return result

    invoke("serve", "--remote")
    invoke("serve", "--web-port", "0")
    invoke("web-init", expected=0)
    pair = root / "data/web-pair.json"
    verifier = root / "data/web-auth"
    if os.name == "posix":
        for file in (pair, verifier):
            assert file.stat().st_mode & 0o077 == 0
    details = json.loads(pair.read_text())
    password = details["password"]
    key = details["totp_secret"]
    assert password.encode() not in verifier.read_bytes()
    invoke("web-init", expected=5)
    subprocess.run(
        [
            "openssl",
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=127.0.0.1",
            "-addext",
            f"subjectAltName=IP:{DASHBOARD}",
            "-keyout",
            "key.pem",
            "-out",
            "cert.pem",
        ],
        cwd=root,
        check=True,
        capture_output=True,
    )
    tls = ssl.create_default_context(cafile=str(root / "cert.pem"))
    args = ["serve", "--remote", "--tls-key", "key.pem", "--tls-cert", "cert.pem"]
    if forward:
        args.extend(["--web-host", DASHBOARD])
    invoke(*args, expected=5)
    pair.unlink()
    if os.name == "posix":
        (root / "key.pem").chmod(0o644)
        invoke(*args, expected=5)
        (root / "key.pem").chmod(0o600)
    for run in range(2):
        process = subprocess.Popen(
            cmd + args,
            cwd=root,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        tunnels = ExitStack()
        try:
            line = process.stdout.readline()
            assert line and password not in line and key not in line
            config = json.loads(line)
            api = urlsplit(config["endpoint"])
            origin = config["web"]
            web = urlsplit(origin)
            assert (
                web.hostname == DASHBOARD
                and api.hostname == LOCAL
                and web.scheme == "https"
                and web.port != api.port
            )
            if forward:
                allowed = tunnels.enter_context(forward(web.port, api.port))
            token = Path(config["token_file"]).read_text()
            headers = {
                "Content-Type": "application/json",
                "Origin": origin,
                "Sec-Fetch-Site": "same-origin",
            }

            def send(
                path, status=200, body=None, extra=None, method="POST", native=False
            ):
                if native:
                    conn = http.client.HTTPConnection(api.hostname, api.port, timeout=5)
                    fields = {
                        "Authorization": "Bearer " + token,
                        "Content-Type": "application/json",
                    }
                else:
                    conn = http.client.HTTPSConnection(
                        web.hostname, web.port, timeout=5, context=tls
                    )
                    fields = dict(headers)
                fields.update(extra or {})
                conn.request(
                    method, path, json.dumps(body) if body else None, headers=fields
                )
                response = conn.getresponse()
                data = response.read()
                conn.close()
                assert response.status == status, (path, status, response.status)
                assert response.getheader("Access-Control-Allow-Origin") is None
                assert response.getheader("Cache-Control") == "no-store"
                if not native:
                    assert "frame-ancestors 'none'" in response.getheader(
                        "Content-Security-Policy"
                    )
                    assert (
                        token.encode() not in data
                        and password.encode() not in data
                        and key.encode() not in data
                    )
                return data, response

            if forward:
                send("/jobs", 403, extra={"Origin": f"https://{LOCAL}:{web.port}"})
                assert allowed == [web.port]
            if run == 1:
                send("/login", 401, login)
                send("/jobs", 401, extra=session)
                for _ in range(4):
                    send("/login", 401, dict(login, password="incorrect"))
                send("/login", 429, login)
                break
            for path in ["/", "/app.js", "/style.css"]:
                assert send(path, method="GET")[0]
            send("/jobs", 404, method="GET")
            send("/jobs", 401)
            send("/jobs", 403, extra={"Origin": "https://example.org"})
            send("/jobs", 403, extra={"Host": "other.test"})
            send("/jobs", 403, extra={"Authorization": "Bearer " + token})
            send("/login?user=foo", 403)
            send("/login", 403, extra={"Sec-Fetch-Site": "cross-site"})
            send("/login", 403, extra={"Content-Type": "text/plain"})
            send("/login", 400, {"data": "x" * 1500})
            payload = {
                "url": f"http://127.0.0.1:{port}/sample.bin?private=secret",
                "later": True,
            }
            job = json.loads(send("/v1/jobs", 201, payload, native=True)[0])["ids"][0]
            if options.browser:
                browser_test(origin, password, key)
            # Reserve a distinct, valid step after the browser trial.
            counter = int(time.time() // 30) + (1 if options.browser else 0)
            login = {"password": password, "code": totp(key, counter)}
            send("/login", 401, dict(login, password="wrong"))
            send("/login", 401, dict(login, code="x"))
            data, response = send("/login", body=login)
            cookie = response.getheader("Set-Cookie")
            assert all(
                v in cookie
                for v in [
                    "__Host-Drift=",
                    "Path=/",
                    "HttpOnly",
                    "Secure",
                    "SameSite=Strict",
                ]
            )
            session = {
                "Cookie": cookie.split(";")[0],
                "X-Drift-CSRF": json.loads(data)["csrf"],
            }
            send("/login", 401, login)
            send("/jobs", 401, extra={"Cookie": session["Cookie"]})
            send("/jobs", 401, extra=dict(session, Cookie="__Host-Drift=test"))
            send("/jobs", 403, extra=dict(session, Origin="https://example.org"))
            send("/v1/jobs", 403, extra=session, native=True, method="GET")
            data, _ = send("/jobs", extra=session)
            assert (
                b"private=secret" not in data
                and json.loads(data)["jobs"][0]["id"] == job
            )
            send("/v1/jobs", 404, extra=session)
            send("/jobs/" + job + "/cancel", 404, extra=session)
            send("/jobs/" + job + "/pause", 409, extra=session)
            send("/jobs/" + job + "/resume", extra=session)
            for _ in range(25):
                time.sleep(0.12)
                item = json.loads(send("/jobs", extra=session)[0])["jobs"][0]
                if item["status"] == "Downloading" and item["received"] > 0:
                    break
            else:
                raise AssertionError("No transfer progress")
            send("/jobs/" + job + "/pause", extra=session)
            for _ in range(25):
                time.sleep(0.12)
                if (
                    json.loads(send("/jobs", extra=session)[0])["jobs"][0]["status"]
                    == "Paused"
                ):
                    break
            else:
                raise AssertionError("Pause not confirmed")
            assert "Max-Age=0" in send("/logout", extra=session)[1].getheader(
                "Set-Cookie"
            )
            send("/jobs", 401, extra=session)
        finally:
            try:
                tunnels.close()
            finally:
                if process.poll() is None:
                    process.send_signal(signal.SIGINT)
                output, err = process.communicate(timeout=12)
            assert process.returncode == 0, process.returncode
            assert all(value not in output + err for value in (password, key))


def browser_test(origin, password, key):
    from playwright.sync_api import sync_playwright

    with sync_playwright() as p:
        browser = p.chromium.launch()
        # This isolated test context has one ephemeral self-signed origin.
        context = browser.new_context(ignore_https_errors=True)
        context.route(
            "**/*",
            lambda route: (
                route.continue_()
                if route.request.url.startswith(origin + "/")
                else route.abort()
            ),
        )
        page = context.new_page()
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        page.goto(origin)
        page.get_by_label("Password").fill(password)
        page.get_by_label("Authenticator code").fill(totp(key, int(time.time() // 30)))
        page.get_by_role("button", name="Sign in").click()
        page.get_by_role("button", name="Resume sample.bin").wait_for()
        for width in (360, 1366):
            page.set_viewport_size({"width": width, "height": 760})
            assert page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        page.get_by_role("searchbox").fill("no-match")
        page.get_by_text("No downloads found").wait_for()
        page.get_by_role("button", name="Sign out").click()
        page.get_by_text("Signed out.").wait_for()
        assert not errors, errors
        browser.close()


with tempfile.TemporaryDirectory() as temp, http.server.ThreadingHTTPServer(
    ("127.0.0.1", 0), Source
) as source:
    threading.Thread(target=source.serve_forever, daemon=True).start()
    try:
        if options.tunnel:
            asyncio.run(tunneled_trial(Path(temp), source.server_port))
            print("SSH forwarded the web port and denied the API on both starts.")
        else:
            trial(Path(temp), source.server_port)
    finally:
        source.shutdown()
print(
    "Private HTTPS session, enrollment, controls, origin checks, logout, replay and rate limits passed."
)
