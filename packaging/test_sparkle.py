"""Check the embedded update policy without starting a desktop or contacting a feed."""

import base64
import unittest

from sparkle_config import settings

KEY = base64.b64encode(bytes(range(32))).decode()
FEED = "https://example.org/drift/appcast.xml"


class Appcast(unittest.TestCase):
    def test_policy(self):
        info = settings(FEED, KEY)
        self.assertEqual(info["SUPublicEDKey"], KEY)
        self.assertEqual(info["SUFeedURL"], FEED)
        self.assertTrue(info["SURequireSignedFeed"])
        self.assertTrue(info["SURequireFeedBundleIdentifier"])
        self.assertTrue(info["SUEnableAutomaticChecks"])
        self.assertFalse(info["SUAutomaticallyUpdate"])
        self.assertFalse(info["SUSendProfileInfo"])
        self.assertEqual(info["SUScheduledCheckInterval"], 86400)

    def test_bad_feed(self):
        for feed in (
            "",
            "file:///appcast.xml",
            "http://example.org",
            "https://user@example.org",
            "https://example.org/path?secret=abc",
            "https://example.org/#part",
            "https://example.org/\n",
            "https://example.org:invalid/feed",
        ):
            with self.subTest(feed=feed), self.assertRaises(ValueError):
                settings(feed, KEY)

    def test_invalid_key(self):
        for key in ("", "bad%", KEY[:-4], KEY + "\n"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                settings(FEED, key)


if __name__ == "__main__":
    unittest.main()
