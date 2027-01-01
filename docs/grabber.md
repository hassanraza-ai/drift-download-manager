# Save documentation for offline use

Choose **Site grabber** in the desktop sidebar. In **1. Sources and scope**, enter an HTTP or HTTPS start address and choose an empty folder dedicated to this project. The path prefix restricts which pages and assets Drift can request. For example, `/manual/` includes its subdirectories but excludes stylesheets at `/assets/`. Choose `/` if the site needs assets from other directories. Only copy content you have permission to save.

Use a regular project folder. Drift rejects a symbolic link or Windows directory junction as the project root or a nested site folder. If an existing project has been redirected, select its actual folder before resuming or reviewing failed pages.

If the site serves stylesheets from another host, enter its exact HTTPS origin in **Optional CSS origin**, such as `https://static.example.org`. The CLI project field is `stylesheet_origin`. Leave it empty if you do not need a separate CSS host. This option permits stylesheet URLs ending in `.css` on one additional public HTTPS origin. Drift accepts only `text/css` responses there. It checks that origin's robots rules separately. Other pages on that host stay outside the project. Redirects stay on the resource’s original site.

For documentation split between sites, choose **Add additional page origin**. List up to eight exact HTTPS origins. A host entry does not include sibling hosts or subdomains. Use **Add start URL** to include multiple starting pages on the main site or a listed site. All page sites use the same path prefix, filters and total project limits. Each gets its own robots rules. Only add hosts you trust and have permission to copy.

To allow a second site in a TOML project, include both fields below. Omit both to stay on the initial page site.

```toml
same_host = false
page_origins = ["https://reference.example.org"]
```

In **2. Limits and filters**, open **Filters and file size**. Then set the maximum size of one response and optionally add one rule per row. For example, the include rule `[.](html|css)$` follows links ending in those extensions. An exclusion like `/private/` takes precedence. To keep only HTML and CSS, add two MIME rows with `text/html` and `text/css`. MIME filters discard unmatched responses after fetching them. Empty filter lists allow all types and URLs within the scope. Use **Remove** to delete a row.

Set the maximum depth, resource count, byte budget and time between requests. Choose **Review project** to check the addresses, output, filters and request limits. In **3. Review and save**, choose **Save paused project** to initialize a new project without making network requests, or **Start or resume** to begin. Saving a paused project requires a new or empty folder.

You can close the project window and keep working in Drift. Reopen it from the sidebar to see progress or pause. Drift checks for pauses while receiving files, storing large assets and rebuilding archives. DNS lookup, parsing and disk operations can delay a pause. An interrupted response starts again from its beginning. Previously committed URLs remain available.

### Keep website folders

Turn on **Keep safe website folder names** before starting a project, or set `preserve_paths = true` in TOML or `"preserve_paths": true` in JSON. The first HTML page stays at `site/index.html`. For example, the page at `/Guides/Setup?mode=one` becomes `Guides/Setup_q_<hash>.html`. The hash includes the query so variants stay separate. Both the site and ZIP use the same relative links, including links back to the index, style sheets, pictures and optional warning pages.

Folder names use ASCII letters, numbers, hyphens and underscores. Long, encoded or reserved names and conflicting folder capitalization fall back to a flat hash. A file extension comes from the downloaded content type. Directory links are refused. Keep the output directory private and avoid changing its contents during export. Leave this option off to keep filenames and directories from revealing parts of the source path. The report and database still contain full URLs.

### Review failures and resume

Choose the original directory in **1. Sources and scope**, then **Load saved project from folder**. Review the saved counts and any failed pages. The list shows 20 failures at a time. Use **Next failures** and **Previous failures** to page through them. The displayed addresses omit queries and fragments. The project database and report may contain complete private addresses.

Loading a project leaves failures unchanged. Review the loaded addresses and login profile before starting. Choose **3. Review and save** and **Start or resume** to retry failed pages and continue pending requests.

## Warn before leaving the offline copy

With **Offline links** selected, enable **Warn before opening links outside the offline copy** or set `warn_external` to true in a new project. Unsaved HTTP and HTTPS links in anchors and image maps lead to a local confirmation page. Review the address and click it to visit the live site, or go back to stay offline. Each page can list up to 10,000 distinct destinations. Further destinations show a limit message.

The option starts off. Saved links and assets keep their local paths. The ZIP includes confirmation pages, while the WARC keeps original responses. Unsaved links can contain private query parameters. Keep the offline directory and archives private.

## Use a saved site login

For content you have permission to archive, enter the name of a [saved login](logins.md) in **HTTPS login** or add `"auth_profile": "private-docs"` to the project JSON. A profile matches the exact main HTTPS origin including the port. Drift fetches robots rules and resources from additional page and stylesheet hosts anonymously. With [cookie renewal](logins.md#renew-cookies-for-one-run) enabled, this crawl can use updated cookies from that exact HTTPS origin. Requests for robots rules neither send nor update these cookies. Closing the crawl discards the updates. An empty login field uses anonymous requests throughout.

Keep authenticated projects private. Their database, files and archives can include personal content and signed links. The project records the profile name so the next crawl can request credentials from the keyring. Review the origin, scope and profile name before starting a project supplied by someone else.

## Command line

Save the following example outside the output directory as `manual.json`. Change the address and path for your site. Use an absolute output directory for consistent resumption from different working directories.

```json
{
  "name": "Manual",
  "start_urls": ["https://example.org/manual/"],
  "path_prefix": "/manual/",
  "output_dir": "./offline-manual",
  "levels": 3,
  "max_pages": 250,
  "max_bytes": 100000000,
  "max_file_bytes": 8388608,
  "exclude": ["/private/", "[?&]print="],
  "mime_allow": ["text/html", "text/css", "image/*", "font/*"],
  "delay_ms": 500,
  "concurrency": 2,
  "rewrite_links": true,
  "zip": true,
  "warc": false
}
```

Run `drift grab manual.json --json`. Run it again with the same settings to retry failures or finish an interrupted project. The CLI returns an error if pages failed. If the site responds with HTTP 429 or 503, Drift stops and saves the retry time. Wait until that time before resuming. A new configuration needs a new output directory.

### TOML and explicit start modes

A file ending in `.toml` accepts the same fields and defaults. For example, save the following as `manual.toml` outside the project directory.

```toml
name = "Manual"
start_urls = ["https://example.org/manual/"]
output_dir = "./offline-manual"
path_prefix = "/manual/"
levels = 3
max_pages = 250
delay_ms = 500
```

- `drift grab manual.toml --start` starts a new project and refuses an existing database.
- `drift grab manual.toml --resume --json` requires an existing project with matching settings. The progress object includes `schema`, `done`, `pending`, `failed`, `skipped`, `bytes` and `last_error`.
- Omit both flags to start or resume automatically. Both flags also work with JSON. A relative output path is resolved against the working directory.

## Files

- Open `site/index.html` for an HTML starting page. By default, assets get a fixed-length hash of the URL and a MIME-based extension. Different queries have different names. The first start URL must return HTML to create an index.
- `project.sqlite` contains original response bodies, digests, settings, robots rules and the queue. New responses with identical bytes share a single stored body. The project budget counts each URL separately. Drift checks the original bytes against their SHA-256 before export. Resuming skips successful fetches. Use a new directory to refresh saved content.
- `report.json` lists URLs, filenames, original digests, sizes, failures and policy exclusions. `site.zip` contains the offline copies. `site.warc` contains WARC 1.1 request and response records for successful resources, with normalized HTTP headers and original bodies. It omits cookies, redirect hops and raw session headers.
- Keep projects private. URLs can contain sensitive query strings. The database, site and each optional archive take separate disk space. Allow additional space for SQLite transactions and temporary files. Rebuilding replaces generated outputs.

## Large files

After 4 MiB, binary responses switch from memory to a temporary file in the project folder. Drift stores the finished body in 1 MiB database chunks and verifies the SHA-256 digest as it writes. Site, ZIP and WARC exports read one chunk at a time and verify each body before replacing the file. Older projects with inline bodies remain readable. Use the new version to reopen projects containing chunked files.

Each request has a 60-second read timeout. When the remaining per-file allowance exceeds 64 MiB, the total request deadline increases from one minute to one hour. Higher file allowances reduce the number of concurrent requests. Disk usage can temporarily exceed the project budget because it includes staged files, database transactions and each selected output.

## Limits

The main public site uses port 80 or 443. Additional page sites and the optional separate CSS site use HTTPS on port 443. Drift pins public DNS answers, ignores proxy settings and rechecks scope and robots rules at each redirect. It follows up to ten redirects per resource. Drift follows up to five same-origin redirects to retrieve robots rules and caches them for 24 hours. A missing robots file (404 or 410) allows crawling. Other errors stop the project. By default Drift sends one request at a time. Set **Concurrent requests** (`concurrency`) from one to eight to overlap slow responses at the same depth and origin. All requests still use the project delay of at least 200 ms between starts. Drift reserves one full file allowance for each concurrent request, up to 128 MiB of combined payload or the remaining project budget. When the remaining budget is small, Drift returns to one request at a time. A 429 or 503 during a batch saves the retry time and drops outstanding requests. Resuming can repeat uncommitted work. Results are committed in crawl order. No cookie jar is maintained.

The page limit includes assets, failures and skipped entries. Depth starts at zero and applies to assets too. The byte budget counts stored original bodies, excluding headers and robots. The default file limit is 32 MiB. For larger binary files raise both the file and project limits. A file can be up to 2 GiB and a project up to 20 GiB. HTML, XHTML and CSS must fit in 64 MiB for parsing. Filters use Rust regular expressions against normalized URLs. `include` applies to discovered links. `exclude` applies to all project URLs.

The exporter resolves links after crawling, so cycles can be resolved against the complete set of saved files. It targets UTF-8 static pages. It handles common HTML links, source sets with embedded data URLs, CSS imports, escaped URLs and image sets. Script-generated pages and cross-origin assets may need the original website. External links can open a network connection. Treat archived files as untrusted. The grabber does not run JavaScript.

## Scoped public verification

The optional **public_docs** CI job runs `tools/docs_probe.py` on ten documentation origins. The Django trial explicitly permits its static stylesheet host. For an HTML redirect, the probe follows a local fallback anchor to the saved manual without executing a script. Each project is limited to 20 entries including stylesheets, two levels, 16 MiB of original bodies and at least one second between requests. The first trial interrupts a real crawl after the index commits and checks its timestamp and digest on restart.

The probe compares each original in SQLite with the report digest, every ZIP member with the corresponding exported file, and the complete set of files before and after re-export. A browser with scripts and network access disabled reads the ZIP through an intercepted test origin and checks for parsed stylesheets and a linked page with text. Only aggregate results are retained. These samples exercise a bounded part of each manual. Resources outside the project limits can still require network access in a normal browser.
