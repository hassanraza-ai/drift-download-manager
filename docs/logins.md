# HTTPS site logins

Use a login only for a service you are authorized to access. Saved logins are optional. A profile belongs to an exact HTTPS origin, including its port. Drift keeps the profile name in the queue and the credential in the current user's system keyring. macOS uses Keychain, Windows uses Credential Manager, and Linux needs an unlocked Secret Service provider. Portable mode still uses the computer's keyring.

## Set or replace a login

Pass a single JSON object on standard input to `drift login set NAME HTTPS_ORIGIN --stdin`. Use a password manager that can pipe the record directly. Drift rejects interactive terminal input so the secret is never echoed. Choose a nonsecret name of up to 64 ASCII letters, digits, periods, underscores and hyphens.

The following are dummy examples of the accepted JSON formats.

```json
{"method":"basic","username":"example","password":"example-only"}
```

```json
{"method":"digest","username":"example","password":"example-only"}
```

```json
{"method":"bearer","token":"example-only"}
```

```json
{"method":"cookie","value":"session=example-only"}
```

Avoid placing actual passwords or cookies in command arguments, the clipboard or URLs. A cookie profile sends its supplied Cookie header to the entire origin, including other paths on that origin. It does not import browser state, parse Set-Cookie or refresh expired sessions. The input limit is 16 KiB. Operating systems may impose smaller limits.

## Use or remove a login

For a profile named `reports` saved for `https://files.example`, use the following commands or enter `reports` in the desktop HTTPS login field.

```sh
drift dav https://files.example/team/ --login reports --json
drift add https://files.example/team/report.csv --login reports
drift login forget reports
```

Credentials are dropped on a cross-origin redirect. Digest retries a challenge once and keeps the challenge in memory for that transfer. Login profiles are unavailable for mirrors, external video tools and non-HTTPS requests. Forgetting a profile affects future transfers. Pause active transfers first if you want to stop use immediately. Forgetting a login does not revoke a token on the server or remove history. URLs with query parameters may contain other private data, including in private exports. Default exports omit queries and fragments.
