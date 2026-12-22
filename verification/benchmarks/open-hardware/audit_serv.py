#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: 2026 RustSys contributors
"""Verify the frozen SERV inventory without unpacking any archive member."""

import gzip
import hashlib
import json
from pathlib import Path
import re
import tarfile
import tempfile
import time

HERE = Path(__file__).resolve().parent
MAP_SHA = "4c6e137a7a19fd70a236f2f9623c1f6021cfb05f3d26a6fd819da4259001b545"
LICENSES = {
    "ISC": "d9a1bd691f04280a8369a4aa69b6be20c0e2ee6d164a17ad8a8ef49da8ea0ea9",
    "Apache-2.0": "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
}
# All members, SERV regular sets, SERV hard-link sets.
COUNTS = {
    "2026-10-21-default-multicore": (4699, 32, 16),
    "2026-10-23-ez130": (30046, 8, 4),
    "2026-10-23-serv-area": (10446, 12, 12),
}
LIMIT = 96 << 20
ZERO = bytes(512)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def checked(path, expected, limit=65536):
    require(not path.is_symlink() and path.is_file(), f"missing regular file {path.name}")
    with path.open("rb") as src:
        body = src.read(limit + 1)
    require(len(body) <= limit and hashlib.sha256(body).hexdigest() == expected,
            f"unexpected length or digest for {path.name}")
    return body


def validate_paths(parts):
    require(0 < len(parts) <= 16 and parts == [
        f"evidence.tar.gz.part-{i:04d}" for i in range(len(parts))
    ], "invalid archive part order or basename")


def concatenate(directory, record, scratch):
    """Hash ordered chunks into an anonymous bounded file before trusting gzip."""
    index = json.loads(checked(directory / "evidence.tar.gz.index.json", record["index_sha256"]))
    parts = index["parts"]
    validate_paths(parts)
    require(sorted(p.name for p in directory.glob("evidence.tar.gz.part-*")) == parts,
            "missing or extra archive part")
    digest = hashlib.sha256()
    for part in parts:
        p = directory / part
        require(not p.is_symlink() and p.is_file(), f"invalid part {part}")
        with p.open("rb") as src:
            block = src.read((1 << 20) + 1)
        require(0 < len(block) <= 1 << 20, f"part size {part}")
        digest.update(block)
        scratch.write(block)
    require(digest.hexdigest() == index["sha256"] == record["archive_sha256"],
            "archive SHA-256 mismatch")
    scratch.seek(0)


def safe(name):
    parts = name.split("/")
    require(0 < len(name) <= 320 and len(parts) <= 16 and name.isascii()
            and all(p not in ("", ".", "..") and re.fullmatch(r"[a-zA-Z0-9._+@=-]+", p)
                    for p in parts), "unsafe member path")
    return name


def headers(stream, deadline):
    """Accept the observed ustar subset and length-checked single PAX path records."""
    offset = 0

    def take(n):
        nonlocal offset
        offset += n
        require(offset <= LIMIT and time.monotonic() < deadline, "archive resource limit")
        body = stream.read(n)
        require(len(body) == n, "truncated archive")
        return body

    pending = None
    for _ in range(40000):
        block = take(512)
        if block == ZERO:
            require(pending is None and take(512) == ZERO, "invalid tar terminator")
            # Consume the gzip trailer, checking CRC and refusing appended data.
            tail = stream.read(10241)
            require(len(tail) <= 10240 and not any(tail) and len(tail) % 512 == 0,
                    "invalid trailing bytes")
            return
        header = tarfile.TarInfo.frombuf(block, "utf-8", "strict")
        require(header.type in (b"0", b"1", b"x"), "unsupported member type")
        require(0 <= header.size <= 1 << 20, "member exceeds limit")
        body = take(header.size)
        require(not any(take(-header.size % 512)), "bad member padding")
        if header.type == b"x":
            require(pending is None and len(body) < 512
                    and header.name == "././@PaxHeader" and not header.linkname,
                    "unsupported PAX metadata")
            length, _, value = body.partition(b" path=")
            require(length == str(len(body)).encode() and value.endswith(b"\n"),
                    "invalid PAX length or key")
            pending = safe(value[:-1].decode("ascii"))
            continue
        if pending is not None:
            require(header.name == pending[:100], "inconsistent PAX placeholder")
        name = pending if pending is not None else safe(header.name)
        pending = None
        if header.islnk():
            require(not body, "non-empty hard link")
            yield name, safe(header.linkname), None
        else:
            require(not header.linkname, "link flag on regular member")
            yield name, None, hashlib.sha256(body).hexdigest()
    raise ValueError("archive header cap")


def expected_members(files, groups):
    require(len(files) == len({f["sha256"] for f in files}) == 18, "expected 18 unique files")
    expected = {}
    regular = links = 0
    for group in groups:
        target = group["link_directory"]
        regular += target is None
        links += target is not None
        for f in files:
            decoder = f["upstream"] == "rtl/serv_compdec.v"
            require(f["license"] == ("Apache-2.0" if decoder else "ISC"), "SERV license mismatch")
            basename = f[group["layout"]]
            name = safe(group["directory"] + "/" + basename)
            require(name not in expected, "duplicate inventory row")
            expected[name] = (f["sha256"], safe(target + "/" + basename) if target else None)
    return expected, regular, links


def scan(stream, expected, deadline):
    # Content matching catches renamed RTL, including the priority-source files.
    fingerprints = {value[0] for value in expected.values()}
    seen = {}
    matched = set()
    for name, target, digest in headers(stream, deadline):
        require(name not in seen, "duplicate member path")
        if target is not None:
            digest = seen.get(target)
            require(digest is not None, "hard link must point to an earlier regular file")
        seen[name] = digest if target is None else None
        if digest in fingerprints or name in expected:
            require(expected.get(name) == (digest, target), "unclassified or changed SERV member")
            matched.add(name)
    require(matched == expected.keys(), "missing SERV member")
    return len(seen)


def audit(base=HERE):
    deadline = time.monotonic() + 60
    root = base.parents[2]
    inventory = json.loads(checked(base / "serv-members.json", MAP_SHA))
    for license_id, digest in LICENSES.items():
        checked(root / "LICENSES" / (license_id + ".txt"), digest)
    designs = json.loads((base / "designs.json").read_text())["designs"]
    serv, = (d for d in designs if d["id"] == "serv")
    require(serv["license"] == "ISC AND Apache-2.0" and serv["commit"] == inventory["revision"]
            and serv["repo"] == inventory["source"], "incorrect SERV provenance")
    require(inventory["archives"].keys() == COUNTS.keys(), "archive set mismatch")
    totals = [0, 0]
    for name, (members, regular, links) in COUNTS.items():
        archive = inventory["archives"][name]
        directory = base / "results" / name
        require(not directory.is_symlink() and directory.resolve().parent == base.resolve() / "results",
                "archive directory escaped")
        expected, a, b = expected_members(inventory["files"], archive["sets"])
        require((a, b) == (regular, links), "incorrect SERV set counts")
        with tempfile.TemporaryFile() as scratch:
            concatenate(directory, archive, scratch)
            with gzip.GzipFile(fileobj=scratch, mode="rb") as stream:
                require(scan(stream, expected, deadline) == members, "member count mismatch")
        totals[0] += a
        totals[1] += b
    require(totals == [52, 32], "incorrect total")
    return {"regular_sets": totals[0], "hard_link_sets": totals[1],
            "regular_files": totals[0] * 18, "hard_links": totals[1] * 18}


if __name__ == "__main__":
    print(json.dumps(audit(), sort_keys=True))
