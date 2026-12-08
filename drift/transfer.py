"""Stream HTTP files and keep validated partial byte ranges on disk."""

from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from datetime import timedelta
from email import policy
from email.message import Message
from email.utils import parsedate_to_datetime
import http.client
import json
import os
from pathlib import Path
import re
import shutil
from threading import Event
from urllib.error import HTTPError, URLError
from urllib.parse import unquote, urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener

from . import __version__

CHUNK_SIZE = 256 * 1024
MIN_SEGMENT = 2 * 1024 * 1024
TIMEOUT = 10
CONTENT_RANGE = re.compile(r"bytes (\d+)-(\d+)/(\d+)", re.IGNORECASE)
STRONG_ETAG = re.compile(r'"[\x21\x23-\x7e\x80-\xff]*"')


class Paused(Exception):
    """The user interrupted a transfer."""


class DownloadError(Exception):
    """An error suitable for display in the download list."""


class RangeMismatch(DownloadError):
    """The server stopped honoring the negotiated byte ranges."""


class HTTPOnlyRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        try:
            validate_url(newurl)
        except ValueError:
            fp.close()
            raise DownloadError("The server redirected to an unsupported URL.") from None
        return super().redirect_request(req, fp, code, msg, headers, newurl)


@dataclass(frozen=True)
class Source:
    url: str
    name: str
    size: int | None
    validator: tuple[str, str] | None = None


def validate_url(value):
    value = value.strip()
    try:
        parts = urlsplit(value)
        port = parts.port
        if (
            parts.scheme not in {"http", "https"} or not parts.hostname
            or parts.username is not None or parts.password is not None
            or port == 0 or any(character.isspace() or ord(character) < 32 for character in value)
        ):
            raise ValueError
        # urllib needs an ASCII URL. Preserve escapes and query parameters as supplied.
        value.encode("ascii")
    except ValueError:
        raise ValueError("Enter a valid HTTP or HTTPS URL with any spaces or Unicode percent-encoded.") from None
    return value


def safe_name(value):
    name = re.sub(r'[<>:"/\\|?*\x00-\x1f\x7f-\x9f]', "_", value).strip(" .")
    name = re.sub(r'[\u202a-\u202e\u2066-\u2069]', "", name).strip(" .")
    if not name:
        return "download"
    stem, suffix = os.path.splitext(name)
    if re.fullmatch(r"CON|PRN|AUX|NUL|COM[0-9¹²³]|LPT[0-9¹²³]", name.split(".")[0].rstrip(), re.I):
        stem = "_" + stem
    suffix = suffix.encode()[:40].decode(errors="ignore")
    stem = stem.encode()[: 180 - len(suffix.encode())].decode(errors="ignore").rstrip(" .")
    return (stem + suffix).strip(" .") or "download"


def filename_for(url, headers=None):
    if headers is not None and headers.get("Content-Disposition"):
        message = Message(policy=policy.default)
        message["Content-Disposition"] = headers["Content-Disposition"]
        name = message.get_filename()
        if name:
            return safe_name(name.replace("\\", "/").rsplit("/", 1)[-1])
    return safe_name(unquote(urlsplit(url).path.rsplit("/", 1)[-1]))


def write_json(path, value):
    temporary = path.with_suffix(".tmp")
    with temporary.open("w", encoding="utf-8") as output:
        json.dump(value, output, ensure_ascii=True, indent=2)
        output.flush()
        os.fsync(output.fileno())
    temporary.replace(path)


def read_json(path):
    with path.open(encoding="utf-8") as source:
        return json.load(source)


def file_size(path):
    try:
        return path.stat().st_size
    except FileNotFoundError:
        return 0


def check_paused(stop):
    if stop.is_set():
        raise Paused


def request(url, start=None, end=None, validator=None):
    headers = {"Accept-Encoding": "identity", "User-Agent": f"Drift/{__version__}"}
    if start is not None:
        headers["Range"] = f"bytes={start}-{end}"
    if validator:
        headers["If-Range"] = validator[1]
    # Redirect handlers and proxy handlers are local to each request.
    return build_opener(HTTPOnlyRedirects()).open(Request(url, headers=headers), timeout=TIMEOUT)


def encoding_supported(response):
    return response.headers.get("Content-Encoding", "identity").strip().lower() == "identity"


def response_size(response):
    if response.headers.get("Transfer-Encoding", "").lower() == "chunked":
        return None
    value = response.headers.get("Content-Length", "").strip()
    return int(value) if re.fullmatch(r"[0-9]+", value) else None


def source_validator(headers):
    etag = headers.get("ETag", "").strip()
    if STRONG_ETAG.fullmatch(etag):
        return ("ETag", etag)
    modified = headers.get("Last-Modified")
    date = headers.get("Date")
    if modified and date:
        try:
            if parsedate_to_datetime(date) - parsedate_to_datetime(modified) >= timedelta(seconds=60):
                return ("Last-Modified", modified)
        except (ValueError, TypeError, OverflowError):
            pass
    return None


def parse_range(response):
    match = CONTENT_RANGE.fullmatch(response.headers.get("Content-Range", "").strip())
    return tuple(map(int, match.groups())) if match else None


def probe(url):
    """Return a probe response, reusing a full response when Range is ignored."""
    try:
        return request(url, 0, 0)
    except HTTPError as error:
        if error.code not in {400, 416, 501}:
            raise
        error.close()
        return request(url)


def stream(response, path, mode, expected, stop, progress, peer_stop=None):
    remaining = expected
    with path.open(mode) as target:
        while remaining is None or remaining > 0:
            check_paused(stop)
            if peer_stop is not None and peer_stop.is_set():
                return
            limit = CHUNK_SIZE if remaining is None else min(CHUNK_SIZE, remaining)
            data = response.read1(limit)
            if not data:
                if remaining:
                    raise DownloadError("The connection closed before the file was complete.")
                break
            target.write(data)
            progress(len(data))
            if remaining is not None:
                remaining -= len(data)


def discard_parts(stage):
    for path in stage.glob("part-*"):
        path.unlink()
    (stage / "parts.json").unlink(missing_ok=True)


def ranged_transfer(source, stage, connections, stop, report, advance):
    count = min(connections, max(1, source.size // MIN_SEGMENT))
    manifest_path = stage / "parts.json"
    identity = [source.url, source.size, list(source.validator)]
    try:
        saved = read_json(manifest_path)
    except (FileNotFoundError, ValueError):
        saved = {}
    if (
        isinstance(saved, dict) and saved.get("identity") == identity
        and type(saved.get("count")) is int and 1 <= saved["count"] <= 8
    ):
        count = saved["count"]
    else:
        discard_parts(stage)
        write_json(manifest_path, {"identity": identity, "count": count})

    segments = []
    for index in range(count):
        start = source.size * index // count
        end = source.size * (index + 1) // count - 1
        part = stage / f"part-{index}"
        size = file_size(part)
        if size > end - start + 1:
            part.unlink()
            size = 0
        segments.append((part, start, end, size))
    report(source, sum(segment[3] for segment in segments))

    peer_stop = Event()

    def fetch(part, start, end, size):
        check_paused(stop)
        if peer_stop.is_set() or start + size > end:
            return
        offset = start + size
        try:
            with request(source.url, offset, end, source.validator) as response:
                returned_validator = response.headers.get(source.validator[0], source.validator[1])
                length = response_size(response)
                if (
                    response.status != 206 or parse_range(response) != (offset, end, source.size)
                    or response.geturl() != source.url or not encoding_supported(response)
                    or returned_validator.strip() != source.validator[1]
                    or (length is not None and length != end - offset + 1)
                ):
                    raise RangeMismatch
                stream(response, part, "ab", end - offset + 1, stop, advance, peer_stop)
        except HTTPError as error:
            code = error.code
            if code in {412, 416} or (count > 1 and code in {400, 403, 429, 501}):
                error.close()
                raise RangeMismatch from None
            raise

    if count == 1:
        fetch(*segments[0])
        return segments[0][0]

    with ThreadPoolExecutor(max_workers=min(connections, count)) as pool:
        futures = [pool.submit(fetch, *segment) for segment in segments]
        errors = []
        for future in as_completed(futures):
            try:
                future.result()
            except Exception as error:
                peer_stop.set()
                errors.append(error)
        check_paused(stop)
        if errors:
            raise next((error for error in errors if isinstance(error, RangeMismatch)), errors[0])

    assembled = stage / "assembled"
    with assembled.open("wb") as output:
        for part, _, _, _ in segments:
            with part.open("rb") as input_file:
                while data := input_file.read(CHUNK_SIZE):
                    check_paused(stop)
                    output.write(data)
    return assembled


def full_transfer(response, stage, stop, report, advance):
    if response.status != 200 or not encoding_supported(response):
        raise DownloadError("The server did not return a complete, unencoded file.")
    source = Source(response.geturl(), filename_for(response.geturl(), response.headers), response_size(response))
    discard_parts(stage)
    target = stage / "full"
    report(source, 0)
    stream(response, target, "wb", source.size, stop, advance)
    return target


def download(url, stage, connections, stop, report, advance):
    try:
        check_paused(stop)
        stage.mkdir(mode=0o700, parents=True, exist_ok=True)
        with probe(url) as response:
            check_paused(stop)
            if response.status == 200:
                return full_transfer(response, stage, stop, report, advance)
            bounds = parse_range(response)
            validator = source_validator(response.headers)
            if (
                response.status == 206 and bounds and bounds[:2] == (0, 0)
                and bounds[2] > 0 and validator and encoding_supported(response)
            ):
                source = Source(response.geturl(), filename_for(response.geturl(), response.headers), bounds[2], validator)
            else:
                source = None
        if source:
            (stage / "full").unlink(missing_ok=True)
            try:
                return ranged_transfer(source, stage, connections, stop, report, advance)
            except RangeMismatch:
                check_paused(stop)
        with request(url) as response:
            return full_transfer(response, stage, stop, report, advance)
    except HTTPError as error:
        error.close()
        raise DownloadError(f"Server returned HTTP {error.code}.") from None
    except URLError as error:
        raise DownloadError(f"Could not reach the server. {error.reason}") from None
    except (TimeoutError, ConnectionError, http.client.HTTPException):
        raise DownloadError("The connection was interrupted. Retry the download to continue.") from None


def publish(stage, staged_file, folder, name):
    """Publish the completed file atomically without overwriting an existing file."""
    stem, suffix = os.path.splitext(name)
    marker = stage / "publish.json"
    for number in range(10_000):
        filename = name if number == 0 else f"{stem} ({number}){suffix}"
        destination = folder / filename
        write_json(marker, {"name": filename, "staged": staged_file.name})
        try:
            os.link(staged_file, destination)
            return destination
        except FileExistsError:
            continue
        except OSError as error:
            raise DownloadError(f"Could not save the finished file. {error.strerror}. The folder must support hard links.") from error
    raise DownloadError("Too many files share this name. Remove some copies and retry.")


def recover_published(stage, folder):
    try:
        marker = read_json(stage / "publish.json")
        name, staged = marker["name"], marker["staged"]
        if Path(name).name != name or Path(staged).name != staged:
            return None
        destination = folder / name
        if destination.samefile(stage / staged):
            return destination
    except (OSError, ValueError, TypeError, KeyError):
        pass
    return None


def clean_stage(stage):
    # Ignore cleanup failures after the queue state has been saved.
    shutil.rmtree(stage, ignore_errors=True)
