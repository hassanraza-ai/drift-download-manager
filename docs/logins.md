# HTTPS site logins

Use a login only for a service you are authorized to access. Saved logins are optional. A profile belongs to an exact HTTPS origin, including its port. Drift keeps the profile name in the queue and the credential in the current user's system keyring. macOS uses Keychain, Windows uses Credential Manager, and Linux needs an unlocked Secret Service provider. Portable mode disables system keyring logins.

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

Avoid placing actual passwords or cookies in command arguments, the clipboard or URLs. By default a cookie profile sends its supplied Cookie header to the entire origin, including other paths on that origin. It ignores Set-Cookie responses. The input limit is 16 KiB. Operating systems may impose smaller limits.

### Sign in with a two-field form

For a service you control or have permission to use, check the HTTPS form action and field names with the site operator. Pipe the following JSON format from your password manager to `drift login form members https://files.example/signin --stdin`. Replace the example action, field names and session cookie name with the site's values. Choose a new profile name unless you intend to replace a saved login.

```json
{"username_field":"account","password_field":"pass","username":"example","password":"example-only","cookie_name":"sid"}
```

Drift makes a single URL-encoded POST. The action must have no query, fragment or embedded credentials. Drift ignores redirects and keeps the existing login on refusal. The server must return 200, 204, 302 or 303 with one cookie of the requested name. It must specify `Secure`, `Path=/` and a future expiry or positive Max-Age. Domain cookies, partitioned cookies and session-only cookies are unsupported.

After sign-in, the keyring record contains the action, field names, named cookie and absolute expiry. Drift discards the submitted username and password. Choose `members` in the desktop HTTPS login field or pass `--login members` to download from the same HTTPS origin. The cookie applies to all paths on that origin. Sign in again when it expires or the site revokes it. Use `drift login forget members` to remove it locally.

Forms requiring extra fields, CSRF tokens, interactive verification or multi-step sign-in need the site's normal sign-in flow. Use the service's supported download links in those cases.

### Windows enterprise sites

For a Windows HTTPS download or a WebDAV folder, choose the authentication method your administrator specifies. Use one of these synthetic records with the same keyring command. A username and password are both required.

```json
{"method":"negotiate","username":"user@example.invalid","password":"example-only"}
```

```json
{"method":"ntlm","username":"EXAMPLE\\user","password":"example-only"}
```

Drift asks [Windows WinHTTP](https://learn.microsoft.com/en-us/windows/win32/winhttp/authentication-in-winhttp) to handle the selected server challenge. Negotiate can use Kerberos where the domain and server support it. It does not guarantee Kerberos. Use this only where the site's authentication policy permits it. Drift disables automatic logon, cookie handling and automatic redirects on these requests. It supplies the named profile only for the exact HTTPS origin after an appropriate server challenge.

This path uses Windows proxy settings. Custom proxy and PAC overrides, proxy credentials and offline site projects are unsupported with these profiles. Other platforms reject the records. Verify with a test account on your own domain before using this preview for work.

### Renew cookies for one run

Use the following format for a service that updates its cookie during a transfer or crawl.

```json
{"method":"cookie","value":"session=example-only","renew":true}
```

Use an empty value to start with no cookies. Otherwise supply semicolon-separated name and value pairs. The starting cookies apply to the entire HTTPS origin. During a run, Drift accepts Set-Cookie updates for that exact host and port, applies path and expiry rules and ignores partitioned cookies and broader domains. It keeps at most 64 cookies with a combined request header of 16 KiB. Each update is limited to 4 KiB. The session lives in memory. Each new job, restarted transfer or crawl reloads the original profile from the keyring. If a site invalidates that original value, update the saved profile before retrying. Drift does not sign in through a web form or read browser cookies.

## Send a saved header profile

Use the same `login set` command to store a header profile in the system keyring. Select its name with `--login` or the desktop **HTTPS login** field. All fields belong to the same HTTPS origin. Drift drops them on a redirect away from that origin.

```json
{"method":"headers","fields":[{"name":"X-Api-Key","value":"example-only"},{"name":"Accept-Language","value":"en"}]}
```

Supply 1–12 distinct fields. Supported names are `Accept`, `Accept-Language`, `X-Api-Key`, `X-Auth-Token`, `X-Access-Token`, `X-Requested-With` and custom names beginning with `X-Download-`. Names are case-insensitive and limited to 80 bytes. Each value can contain up to 4,096 printable ASCII characters. The 16 KiB profile limit still applies. Use a dedicated cookie, bearer, Basic or Digest profile when the site requires that authentication scheme.

## Authenticate to an HTTPS proxy

Set a separate profile using `drift login set office https://proxy.example:8443 --stdin`. Supply a JSON record like the following through standard input.

```json
{"method":"proxy_basic","username":"example","password":"example-only"}
```

In **Add download**, expand **Connection and proxy**. Enter the HTTPS proxy URL and the profile name `office`. The same section accepts a comma-separated exception list, user agent, connect timeout and stall timeout. Alternatively run the command below.

```sh
drift add https://files.example/report.pdf --proxy https://proxy.example:8443 --proxy-login office --no-proxy localhost,internal.example
```

Use an HTTPS proxy with a trusted certificate. Drift supplies Basic proxy authorization when connecting to that proxy. HTTP 407 means the proxy needs a valid login. Proxy profiles are separate from site login profiles even at the same origin. Use `--login` as well if the destination needs its own credentials. The automatic Basic credentials are restricted to HTTPS proxies. Unauthenticated HTTP and SOCKS proxies support the same URL and exception fields without a login. Integrated enterprise authentication remains unsupported.

## Use or remove a login

For a profile named `reports` saved for `https://files.example`, use the following commands or enter `reports` in the desktop HTTPS login field.

```sh
drift dav https://files.example/team/ --login reports --json
drift add https://files.example/team/report.csv --login reports
drift login forget reports
```

Credentials are dropped on a cross-origin redirect. Digest retries a challenge once and keeps the challenge in memory for that transfer. Login profiles are unavailable for mirrors, external video tools and non-HTTPS requests. Forgetting a profile affects future transfers. Pause active transfers first if you want to stop use immediately. Forgetting a login does not revoke a token on the server or remove history. URLs with query parameters may contain other private data, including in private exports. Default exports omit queries and fragments.


## Use a local PAC file

For HTTP and HTTPS downloads, Drift can read a small subset of proxy auto-configuration (PAC) rules. Use only a policy you trust. It controls which server receives requests. Drift saves the policy text in the job, including internal host names. Do not put secrets in the file. Changes to the original file do not change queued jobs.

```js
function FindProxyForURL(url, host) {
    if (isPlainHostName(host)) return "DIRECT";
    if (host === "intranet.example.org") return "DIRECT";
    if (dnsDomainIs(host, ".example.org")) return "HTTPS proxy.example.org:8443";
    if (shExpMatch(host, "*.example.net")) return "SOCKS5 relay.example.net:1080";
    return "PROXY proxy.example.org:8080";
}
```

Save your policy as `office.pac`. In **Add download**, expand **Connection and proxy**, then **Proxy auto-configuration (PAC)** and paste the rules. To change a saved policy, pause an ordinary HTTP download and open its transfer settings. For the CLI, use the following form.

```sh
drift add https://files.example.org/manual.pdf --pac office.pac --later
```

The first matching condition wins. End with one unconditional return. Use up to 64 separate `if` statements and 16 KiB of ASCII. Write host names in lowercase. Use single or double quotes and a semicolon after each return. Host equality accepts `==` and `===`. The domain test matches a literal suffix. Include the leading dot for subdomains. The shell expression test accepts a literal host or a leading `*.` followed by a literal domain.

Each return selects one route. Use `DIRECT` or one of `PROXY`, `HTTPS`, `SOCKS4`, `SOCKS4A` and `SOCKS5` with a DNS name, IPv4 address or bracketed IPv6 address and an explicit port, such as `HTTPS [::1]:8443`. PAC routes `SOCKS4A` and `SOCKS5` resolve destination names on the proxy. For manual settings, `socks4a://` and `socks5h://` use proxy-side lookup. Use `socks4://` or `socks5://` for local lookup. Leave the manual proxy, proxy login and exception fields blank.

Drift parses the rules as data. It never runs JavaScript or fetches remote scripts. Unsupported policies are rejected, including comments, proxy chains, URL tests, arbitrary wildcards, DNS lookups, variables and compound conditions. A failed proxy connection does not trigger a direct connection. The external video helper cannot use these policies.
