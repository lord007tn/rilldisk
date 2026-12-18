"""Offline Windows distribution checks. No real publisher identity required."""
import hashlib
import json
import pathlib
import subprocess
import tempfile
import types
import unittest
from unittest.mock import patch
import zipfile

import scoop_manifest
import windows_signing


class DistributionTest(unittest.TestCase):
    def test_signed_stage_requires_timestamp_and_verification(self):
        args = types.SimpleNamespace(sign_thumbprint="0" * 40, timestamp_url=None, signtool="signtool")
        with tempfile.TemporaryDirectory() as temp, patch("windows_signing.subprocess.run") as run:
            path = pathlib.Path(temp) / "fixture.exe"
            path.write_bytes(b"test")
            with self.assertRaises(ValueError):
                windows_signing.sign(path, args)
            run.assert_not_called()
            args.timestamp_url = "http://timestamp.invalid/"
            run.side_effect = [None, subprocess.CalledProcessError(1, "verify")]
            with self.assertRaises(subprocess.CalledProcessError):
                windows_signing.sign(path, args)
            self.assertEqual([c.args[0][1] for c in run.call_args_list], ["sign", "verify"])

    def test_channel_rechecks_release_and_binary_digests(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp)
            target = "x86_64-pc-windows-msvc"
            name = scoop_manifest.archive_name("v1.2.3", target)
            contents = {"rilldisk.exe": b"cli", "rilldisk-desktop.exe": b"desktop"}
            with zipfile.ZipFile(root / name, "w") as package:
                for exe, data in contents.items():
                    package.writestr(exe, data)
            item = {"target": target, "archive": name, "archive_sha256": scoop_manifest.sha(root / name),
                    "executables_sha256": {k: hashlib.sha256(v).hexdigest() for k, v in contents.items()}}
            release = {"version": "1.2.3", "release_tag": "v1.2.3", "targets": [item]}
            file = root / "BUILD-MANIFEST.json"
            file.write_text(json.dumps(release), encoding="utf-8")
            self.assertEqual(scoop_manifest.build(root)["architecture"]["64bit"]["hash"], item["archive_sha256"])
            item["executables_sha256"]["rilldisk.exe"] = "0" * 64
            file.write_text(json.dumps(release), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Executable mismatch"):
                scoop_manifest.build(root)
            (root / name).write_bytes(b"unexpected")
            with self.assertRaisesRegex(ValueError, "Archive mismatch"):
                scoop_manifest.build(root)


if __name__ == "__main__":
    unittest.main()
