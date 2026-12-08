from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from random import Random
import re
from tempfile import TemporaryDirectory
from threading import Lock, Thread
import time
import unittest
from uuid import uuid4

from drift.queue import AlreadyRunning, DownloadQueue, Job
from drift.transfer import filename_for, publish, validate_url, write_json

PAYLOAD = Random(18).randbytes(6 * 1024 * 1024 + 71)


class Server(ThreadingHTTPServer):
    quiet = True
    mode = "ranges"
    name = "sample.bin"
    etag = '"version-a"'
    body = PAYLOAD
    delay = 0

    def handle_error(self, request, client_address):
        if not self.quiet:
            super().handle_error(request, client_address)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        server = self.server
        mode, body, etag = server.mode, server.body, server.etag
        requested = self.headers.get("Range")
        if_range = self.headers.get("If-Range")
        with server.record_lock:
            server.requests.append((requested, if_range))
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/sample")
            self.end_headers()
            return
        if self.path == "/unsupported":
            self.send_response(302)
            self.send_header("Location", "ftp://example.test/file")
            self.end_headers()
            return
        start, end = 0, len(body) - 1
        ranged = (
            requested and mode in {"ranges", "broken-range"}
            and (if_range is None or if_range == etag)
        )
        if ranged:
            start, end = map(int, re.fullmatch(r"bytes=(\d+)-(\d+)", requested).groups())
            if mode == "broken-range" and requested != "bytes=0-0":
                end -= 1
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{end}/{len(body)}")
        else:
            self.send_response(200)
        length = end - start + 1
        if mode != "unknown":
            self.send_header("Content-Length", str(length))
        self.send_header("ETag", etag)
        self.send_header("Content-Disposition", f'attachment; filename="{server.name}"')
        self.end_headers()
        if mode == "truncated":
            end = 1234
        try:
            for offset in range(start, end + 1, 65536):
                self.wfile.write(body[offset:min(end + 1, offset + 65536)])
                if server.delay and end > start:
                    time.sleep(server.delay)
        except (BrokenPipeError, ConnectionResetError):
            pass


@contextmanager
def serve(mode="ranges"):
    with Server(("127.0.0.1", 0), Handler) as server:
        server.mode = mode
        server.requests = []
        server.record_lock = Lock()
        server.url = f"http://127.0.0.1:{server.server_port}"
        thread = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def wait_for(condition, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := condition():
            return result
        time.sleep(0.015)
    raise AssertionError("Timed out waiting for the download queue.")


class DownloadsTest(unittest.TestCase):
    def setUp(self):
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        base = Path(self.temp.name)
        self.state = base / "state"
        self.folder = base / "files"
        self.queue = DownloadQueue(self.state)
        self.queue.configure(self.folder, 1, 4)
        self.addCleanup(self.close_queue)

    def close_queue(self):
        self.queue.begin_close()
        wait_for(self.queue.finish_close)

    def job(self, job_id):
        jobs, _, _ = self.queue.snapshot()
        return next(job for job in jobs if job.id == job_id)

    def wait_status(self, job_id, status):
        def reached():
            job = self.job(job_id)
            if job.status == status:
                return job
            if job.status == "Failed":
                self.fail(job.error)
            return None
        return wait_for(reached)

    def assert_output(self, job, data=PAYLOAD):
        self.assertEqual((job.received, job.total), (len(data), len(data)))
        self.assertEqual(Path(job.path).read_bytes(), data)
        self.assertFalse(job.stage.exists())

    def test_segmented_redirect_and_name_collision(self):
        existing = self.folder / "sample.bin"
        existing.write_bytes(b"keep me")
        with serve() as server:
            job_id, = self.queue.add([server.url + "/redirect"])
            job = self.wait_status(job_id, "Completed")
            ranges = [interval for interval, validator in server.requests if validator]
        self.assertEqual(len(ranges), 3)
        self.assertEqual(existing.read_bytes(), b"keep me")
        self.assertEqual(job.name, "sample (1).bin")
        self.assert_output(job)

    def test_pause_and_resume_after_reopening(self):
        with serve() as server:
            server.delay = 0.014
            job_id, = self.queue.add([server.url + "/sample"])
            wait_for(lambda: self.job(job_id).received > 512 * 1024)
            self.queue.action([job_id], "pause")
            partial = self.wait_status(job_id, "Paused")
            self.assertLess(partial.received, len(PAYLOAD))
            self.close_queue()
            self.queue = DownloadQueue(self.state)
            self.assertEqual(self.job(job_id).status, "Paused")
            with server.record_lock:
                server.requests.clear()
            self.queue.configure(self.folder, 1, 1)
            self.queue.action([job_id], "resume")
            job = self.wait_status(job_id, "Completed")
            with server.record_lock:
                offsets = [int(value[6:].split("-")[0]) for value, token in server.requests if token]
        old_offsets = {len(PAYLOAD) * index // 3 for index in range(3)}
        self.assertTrue(set(offsets) - old_offsets, offsets)
        self.assert_output(job)

    def test_replaced_remote_file_restarts_from_zero(self):
        with serve() as server:
            server.delay = 0.014
            job_id, = self.queue.add([server.url + "/sample"])
            wait_for(lambda: self.job(job_id).received > 512 * 1024)
            self.queue.action([job_id], "pause")
            self.wait_status(job_id, "Paused")
            replacement = bytes(reversed(PAYLOAD))
            server.body, server.etag, server.delay = replacement, '"version-b"', 0
            self.queue.action([job_id], "resume")
            job = self.wait_status(job_id, "Completed")
        self.assert_output(job, replacement)

    def test_unsupported_ranges_fall_back_and_queue_advances(self):
        with serve("broken-range") as server:
            server.delay = 0.002
            first, second = self.queue.add([server.url + "/one", server.url + "/two"])
            self.assertEqual(self.job(second).status, "Queued")
            self.assert_output(self.wait_status(first, "Completed"))
            self.assert_output(self.wait_status(second, "Completed"))
        self.assertEqual(sum(interval is None for interval, _ in server.requests), 2)

    def test_unknown_size_and_empty_files(self):
        with serve("unknown") as server:
            server.body = b"size unknown"
            first, = self.queue.add([server.url + "/sample"])
            self.assert_output(self.wait_status(first, "Completed"), server.body)
            server.mode, server.body = "full", b""
            second, = self.queue.add([server.url + "/empty"])
            self.assert_output(self.wait_status(second, "Completed"), b"")

    def test_truncated_content_can_be_retried(self):
        with serve("truncated") as server:
            job_id, = self.queue.add([server.url + "/sample"])
            job = self.wait_status(job_id, "Failed")
            self.assertIn("complete", job.error)
            self.assertEqual(list(self.folder.glob("*.bin")), [])
            server.mode = "ranges"
            self.queue.action([job_id], "resume")
            self.assert_output(self.wait_status(job_id, "Completed"))

    def test_cancel_clears_partial_and_remove_keeps_completed_file(self):
        with serve() as server:
            server.delay = 0.014
            first, second = self.queue.add([server.url + "/one", server.url + "/two"])
            wait_for(lambda: self.job(first).received > 128 * 1024)
            self.queue.action([first], "cancel")
            cancelled = self.wait_status(first, "Cancelled")
            self.assertEqual(cancelled.received, 0)
            self.assertFalse(cancelled.stage.exists())
            completed = self.wait_status(second, "Completed")
            self.queue.action([second], "remove")
            self.assertTrue(Path(completed.path).is_file())
            self.assertEqual([job.id for job in self.queue.snapshot()[0]], [first])

    def test_recover_file_published_just_before_process_exit(self):
        job = Job(uuid4().hex, "https://example.test/one",
                  str(self.folder), "example.bin", "Queued")
        job.stage.mkdir()
        data = job.stage / "full"
        data.write_bytes(b"complete")
        self.close_queue()
        saved = {"settings": {"folder": str(self.folder), "active": 1, "connections": 1}, "jobs": [vars(job)]}
        write_json(self.state / "queue.json", saved)
        publish(job.stage, data, self.folder, job.name)
        self.queue = DownloadQueue(self.state)
        self.assert_output(self.job(job.id), b"complete")

    def test_queue_single_instance_and_redirect_scheme(self):
        with self.assertRaises(AlreadyRunning):
            DownloadQueue(self.state)
        with serve() as server:
            key, = self.queue.add([server.url + "/unsupported"])
            self.assertIn("unsupported URL", self.wait_status(key, "Failed").error)

    def test_url_and_name_validation(self):
        for link in ("file:///private", "https://user@example.test/file", "https://example.test:0/file",
                     "https://example.test/a b", "https://example.test/ä"):
            with self.subTest(link=link), self.assertRaises(ValueError):
                validate_url(link)
        self.assertEqual(filename_for("https://example.test/CON.txt"), "_CON.txt")
        self.assertEqual(filename_for("https://example.test/file", {
            "Content-Disposition": "attachment; filename*=UTF-8''caf%C3%A9.zip",
        }), "café.zip")


if __name__ == "__main__":
    unittest.main()
