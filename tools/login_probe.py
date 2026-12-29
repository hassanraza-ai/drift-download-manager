"""Verify the CLI against a temporary Linux keyring and a local HTTPS server."""

from pathlib import Path
import http.server
import json
import os
import secrets
import ssl
import subprocess
import tempfile
import threading

BINARY = Path("target/debug/drift").resolve()


def probe(root):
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
        "subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n"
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
    key = secrets.token_hex()
    payload = b"authenticated test download"

    class Server(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            if self.headers.get("Authorization") != "Bearer " + key:
                return self.send_error(401)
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
        "$1" login set fixture "$2" --stdin
        "$1" add "$2/blob" --login fixture --folder "$HOME"
        "$1" list --json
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
            ],
            env=env,
            capture_output=True,
            timeout=45,
            input=json.dumps({"method": "bearer", "token": key}).encode(),
        )
        assert key.encode() not in result.stdout + result.stderr
        if result.returncode:
            raise RuntimeError(result.stderr.decode()[-512:])
        assert (root / "blob").read_bytes() == payload and not (
            root / "removed"
        ).exists()
        files = list((root / "share" / "Drift").rglob("*"))
        assert files
        assert all(key.encode() not in p.read_bytes() for p in files if p.is_file())
        server.shutdown()
        print(
            "Verified isolated keyring storage, HTTPS transfer, secret removal and queue redaction"
        )


if __name__ == "__main__":
    if BINARY.with_name("drift.portable").exists():
        raise SystemExit("Build a non-portable test binary first")
    with tempfile.TemporaryDirectory() as tmp:
        probe(Path(tmp))
