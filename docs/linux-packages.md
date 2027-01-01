# Linux development packages

Start with a trusted checkout on x86-64 Linux. Use the [DEB build instructions](../README.md) and install the RPM, OSTree, Flatpak and SquashFS command-line tools. The packaging job uses the Ubuntu 22.04 baseline to keep the required glibc version low. A build made on a newer machine can require a newer runtime.

```sh
sudo apt-get install rpm flatpak ostree squashfs-tools cpio desktop-file-utils curl
cargo build --workspace --locked --release -j 1
packaging/build-deb.sh
python3 packaging/linux.py dist/drift_0.4.0_amd64.deb
```

Use only artifacts produced by this build. The script runs the AppImage to check its version. Pass `--format rpm`, `--format flatpak` or `--format appimage` for an individual build. The input file name follows the Cargo version. None of these development packages carries a publisher signature.

- The RPM includes native messaging manifests, including a second Mozilla path for 64-bit RPM-based systems. The build uses a temporary RPM database, checks required files and verifies package digests. This does not verify dependency resolution on Fedora.
- The AppImage uses the x86-64 type-2 runtime at commit `fedfad5` with a pinned SHA-256. Pass `--runtime PATH` to reuse a cached copy. The smoke test uses extract-and-run without FUSE. The transient mount cannot supply a permanent browser-host path. Use a separate stable host installation for browser integration.
- The Flatpak bundle declares the Freedesktop 25.08 x86-64 runtime and the development branch. The build checks export and import into an isolated OSTree repository. It requests access to the Downloads folder, display, GPU, networking, notifications, the tray watcher and the session secret service. Other locations and external helpers may be unavailable. Native browser integration needs a separate host or a portal. Do not assume a sandboxed Firefox or Chromium can find a native host installed outside its sandbox.

Before release, test installation, startup, transfers, desktop integration, upgrades and removal on clean machines. Keep user data when uninstalling. Disable start at login before removing a native package.

### Check start at login and link review

Open **Settings → Desktop integration** to change start at login, or run `drift startup status`, `drift startup enable` or `drift startup disable` from the installed binary. This setting is per user and takes effect immediately. For a native installation in a path containing a percent sign, Drift uses `/usr/bin/env` to pass the path as one argument. If a previous entry for this path failed to launch, disable and enable it again. Drift leaves edited entries and entries belonging to other installations alone.

For an isolated Linux test, build the debug workspace and run the following with Xvfb, D-Bus, PyGObject and AT-SPI installed.

```sh
DRIFT_ISOLATED_BUS=1 GSETTINGS_BACKEND=memory xvfb-run -a dbus-run-session -- /usr/bin/python3 -P tools/accessibility_probe.py --launchers
```

This test uses a temporary home and XDG profile. GIO launches the registered entry, then opens a web shortcut and a Drift link through the two packaged desktop files. The test checks the review field and cancels both requests before any download. It also checks removal of the login entry. A real logout and login, distribution package uninstall and interactive file manager menus remain separate release checks.
