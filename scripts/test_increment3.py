# SPDX-License-Identifier: MPL-2.0
import base64
import tempfile
from hashlib import sha1, sha256
from pathlib import Path
from unittest import TestCase, mock

import increment3


class IncrementTests(TestCase):
    def test_export_omits_url_and_refuses_credentials(self):
        number = increment3.post_number({"原帖": "https://example.org/sensitive-marker/2175"})
        self.assertEqual(number, 2175)
        report = {"post": number}
        increment3.check_export(report, "one.rar\n", "sensitive-marker")
        for data, name in [
            ({"nested": ["sensitive-marker"]}, "one.rar"),
            (report, "sensitive-marker.rar"),
        ]:
            with self.assertRaisesRegex(ValueError, "refusing to export"):
                increment3.check_export(data, name, "sensitive-marker")

    def test_snapshot_rejects_changes_before_analysis(self):
        blobs = {"VN合集归档增量3/Filelist.txt": base64.b64encode(b"wrong").decode()}
        with self.assertRaisesRegex(ValueError, "pinned snapshot"):
            increment3.git(blobs, 3, "Filelist.txt")

    def test_version_marker_is_not_a_work(self):
        self.assertEqual(increment3.work_ids("[v13&v7][组&V1.0][v2.0]"), {"v7", "v13"})
        self.assertEqual(increment3.stem("Ａ／Ｂ.part02.RAR"), increment3.stem("A/B"))

    def test_cross_file_torrent_boundaries(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            parts = [("one.rar", b"abcd"), ("two.rar", b"efgh")]
            for name, data in parts:
                (root / name).write_bytes(data)
            meta = {
                b"piece length": 3,
                b"pieces": b"".join(sha1(x).digest() for x in [b"abc", b"def", b"gh"]),
                b"files": [{b"path": [name.encode()], b"length": len(data)} for name, data in parts],
            }
            with mock.patch.object(increment3, "metadata", return_value=meta):
                proof = increment3.verify(None, root)
                self.assertEqual(proof["files"][1]["sha256"], sha256(b"efgh").hexdigest())
                (root / "two.rar").write_bytes(b"xxxx")
                with self.assertRaisesRegex(ValueError, "piece mismatch"):
                    increment3.verify(None, root)
