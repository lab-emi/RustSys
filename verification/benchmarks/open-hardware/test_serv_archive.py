# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: 2026 RustSys contributors
import gzip
import hashlib
import io
import json
from pathlib import Path
import tarfile
import tempfile
import time
import unittest

import audit_serv as audit


def digest(body):
    return hashlib.sha256(body).hexdigest()


def archive(*items):
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode="w") as tar:
        for name, data in items:
            info = tarfile.TarInfo(name)
            if isinstance(data, bytes):
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
            else:
                info.type, info.linkname = data
                tar.addfile(info)
    return output.getvalue()


class ServEvidence(unittest.TestCase):
    def scan(self, body, expected=None, deadline=None):
        return audit.scan(io.BytesIO(body), expected or {}, deadline or time.monotonic() + 5)

    def test_published_inventory(self):
        self.assertEqual(audit.audit(), dict(regular_sets=52, hard_link_sets=32,
                                             regular_files=936, hard_links=576))

    def test_renamed_bytes_and_link_identity(self):
        x = ("renamed.v", b"sample")
        y = ("alias", (tarfile.LNKTYPE, "renamed.v"))
        z = ("elsewhere.v", b"sample")
        entries = {"renamed.v": (digest(b"sample"), None),
                   "alias": (digest(b"sample"), "renamed.v")}
        self.assertEqual(self.scan(archive(x, y), entries), 2)
        same = dict(entries, **{z[0]: entries[x[0]]})
        with self.assertRaisesRegex(ValueError, "changed SERV member"):
            self.scan(archive(x, z, ("alias", (b"1", z[0]))), same)
        for group in [(x,), (x, y, z), (x, x, y), (x, z, ("alias", (b"1", z[0]))),
                      (y, x), (x, ("alias", (b"1", "absent"))), (x, ("alias", b"sample")),
                      (x, y, ("chain", (b"1", "alias"))), (("renamed.v", b"other"), y)]:
            with self.subTest(group=group), self.assertRaises(ValueError):
                self.scan(archive(*group), entries)

    def test_unsafe_or_incomplete_tar(self):
        body = archive(("ok", b"x"))
        for bad in ["../escape", "/absolute", "a//b", "c:\\x", "a/./b", "a/" * 17 + "b"]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.scan(archive((bad, b"x")))
        for bad in [body[:512], body[:1536], body + b"x",
                    archive(("bad", (tarfile.SYMTYPE, "link"))),
                    archive(("bad", b"x" * ((1 << 20) + 1)))]:
            with self.assertRaises(ValueError):
                self.scan(bad)
        with self.assertRaises(ValueError):
            self.scan(body, deadline=time.monotonic() - 1)

    def test_decoder_classification_and_missing_terms(self):
        doc = json.loads((audit.HERE / "serv-members.json").read_bytes())
        groups = next(iter(doc["archives"].values()))["sets"]
        doc["files"][4]["license"] = "ISC"
        with self.assertRaisesRegex(ValueError, "license"):
            audit.expected_members(doc["files"], groups)
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "ISC.txt"
            with self.assertRaises(ValueError):
                audit.checked(p, audit.LICENSES["ISC"])
            p.write_text("stale")
            with self.assertRaises(ValueError):
                audit.checked(p, audit.LICENSES["ISC"])

    def test_inventory_must_be_present_and_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp) / "verification" / "benchmarks" / "open-hardware"
            base.mkdir(parents=True)
            for content in [None, b"{}", (audit.HERE / "serv-members.json").read_bytes() + b"\n"]:
                if content is not None:
                    (base / "serv-members.json").write_bytes(content)
                with self.assertRaisesRegex(ValueError, "serv-members.json"):
                    audit.audit(base)

    def test_pax_paths_and_header_agreement(self):
        long_name = "dir/" + "a" * 110
        data = bytearray(archive((long_name, b"x")))
        self.assertEqual(self.scan(bytes(data)), 1)
        for offset in [0, 1024]:
            info = tarfile.TarInfo.frombuf(bytes(data[offset:offset + 512]), "ascii", "strict")
            info.name = "../escape"
            forged = data[:offset] + info.tobuf() + data[offset + 512:]
            with self.assertRaises(ValueError):
                self.scan(forged)

    def test_parts_and_content_pins(self):
        first, second = [f"evidence.tar.gz.part-{i:04d}" for i in (0, 1)]
        for parts in [[], [first, first], [second, first], ["../" + first], [second]]:
            with self.assertRaises(ValueError):
                audit.validate_paths(parts)
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            data = gzip.compress(archive(("a", b"hello")))
            desc = {"parts": [first], "sha256": digest(data)}
            index = folder / "evidence.tar.gz.index.json"
            index.write_text(json.dumps(desc))
            record = {"index_sha256": digest(index.read_bytes()), "archive_sha256": digest(data)}
            for content in [None, data[:-1], data + b"x", bytes(1048577)]:
                if content is not None:
                    (folder / first).write_bytes(content)
                with self.assertRaises(ValueError):
                    audit.concatenate(folder, record, io.BytesIO())
            (folder / first).write_bytes(data)
            audit.concatenate(folder, record, io.BytesIO())
            (folder / second).write_bytes(data)
            with self.assertRaises(ValueError):
                audit.concatenate(folder, record, io.BytesIO())
            index.write_text("{}")
            with self.assertRaises(ValueError):
                audit.concatenate(folder, record, io.BytesIO())
