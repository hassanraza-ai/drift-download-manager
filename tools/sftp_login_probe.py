"""Test a temporary Linux Secret Service profile and pinned loopback SFTP server."""

import asyncio
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

import asyncssh

BINARY = Path("target/debug/drift").resolve()


async def exercise(root):
    host = asyncssh.generate_private_key("ssh-ed25519")
    pin = host.get_fingerprint("sha256")
    secret = secrets.token_urlsafe(32)
    payload = os.urandom(80000)
    files = root / "files"
    files.mkdir()
    (files / "sample.bin").write_bytes(payload)
    logins = []

    class Server(asyncssh.SSHServer):
        def password_auth_supported(self):
            return True

        def validate_password(self, username, password):
            logins.append(username)
            return username == "fixture" and password == secret

    async def run(*args, success=True, password=False):
        proc = await asyncio.to_thread(
            subprocess.run,
            [BINARY, *args],
            input=(secret + "\n").encode() if password else b"",
            capture_output=True,
            timeout=20,
        )
        assert secret.encode() not in proc.stdout + proc.stderr
        assert (proc.returncode == 0) == success, (
            args[0],
            proc.returncode,
            proc.stderr[-150:],
        )
        return proc

    async with asyncssh.listen(
        "127.0.0.1",
        0,
        server_factory=Server,
        server_host_keys=[host],
        sftp_factory=lambda ch: asyncssh.SFTPServer(ch, chroot=os.fsencode(files)),
    ) as server:
        origin = f"sftp://127.0.0.1:{server.get_port()}/"
        url = origin + "sample.bin"
        saved = root / "share" / "Drift" / "known_hosts"
        initial = await run("ssh-check", url)
        assert pin.encode() in initial.stdout and b"Unknown host" in initial.stdout
        await run("ssh-check", url, "--trust", "SHA256:" + "A" * 43, success=False)
        assert not saved.exists() and not logins
        await run("ssh-check", url, "--trust", pin)
        assert b"Matches" in (await run("ssh-check", url)).stdout
        expected = saved.read_bytes()
        assert (
            expected
            == f"[127.0.0.1]:{server.get_port()} ".encode() + host.export_public_key()
        )
        assert not logins
        await run(
            "login",
            "set-sftp",
            "test",
            origin,
            "fixture",
            pin,
            "--stdin",
            password=True,
        )

        async def get(user, key, success):
            return await run(
                "add",
                origin + "sample.bin",
                "--ssh-user",
                user,
                "--ssh-host-key",
                key,
                "--ssh-login",
                "test",
                "--folder",
                root,
                success=success,
            )

        await get("other", pin, False)
        await get("fixture", "A" * 43, False)
        assert not logins and not (root / "sample.bin").exists()
        # Simulate a different remembered host. Even a manual pin must
        # not override the mismatch or send credentials to the server.
        old = asyncssh.generate_private_key("ssh-ed25519")
        mismatch = expected.replace(host.export_public_key(), old.export_public_key())
        saved.write_bytes(mismatch)
        await run("ssh-check", url, "--trust", pin, success=False)
        await get("fixture", pin, False)
        assert not logins and saved.read_bytes() == mismatch
        saved.write_bytes(expected)
        await get("fixture", "known_hosts", True)
        assert logins == ["fixture"] and (root / "sample.bin").read_bytes() == payload
        await run("login", "forget-sftp", "test")
        await get("fixture", pin, False)
        assert logins == ["fixture"]
        await run("list", "--json")
        state = root / "share" / "Drift"
        assert (state / "drift.db").exists()
        for path in state.rglob("*"):
            if path.is_file():
                assert secret.encode() not in path.read_bytes()
    print(
        "Verified SSH first-use checks, changed-key refusal, SFTP password, account and pin binding, removal, exact bytes and queue redaction"
    )


def main():
    if BINARY.with_name("drift.portable").exists():
        raise SystemExit("Use a non-portable test binary")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        run = root / "run"
        run.mkdir(mode=0o700)
        env = dict(
            os.environ,
            HOME=tmp,
            XDG_CONFIG_HOME=str(root / "config"),
            XDG_CACHE_HOME=str(root / "cache"),
            XDG_DATA_HOME=str(root / "share"),
            XDG_RUNTIME_DIR=str(run),
        )
        for name in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "GNOME_KEYRING_CONTROL",
            "GNOME_KEYRING_PID",
            "SSH_AUTH_SOCK",
        ]:
            env.pop(name, None)
        subprocess.run(
            [
                "dbus-run-session",
                "--",
                "bash",
                "-ec",
                """
        printf '%s' 'temporary test keyring' | gnome-keyring-daemon --unlock --components=secrets >/dev/null
        exec "$1" -c 'import asyncio, os, sys; sys.path.insert(0,"tools"); import sftp_login_probe as probe; asyncio.run(probe.exercise(probe.Path(os.environ["HOME"])))'
        """,
                "test-sftp",
                sys.executable,
            ],
            check=True,
            timeout=120,
            env=env,
        )


if __name__ == "__main__":
    main()
