# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: 2026 RustSys contributors
"""Prepare tracked documentation and resolve source links before rendering."""

import argparse
from pathlib import Path
import re
import shutil
import subprocess
from urllib.parse import unquote, urlsplit

import yaml

from foundation_paths import relocated


def rewrite(markdown, source, docs):
    root = docs.parent

    def resolve(match):
        url = urlsplit(match.group(1))
        if url.scheme or url.netloc or not url.path:
            return match.group(0)
        target = (source.parent / unquote(url.path)).resolve()
        if target.exists():
            return match.group(0)
        moved = relocated(root, target)
        if moved is None:
            return match.group(0)
        destination = moved[1] + ("#" + url.fragment if url.fragment else "")
        return f"]({destination})"
    parts = re.split(r"(```.*?```|~~~.*?~~~)", markdown, flags=re.DOTALL)
    for i in range(0, len(parts), 2):
        parts[i] = re.sub(r"\]\(([^\s)]+)\)", resolve, parts[i])
    return "".join(parts)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", type=Path, help="empty staging directory")
    args = parser.parse_args()
    docs = Path(__file__).resolve().parents[1]
    config = yaml.safe_load((docs / "mkdocs.yml").read_text(encoding="utf-8"))
    if "hooks" in config:
        raise ValueError("use explicit documentation build steps")
    excluded = {line.strip("/") for line in config["exclude_docs"].splitlines()}
    stage = args.stage
    stage.mkdir(parents=True, exist_ok=True)
    if stage.is_symlink() or any(stage.iterdir()):
        raise ValueError("expected an empty staging directory")
    names = subprocess.check_output(["git", "ls-files", "-z", "--", "."], cwd=docs)
    for name in names.decode().split("\0"):
        if not name or any(Path(name).is_relative_to(path) for path in excluded):
            continue
        source = docs / name
        if source.resolve() != source or not source.is_file():
            raise ValueError(f"expected a regular file at {name}")
        target = stage / "docs" / name
        target.parent.mkdir(parents=True, exist_ok=True)
        if source.suffix == ".md":
            markdown = rewrite(source.read_text(encoding="utf-8"), source, docs)
            target.write_text(markdown, encoding="utf-8")
        else:
            shutil.copyfile(source, target)
    if not (stage / "docs" / "index.md").is_file():
        raise ValueError("documentation home page missing")
    config.update(docs_dir="docs", site_dir="site")
    (stage / "mkdocs.yml").write_text(yaml.safe_dump(config, sort_keys=False), encoding="utf-8")


if __name__ == "__main__":
    main()
