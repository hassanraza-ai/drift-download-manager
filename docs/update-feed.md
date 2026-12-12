# Signed update feed

Configure release builds with `DRIFT_UPDATE_FEED` set to the HTTPS URL of the signed document and `DRIFT_UPDATE_PUBLIC_KEY` set to the Base64-encoded raw Ed25519 public key. Cargo embeds both values when it builds Drift. Keep the signing private key with the release operator.

```sh
python3 packaging/sign-update.py release-ed25519.pem manifest.json update.json
```

The signing tool uses OpenSSL 3, writes the envelope to a new file, and prints the public key value for the build. Publish the completed envelope at the configured feed URL after publishing its packages. The feed URL must serve the document directly over HTTPS.

```json
{
  "schema": 1,
  "channel": "stable",
  "version": "1.0.0",
  "issued_at": 1800000000,
  "expires_at": 1800604800,
  "notes": "https://downloads.example.test/drift/release-notes",
  "artifacts": [
    {
      "platform": "windows",
      "architecture": "x86_64",
      "url": "https://downloads.example.test/drift/1.0.0/drift.msi",
      "bytes": 123456,
      "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    }
  ]
}
```

Use Unix timestamps, a lifetime of at most 31 days, and one package per platform and architecture pair. Set `bytes` and `sha256` from the final package. Common platform names are `windows`, `macos`, and `linux`. Use Rust architecture names such as `x86_64` and `aarch64`.

The manually dispatched **Drift release candidate packages** GitHub workflow builds Linux, macOS, and Windows artifacts with a pinned Rust toolchain. Each runner uploads its packages, a CycloneDX SBOM, and a `SHA256SUMS` file as CI artifacts. Generate the public feed from the final signed distribution packages because signing changes the package checksums. [CycloneDX for Cargo](https://github.com/CycloneDX/cyclonedx-rust-cargo)

Open **About Drift** to check for updates, review the release notes, or save a verified update package. Configured builds also check in the background shortly after startup and every 24 hours.

Run `drift update check` for the current build and the available package, if any. Run `drift update download FILE` to save a verified package to a new file or `drift update verify FILE` to check a package you already downloaded. Drift verifies the feed signature, version, channel, and expiry before checking the package size and checksum. Installation uses your package manager or the downloaded installer.
