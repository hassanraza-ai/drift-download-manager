#!/usr/bin/env python3
"""Build additional Linux formats from Drift's own amd64 DEB staging tree."""

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

APP = "io.github.hassanraza_ai.Drift"
RUNTIME = (
    "https://api.github.com/repos/AppImage/type2-runtime/releases/assets/657374641"
)
SHA256 = "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46"


def run(*parts, **kw):
    subprocess.run(parts, check=True, **kw)


def output(*parts):
    return subprocess.check_output(parts, text=True).strip()


def rpm(root, stage, out, version):
    # Keep system registrations only for the native OS packages.
    mozilla = root / "usr/lib/mozilla/native-messaging-hosts"
    other = root / "usr/lib64/mozilla/native-messaging-hosts"
    shutil.copytree(mozilla, other)
    database = stage / "rpmdb"
    database.mkdir()
    run("rpmdb", "--dbpath", database, "--initdb")
    spec = stage / "drift.spec"
    spec.write_text(f"""Name: drift
Version: {version}
Release: 1
Summary: Desktop download manager
License: LicenseRef-Drift
URL: https://github.com/hassanraza-ai/drift-download-manager
BuildArch: x86_64
Requires: ca-certificates, libglvnd-egl, libglvnd-glx, libX11, libxkbcommon, libxkbcommon-x11, wayland-libs, xdg-utils
Recommends: curl

%description
Desktop download manager with queue scheduling and browser integration.

%install
mkdir -p "%{{buildroot}}"
cp -a "%{{_topdir}}/root/." "%{{buildroot}}/"

%files
/usr/bin/drift
/usr/bin/drift-browser-host
/usr/lib/drift
/usr/lib/mozilla/native-messaging-hosts/*.json
/usr/lib64/mozilla/native-messaging-hosts/*.json
/usr/share/applications/*.desktop
/usr/share/icons/hicolor/scalable/apps/*.svg
/usr/share/doc/drift
/etc/*/native-messaging-hosts/*.json
/etc/opt/*/native-messaging-hosts/*.json
""")
    run(
        "rpmbuild",
        "-bb",
        "--define",
        f"_dbpath {database}",
        "--define",
        f"_topdir {stage}",
        "--define",
        "debug_package %{nil}",
        spec,
    )
    (package,) = (stage / "RPMS/x86_64").glob("*.rpm")
    files = output("rpm", "--dbpath", database, "-qpl", package).splitlines()
    for required in [
        "/usr/bin/drift",
        "/usr/bin/drift-browser-host",
        "/usr/lib/drift/native-host",
        "/usr/share/doc/drift/copyright",
    ]:
        if required not in files:
            raise RuntimeError(f"Missing RPM file {required}")
    run("rpmkeys", "--dbpath", database, "-K", "--nosignature", package)
    shutil.copy2(package, out / package.name)


def desktop_tree(root, dest):
    # Browser manifests reference host paths and cannot work inside a sandbox
    # or a transient AppImage mount.
    for folder in ["bin", "share"]:
        shutil.copytree(root / "usr" / folder, dest / folder)
    for path in (dest / "share/applications").glob("*.desktop"):
        run("desktop-file-validate", path)


def appimage(root, stage, out, version, runtime):
    if not runtime:
        runtime = stage / "runtime"
        run(
            "curl",
            "-fsSL",
            "--retry",
            "3",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "-H",
            "Accept: application/octet-stream",
            RUNTIME,
            "-o",
            runtime,
        )
    data = runtime.read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise RuntimeError("Unexpected AppImage runtime digest")
    app = stage / "Drift.AppDir"
    desktop_tree(root, app / "usr")
    shutil.copy2(app / f"usr/share/applications/{APP}.desktop", app / f"{APP}.desktop")
    shutil.copy2(
        app / f"usr/share/icons/hicolor/scalable/apps/{APP}.svg", app / f"{APP}.svg"
    )
    (app / ".DirIcon").symlink_to(f"{APP}.svg")
    (app / "AppRun").symlink_to("usr/bin/drift")
    package = stage / f"Drift-{version}-x86_64.AppImage"
    run(
        "mksquashfs",
        app,
        stage / "image.squashfs",
        "-comp",
        "gzip",
        "-all-root",
        "-noappend",
        "-no-progress",
        "-processors",
        "2",
    )
    with package.open("wb") as stream, (stage / "image.squashfs").open("rb") as payload:
        stream.write(data)
        shutil.copyfileobj(payload, stream)
    package.chmod(0o755)
    if output(package, "--appimage-extract-and-run", "--version") != f"Drift {version}":
        raise RuntimeError("AppImage startup failed")
    shutil.copy2(package, out / package.name)


def flatpak(root, stage, out, version):
    app = stage / "flatpak"
    desktop_tree(root, app / "files")
    (app / "metadata").write_text(f"""[Application]
name={APP}
runtime=org.freedesktop.Platform/x86_64/25.08
sdk=org.freedesktop.Sdk/x86_64/25.08
command=drift

[Context]
shared=network;ipc;
sockets=wayland;fallback-x11;
devices=dri;
filesystems=xdg-download;

[Session Bus Policy]
org.freedesktop.Notifications=talk
org.kde.StatusNotifierWatcher=talk
org.freedesktop.secrets=talk
""")
    run("flatpak", "build-finish", "--command=drift", app)
    repo = stage / "repo"
    run("flatpak", "build-export", "--no-update-summary", repo, app, "development")
    package = stage / f"Drift-{version}-x86_64.flatpak"
    run("flatpak", "build-bundle", repo, package, APP, "development")
    verification = stage / "verify"
    run("ostree", f"--repo={verification}", "init", "--mode=archive-z2")
    run("flatpak", "build-import-bundle", verification, package)
    if APP not in output("flatpak", "repo", "--branches", verification):
        raise RuntimeError("Flatpak import failed")
    shutil.copy2(package, out / package.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "deb",
        type=Path,
        help="Output of packaging/build-deb.sh from this trusted checkout",
    )
    parser.add_argument("--out", type=Path, default=Path("dist"))
    parser.add_argument(
        "--runtime",
        type=Path,
        help="Cached x86_64 type-2 runtime, subject to the same digest check",
    )
    parser.add_argument(
        "--format", choices=["rpm", "flatpak", "appimage", "all"], default="all"
    )
    args = parser.parse_args()
    if (
        output("dpkg-deb", "-f", args.deb, "Architecture") != "amd64"
        or output("dpkg-deb", "-f", args.deb, "Package") != "drift"
    ):
        parser.error("An amd64 Drift DEB is required")
    version = output("dpkg-deb", "-f", args.deb, "Version")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        parser.error("Expected a three-part release version")
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="drift-pack-") as tmp:
        stage = Path(tmp)
        root = stage / "root"
        run("dpkg-deb", "-x", args.deb, root)
        if args.format in ("all", "rpm"):
            rpm(root, stage, args.out, version)
        if args.format in ("all", "flatpak"):
            flatpak(root, stage, args.out, version)
        if args.format in ("all", "appimage"):
            appimage(root, stage, args.out, version, args.runtime)
