"""Verify every capture fixture independently of the hosted browser run."""

from contextlib import ExitStack
import http.client
import unittest
import threading
from urllib.parse import urlsplit

from unittest.mock import Mock
import time

from capture_probe import fixture, finished_download


class CaptureOrigins(unittest.TestCase):
    def test_wait_for_terminal_download_state(self):
        for state in ("complete", "interrupted"):
            page = Mock()
            page.evaluate.side_effect = [
                None,
                {"state": "in_progress"},
                {"state": state},
            ]
            item = finished_download(page, 42, time.monotonic() + 2)
            self.assertEqual(item["state"], state)
            self.assertEqual(page.wait_for_timeout.call_count, 2)
        with self.assertRaisesRegex(AssertionError, "stalled"):
            page = Mock()
            page.evaluate.return_value = {"state": "in_progress"}
            finished_download(page, 42, time.monotonic() - 1)

    def test_declining_releases_the_original_browser_response(self):
        release = threading.Event()
        with ExitStack() as sockets, fixture(
            sockets, 3, "confirm", release=release
        ) as (url, _, payload):
            target = urlsplit(url)
            connection = http.client.HTTPConnection(target.netloc, timeout=5)
            try:
                connection.request(
                    "GET",
                    target.path + "?" + target.query,
                    headers={"User-Agent": "Chrome/130"},
                )
                body = connection.getresponse()
                assert body.read(1024) == payload[:1024]
                release.set()
                self.assertEqual(body.read(), payload[1024:])
            finally:
                connection.close()

    def test_origins(self):
        seen = set()
        with ExitStack() as sockets:
            for index in range(100):
                with self.subTest(index=index), fixture(sockets, index) as (
                    url,
                    name,
                    data,
                ):
                    target = urlsplit(url)
                    self.assertNotIn(target.netloc, seen)
                    seen.add(target.netloc)
                    path = url.removeprefix("http://" + target.netloc)
                    connection = http.client.HTTPConnection(target.netloc, timeout=3)
                    try:
                        connection.request("HEAD", path)
                        head = connection.getresponse()
                        self.assertEqual(head.status, 405 if index % 5 == 1 else 200)
                        head.read()
                        connection.request("GET", path)
                        body = connection.getresponse()
                        self.assertEqual(body.status, 200)
                        self.assertEqual(body.headers.get_filename(name), name)
                        self.assertEqual(
                            body.headers.get("Content-Length") is None, index % 5 == 4
                        )
                        self.assertEqual(body.read(), data)
                        if index % 5 == 2:
                            connection.request(
                                "GET", path, headers={"Range": "bytes=10-29"}
                            )
                            partial = connection.getresponse()
                            self.assertEqual(partial.status, 206)
                            self.assertEqual(
                                partial.getheader("Content-Range"),
                                f"bytes 10-29/{len(data)}",
                            )
                            self.assertEqual(partial.read(), data[10:30])
                    finally:
                        connection.close()


if __name__ == "__main__":
    unittest.main()
