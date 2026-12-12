"""Verify files and per-user registration after installing the Drift MSI."""

import json
import os
from pathlib import Path
import struct
import subprocess
import winreg

root = Path(os.environ["LOCALAPPDATA"]) / "Programs" / "Drift"
app = root / "drift.exe"
host = root / "drift-browser-host.exe"
assert app.is_file() and host.is_file()

with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Classes\drift") as key:
    assert winreg.QueryValueEx(key, "URL Protocol")[0] == ""
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Classes\drift\shell\open\command") as key:
    assert winreg.QueryValue(key, None) == f'"{app}" "%1"'
with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Classes\SystemFileAssociations\.url\shell\Drift\command") as key:
    assert winreg.QueryValueEx(key, "")[0] == f'"{app}" --open-shortcut "%1"'

for browser, manifest, permission in [
    (r"Google\Chrome", "chromium", "allowed_origins"),
    ("Chromium", "chromium", "allowed_origins"),
    (r"Microsoft\Edge", "chromium", "allowed_origins"),
    ("Mozilla", "firefox", "allowed_extensions"),
]:
    path = rf"Software\{browser}\NativeMessagingHosts\io.github.hassanraza_ai.drift"
    flags = winreg.KEY_READ | winreg.KEY_WOW64_32KEY
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, path, access=flags) as key:
        registered = Path(winreg.QueryValueEx(key, "")[0])
    assert registered.samefile(root / f"{manifest}-native-host.json")
    data = json.loads(registered.read_text(encoding="utf-8"))
    assert (registered.parent / data["path"]).samefile(host)
    assert data[permission]

request = b'{"action":"ping"}'
reply = subprocess.check_output(
    [host], input=struct.pack("<I", len(request)) + request, timeout=10
)
assert struct.unpack("<I", reply[:4])[0] == len(reply[4:])
assert json.loads(reply[4:])["ok"] is True
