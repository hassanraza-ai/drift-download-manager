"""Scoped Firefox registration on disposable Windows and macOS build runners."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import sys

from package import HOST, load_manifests, origins


@contextmanager
def registration(path, host):
    """Publish only the Firefox entry. Never replace an existing registration."""
    path.parent.mkdir(parents=True, exist_ok=True)
    _, allowed = origins(load_manifests())
    payload = json.dumps(
        dict(name=HOST, description="Drift CI", path=str(host), type="stdio", **allowed)
    ).encode()
    with path.open("xb") as out:
        out.write(payload)
    try:
        yield
    finally:
        if path.is_file() and not path.is_symlink() and path.read_bytes() == payload:
            path.unlink()


@contextmanager
def windows_registry(path):
    import winreg

    key = rf"Software\Mozilla\NativeMessagingHosts\{HOST}"
    user = winreg.HKEY_CURRENT_USER
    try:
        with winreg.OpenKey(user, key):
            raise FileExistsError("Firefox native host is already registered")
    except FileNotFoundError:
        pass
    with winreg.CreateKeyEx(user, key, 0, winreg.KEY_READ | winreg.KEY_WRITE) as handle:
        if winreg.QueryInfoKey(handle)[:2] != (0, 0):
            raise FileExistsError("Unexpected Firefox native host entry")
        winreg.SetValueEx(handle, "", 0, winreg.REG_SZ, str(path))
        try:
            yield
        finally:
            if winreg.QueryValueEx(handle, "") == (str(path), winreg.REG_SZ):
                winreg.DeleteValue(handle, "")
                if winreg.QueryInfoKey(handle)[:2] == (0, 0):
                    winreg.DeleteKey(user, key)


@contextmanager
def native_runner(root, binaries):
    """Use an isolated portable desktop and the same host binary as the installer."""
    if not (
        os.environ.get("GITHUB_ACTIONS") == "true"
        and os.environ.get("DRIFT_RUNNER_ENVIRONMENT") == "github-hosted"
        and os.environ.get("DRIFT_DISPOSABLE_BROWSER_TEST") == "1"
        and sys.platform in ("darwin", "win32")
    ):
        raise RuntimeError("This trial requires a disposable GitHub-hosted runner")
    import psutil

    suffix = ".exe" if os.name == "nt" else ""
    desktop = root / ("drift" + suffix)
    host = root / ("drift-browser-host" + suffix)
    (root / "drift.portable").touch(exist_ok=False)
    for executable in (host, desktop):
        shutil.copy2(binaries / executable.name, executable)
    try:
        if os.name == "nt":
            path = root / (HOST + ".json")
            with registration(path, host), windows_registry(path):
                yield host
        else:
            folder = (
                Path.home() / "Library/Application Support/Mozilla/NativeMessagingHosts"
            )
            with registration(folder / (HOST + ".json"), host):
                yield host
    finally:
        # Cold launch makes the desktop a child of the browser's native host.
        # Only terminate the executable copied into this unique fixture directory.
        for process in psutil.process_iter(["exe"]):
            if (
                process.info["exe"]
                and Path(process.info["exe"]).resolve() == desktop.resolve()
            ):
                try:
                    process.terminate()
                    process.wait(timeout=10)
                except psutil.NoSuchProcess:
                    pass
