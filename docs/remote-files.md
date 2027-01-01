# Remote file transfers

These instructions apply to source builds. Use only servers and files you have permission to access. Give Drift an explicit file URL. Browser capture, clipboard detection, stream playlists and site projects remain restricted to HTTP and HTTPS.

## Browse a folder

In **Add download**, expand **Browse FTP or WebDAV**. Enter a folder URL ending in a slash and choose **List files**. Open a folder to see its children. **Back** returns to the previous folder. Select individual files or **Select files** to include every file in the current folder. Add the selection to the link list before moving to another folder. Existing links are retained.

Listing requests metadata only. Review the resulting links, destination and queue before choosing **Start downloads** or saving the jobs paused. The FTP browser uses anonymous MLSD. For a private WebDAV collection, enter the HTTPS login profile below the browser before requesting the listing. Custom proxy settings are unavailable for browsing.

## FTP and FTPS

```sh
drift ftp-list ftpes://files.example/pub/ --json
drift add ftpes://files.example/pub/report.csv
drift add ftps://files.example/pub/archive.zip --later
drift add ftp://files.example/pub/readme.txt
```

The scheme `ftpes` requires explicit TLS on the FTP control connection, usually port 21. The scheme `ftps` starts with TLS, usually on port 990. Both require TLS 1.2 or newer and a trusted server certificate. Plain FTP is unencrypted. All three use anonymous login and binary transfers. Passive mode is the default. Drift uses system curl at `/usr/bin/curl` on Linux and macOS or `System32\curl.exe` on Windows. The executable must support the selected protocol. By default transfers run directly, with curl's user configuration disabled. Credentials in URLs, HTTP headers and mirror options are rejected. Local process inspection can show the file path, proxy endpoint and exceptions.

### Private FTP certificate authorities

Leave the trust settings unchanged for public servers. For a private FTPS or FTPES service, an administrator can supply a PEM certificate bundle. To use it, set `DRIFT_FTP_CA_FILE` to an absolute local file path before launching Drift. On Windows use a drive path. The file applies to every encrypted FTP connection in that Drift process, so use only a bundle from a trusted administrator. A missing bundle stops the connection. Restart Drift without the variable to restore normal trust settings.

Drift passes the file to [curl’s certificate option](https://curl.se/docs/manpage.html#--cacert) without adding a root to the operating system. The endpoint still needs a certificate valid for its hostname. The setting never comes from a download link, queue or imported project.

### Proxy for passive downloads

In **Connection and proxy**, enter a manual HTTP, HTTPS, SOCKS4, SOCKS4a, SOCKS5 or SOCKS5h proxy URL. Use a comma-separated list for **Exceptions**. These settings override environment proxy exceptions. HTTP and HTTPS proxies must allow CONNECT to both the control port and the server's passive data ports. Check that your system curl supports the proxy scheme. Active FTP, directory browsing and SFTP cannot use this setting. PAC files and saved proxy logins require HTTP or HTTPS downloads.

```sh
drift add ftpes://files.example/pub/report.csv --proxy https://relay.example:8443 --no-proxy local.example
```

Use `ftp-list` with a directory URL ending in a slash. The server must support MLSD and return UTF-8 names. Drift lists one level and accepts at most 4 MiB or 10,000 child entries. Use the displayed URL with `add` for a file or with `ftp-list` for another directory. The JSON format also reports collection status, size and the server's modification time when available. Directory traversal entries and links reported as special file types are skipped.

### Active FTP

For a server that requires an incoming data connection, select **Use active FTP** in Add download after entering an FTP directory or file URL. The option applies to the current dialog and persists with the jobs it creates. It does not change network settings. Both computers must be able to establish the data connection. A firewall or NAT may block it.

```sh
drift ftp-list ftpes://files.example/pub/ --ftp-active --json
drift add ftpes://files.example/pub/report.csv --ftp-active
```

### FTP text files

Drift preserves the original bytes by default. For an FTP, FTPES or FTPS link ending in `.txt` or `.csv`, choose **Convert FTP text line endings** or run `drift add ftpes://files.example/pub/report.csv --ftp-ascii`. The server and client handle text mode. Conversion may change line endings and file size. Drift checks any supplied digest against the converted bytes. Pausing this mode loses the byte offset, so resuming starts from the beginning. Choose binary mode for exact copies or resumable downloads.

## SFTP

```sh
drift add sftp://files.example/home/dev/report.csv --ssh-user dev --ssh-host-key "$VERIFIED_FINGERPRINT"
```

Obtain the server's OpenSSH SHA-256 host fingerprint through a trusted channel before connecting. A mismatched key stops the connection. Load an Ed25519 client key into your SSH agent first. Drift uses `SSH_AUTH_SOCK` on Unix and the OpenSSH agent pipe on Windows. The queue retains the username and public host fingerprint. Private keys stay with the agent. Leave **SFTP login** blank to use the agent.

### Remember an SSH host

In **Add download**, enter an SFTP file URL and choose **Check SSH host**. Drift requests the server key without signing in. Verify the SHA-256 fingerprint with the server administrator through a trusted channel. Choose **Trust and save this host** only after it matches. For a known server, choose **Use saved fingerprint**. Enter the SSH username and start the download. Review one server and port at a time.

The CLI can perform the same check. Supply the independently verified fingerprint in `VERIFIED_FINGERPRINT` before the second command.

```sh
drift ssh-check sftp://files.example/home/dev/report.csv
drift ssh-check sftp://files.example/home/dev/report.csv --trust "$VERIFIED_FINGERPRINT"
drift add sftp://files.example/home/dev/report.csv --ssh-user dev --ssh-host-key known_hosts
```

Drift uses a private `known_hosts` file in its profile. It records a single OpenSSH public key per exact hostname and port. It does not read or modify the system SSH files. The queue stores the verified fingerprint with each job. Reconnecting checks both the job pin and any saved host entry before using credentials. A key change stops the transfer even if a different fingerprint was supplied manually. Contact the server administrator before making any changes. For a confirmed key rotation, close Drift, back up its profile and remove only the obsolete entry. Check the server again and create a new job with the new fingerprint. Existing jobs retain their old pins.

### Optional saved SFTP password

If the server uses password authentication, supply a password from a secret manager through standard input. The first command expects a single UTF-8 password, followed by an optional newline. Replace the sample server and username. Use the same verified fingerprint when adding the download.

```sh
drift login set-sftp reports sftp://files.example/ dev "$VERIFIED_FINGERPRINT" --stdin
drift add sftp://files.example/home/dev/report.csv --ssh-user dev --ssh-host-key "$VERIFIED_FINGERPRINT" --ssh-login reports
drift login forget-sftp reports
```

The first command creates or replaces a system keyring entry. The final command removes it. In the desktop, enter the profile name in **SFTP login**. Drift verifies the server key before requesting the saved password. A different username, server, port or key stops the login. There is no automatic fallback to the SSH agent. SFTP and HTTPS profiles are separate. Portable mode does not use system keyring logins. Interactive host-key enrollment remains unavailable.

## WebDAV

```sh
drift dav https://files.example/shared/ --json
drift add https://files.example/shared/archive.zip
```

Use a direct collection URL ending in a slash. Drift requests one directory level with PROPFIND, accepts up to 4 MiB of XML and shows successful same-origin children. The JSON response includes available size, modification time, ETag and collection status. Pick a file URL for a normal HTTP transfer. Listing does not follow redirects. These examples use public or anonymous collections.

## Recovery

FTP, FTPS and SFTP use one data stream. Drift saves completed 64 KiB blocks and rereads the unfinished block after a restart. A changed size or modification time causes a fresh transfer. Without a modification time, restarting fetches the full file. A server may return the same metadata for different content. Supply a trusted `--checksum sha256:HEX` to verify the result before publication. For WebDAV, the HTTP engine checks range support and validators.

For the Linux loopback test, build the workspace and use a Python virtual environment with `pyftpdlib==2.2.0`, `pyopenssl==26.5.1` and `asyncssh==2.25.0`. Run `python tools/file_probe.py` with curl, OpenSSL and the OpenSSH client tools installed. The script uses temporary profiles, keys and servers. It checks the resumed offset against Drift's bitmap, verifies the result bytes and rejects a wrong SFTP host key.

The hosted macOS job runs the same checks with Homebrew OpenSSL. The test first rejects the untrusted local FTPS and FTPES certificates, checks that a missing bundle fails and then supplies the temporary CA file for both protocols. The system trust store stays unchanged. It exercises WebDAV, FTP and SFTP transfers with a unique disposable SFTP login scoped to the loopback server. The job removes that login on exit. Do not run the Windows fixture against a personal profile.

Run `python tools/sftp_login_probe.py` in the same environment with GNOME Keyring and D-Bus to check password authentication. It uses a temporary keyring and verifies the server receives no password for an account mismatch or an incorrect host key.
