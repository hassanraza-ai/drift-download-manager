"""Build a per-user x64 MSI with WiX 5. Use --test only on a clean CI machine."""

import argparse
import filecmp
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "browser"))
from package import HOST, load_manifests, origins

PROTOCOL = r"Software\Classes\drift"
OPEN = PROTOCOL + r"\shell\open\command"
REVIEW = r"Software\Classes\SystemFileAssociations\.url\shell\DriftReview"
REVIEW_COMMAND = REVIEW + r"\command"
BROWSERS = [
    r"Google\Chrome",
    "Chromium",
    r"Microsoft\Edge",
    r"BraveSoftware\Brave-Browser",
    r"Opera Software",
    "Mozilla",
]


def registrations():
    for browser in BROWSERS:
        key = rf"Software\{browser}\NativeMessagingHosts\{HOST}"
        yield key, "Firefox" if browser == "Mozilla" else "Chromium"


def prepare(stage, binaries, *, test_version=None):
    manifests = load_manifests()
    for name, allowed in zip(("Chromium", "Firefox"), origins(manifests)):
        host = (
            dict(
                name=HOST,
                description="Drift browser download handoff",
                type="stdio",
                path="drift-browser-host.exe",
            )
            | allowed
        )
        (stage / f"{name}.json").write_text(
            json.dumps(host, indent=2) + "\n", encoding="utf8"
        )
    version = test_version or manifests["chrome"]["version"]
    wix = ET.Element("Wix", xmlns="http://wixtoolset.org/schemas/v4/wxs")
    package = ET.SubElement(
        wix,
        "Package",
        Name="Drift Download Manager",
        Manufacturer="hassanraza-ai",
        Version=version,
        Scope="perUser",
        UpgradeCode="9a1b22be-1e44-4bfc-85dc-e85071acb6d4",
    )
    ET.SubElement(
        package,
        "MajorUpgrade",
        DowngradeErrorMessage="A newer version of Drift is installed.",
    )
    ET.SubElement(package, "MediaTemplate", EmbedCab="yes")
    base = ET.SubElement(package, "StandardDirectory", Id="LocalAppDataFolder")
    folder = ET.SubElement(base, "Directory", Id="INSTALLDIR", Name="DriftApp")
    ET.SubElement(package, "StandardDirectory", Id="ProgramMenuFolder")
    app = ET.SubElement(
        folder, "Component", Id="Desktop", Guid="67A85CA8-4BD3-431E-965D-5AA0C0015F90"
    )
    ET.SubElement(
        app,
        "RegistryValue",
        Root="HKCU",
        Key=r"Software\Drift",
        Name="InstallDir",
        Value="[INSTALLDIR]",
        Type="string",
        KeyPath="yes",
    )
    ET.SubElement(
        app,
        "RegistryValue",
        Root="HKCU",
        Key=r"Software\Drift",
        Name="InstalledVersion",
        Value=version,
        Type="string",
    )
    for name, source in [
        ("Drift", binaries / "drift.exe"),
        ("Host", binaries / "drift-browser-host.exe"),
        ("UpdateScript", ROOT / "packaging/Update-Drift.ps1"),
        ("License", ROOT / "LICENSE"),
        ("Notices", stage / "third-party-licenses.txt"),
        ("Firefox", stage / "Firefox.json"),
        ("Chromium", stage / "Chromium.json"),
    ]:
        ET.SubElement(app, "File", Id=name, Source=str(source))
    ET.SubElement(
        app,
        "Shortcut",
        Id="StartMenu",
        Directory="ProgramMenuFolder",
        Name="Drift Download Manager",
        Target="[#Drift]",
        WorkingDirectory="INSTALLDIR",
    )
    ET.SubElement(app, "RemoveFolder", Id="RemoveDrift", On="uninstall")
    for key, name in registrations():
        ET.SubElement(
            app,
            "RegistryValue",
            Root="HKCU",
            Key=key,
            Value=f"[#{name}]",
            Type="string",
        )
    for key, name, value in [
        (REVIEW, None, "Review link in Drift"),
        (REVIEW_COMMAND, None, '"[#Drift]" --review-file "%1"'),
        (PROTOCOL, None, "URL:Drift"),
        (PROTOCOL, "URL Protocol", ""),
        (OPEN, None, '"[#Drift]" --open "%1"'),
    ]:
        attributes = dict(Root="HKCU", Key=key, Value=value, Type="string")
        if name:
            attributes["Name"] = name
        ET.SubElement(app, "RegistryValue", **attributes)
    feature = ET.SubElement(package, "Feature", Id="Main", Title="Drift", Level="1")
    ET.SubElement(feature, "ComponentRef", Id="Desktop")
    ET.indent(wix)
    ET.ElementTree(wix).write(
        stage / "Drift.wxs", encoding="utf-8", xml_declaration=True
    )


def test_install(msi, previous, stage, playback=False):
    import winreg

    def registration(key):
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as handle:
            return Path(winreg.QueryValueEx(handle, None)[0])

    for key in [
        PROTOCOL,
        OPEN,
        REVIEW,
        REVIEW_COMMAND,
        *(k for k, _ in registrations()),
    ]:
        try:
            registration(key)
        except FileNotFoundError:
            continue
        raise RuntimeError("Run this test on a clean machine")

    def installed(expected):
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Drift") as key:
            assert winreg.QueryValueEx(key, "InstalledVersion")[0] == expected
            return Path(winreg.QueryValueEx(key, "InstallDir")[0]) / "drift.exe"

    # Never read or write a runner's existing queue. Only the child CLI sees
    # this profile, while Windows Installer uses the real per-user registry.
    profile = stage / "isolated user"
    profile.mkdir()
    env = dict(os.environ, LOCALAPPDATA=str(profile), USERPROFILE=str(profile))

    def cli(*args):
        return subprocess.check_output(
            [app, *args], env=env, text=True, timeout=30
        ).strip()

    def install(path):
        subprocess.run(
            ["msiexec.exe", "/i", path, "/qn", "/norestart"], check=True, timeout=180
        )

    current = load_manifests()["chrome"]["version"]
    install(previous)
    active = previous
    try:
        app = installed("0.0.1")
        job = cli("add", "https://example.org/upgrade.bin", "--later")
        assert job and job in cli("list")
        settings = stage / "settings.json"
        settings.write_text('{"limits":{"global_kib":711}}', encoding="utf-8")
        cli("automation", "apply", settings)

        install(msi)
        active = msi
        assert installed(current) == app
        assert cli("--version") == "Drift " + current
        # Development packages have no publisher. They must fail closed before
        # opening a feed, launching an installer or touching the user's queue.
        script = app.with_name("Update-Drift.ps1")
        assert script.is_file()
        refusal = subprocess.run(
            ["pwsh", "-NonInteractive", "-NoProfile", "-File", script],
            capture_output=True, timeout=30,
        )
        assert refusal.returncode and b"valid Authenticode signature" in refusal.stderr, refusal
        log = stage / "downgrade.log"
        downgrade = subprocess.run(
            ["msiexec.exe", "/i", previous, "/qn", "/norestart", "/l*v", log],
            timeout=180,
        )
        if downgrade.returncode == 0:
            active = previous
            raise AssertionError("Older MSI unexpectedly installed")
        # Reject a generic installer failure as evidence of downgrade protection.
        assert b"A newer version of Drift is installed." in log.read_bytes().replace(b"\0", b"")
        assert installed(current) == app
        assert job in cli("list")
        assert json.loads(cli("automation", "list"))["limits"]["global_kib"] == 711
        print("MSI upgrade retained paused job and settings and refused older MSI")

        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, REVIEW_COMMAND) as handle:
            command = winreg.QueryValueEx(handle, None)[0]
            assert command.startswith('"') and command.endswith(
                'drift.exe" --review-file "%1"'
            )
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, PROTOCOL) as handle:
            assert winreg.QueryValueEx(handle, "URL Protocol")[0] == ""
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, OPEN) as handle:
            command = winreg.QueryValueEx(handle, None)[0]
            assert command.startswith('"') and command.endswith(
                'drift.exe" --open "%1"'
            )
        for key, name in registrations():
            path = registration(key)
            assert path.name == name + ".json"
            host = json.loads(path.read_text())
            assert host["name"] == HOST
            request = b'{"action":"hello"}'
            reply = subprocess.check_output(
                [path.parent / host["path"]],
                input=struct.pack("=I", len(request)) + request,
                timeout=15,
            )
            assert json.loads(reply[4:])["proto"] == 2
        if playback:
            if not filecmp.cmp(app, ROOT / "target/release/drift.exe", shallow=False):
                raise RuntimeError("MSI executable differs from the release build")
            subprocess.run(
                [
                    sys.executable,
                    ROOT / "tools/media_probe.py",
                    "--binary",
                    app,
                    "--reset-seconds",
                    "120",
                ],
                check=True,
                timeout=420,
            )
            assert job in cli("list")
    finally:
        subprocess.run(["msiexec.exe", "/x", active, "/qn", "/norestart"], check=True)
    for key in [
        PROTOCOL,
        OPEN,
        REVIEW,
        REVIEW_COMMAND,
        *(k for k, _ in registrations()),
    ]:
        try:
            registration(key)
        except FileNotFoundError:
            continue
        raise RuntimeError("Registration left after uninstall")
    assert not path.exists()
    assert not app.exists()
    try:
        installed(current)
    except FileNotFoundError:
        pass
    else:
        raise AssertionError("Installed version retained after uninstall")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test", action="store_true")
    parser.add_argument("--debug", action="store_true")
    parser.add_argument(
        "--playback",
        action="store_true",
        help="Exercise the installed release before uninstalling on disposable CI",
    )
    args = parser.parse_args()
    if args.playback and not (
        args.test
        and not args.debug
        and os.environ.get("GITHUB_ACTIONS") == "true"
        and os.environ.get("DRIFT_RUNNER_ENVIRONMENT") == "github-hosted"
    ):
        parser.error("--playback requires a release --test on a disposable hosted runner")
    binaries = ROOT / "target" / ("debug" if args.debug else "release")
    out = ROOT / "dist" / "Drift-x64.msi"
    out.parent.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        prepare(stage, binaries)
        metadata = subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                "x86_64-pc-windows-msvc",
            ],
            cwd=ROOT,
        )
        with (stage / "third-party-licenses.txt").open("wb") as notices:
            subprocess.run(
                [sys.executable, "-X", "utf8", ROOT / "packaging/licenses.py"],
                input=metadata,
                stdout=notices,
                check=True,
            )
        subprocess.run(
            ["wix", "build", "-arch", "x64", "Drift.wxs", "-o", out],
            cwd=stage,
            check=True,
        )
        if args.test:
            # Exercise MSI version sequencing with the same compiled payload.
            # Keep this synthetic predecessor out of the artifact directory.
            previous = stage / "previous.msi"
            prepare(stage, binaries, test_version="0.0.1")
            subprocess.run(
                ["wix", "build", "-arch", "x64", "Drift.wxs", "-o", previous],
                cwd=stage,
                check=True,
            )
            test_install(out, previous, stage, args.playback)


if __name__ == "__main__":
    main()
