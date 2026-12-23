#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# SPDX-FileCopyrightText: 2026 RustEDA contributors
"""Verify the reviewed Material assets and include the notices with the static export."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil

ROOT = Path(__file__).resolve().parents[2]
# SHA-256 over sorted lines of the form "<file SHA-256>  <relative path>\n".
THEME_SHA = '18b9dc059fd8d624fc705355a8b3da4c8c3b9d180ca4032b58bb0efc297c8fa6'
NOTICES_SHA = 'd49a8ba834fb0f47662056cd1c293918db0a2e4de2cab798586410d373b86b4c'


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def package(site):
    if not site.is_dir() or site.is_relative_to(ROOT/'docs') or site == ROOT:
        raise ValueError('use a separate generated site directory')
    for file in site.rglob('*'):
        if file.is_symlink() or file.name in ('_tools', 'mkdocs.yml', 'requirements.txt', 'requirements.in'):
            raise ValueError(f'unexpected build input in site: {file.name}')
    search = json.loads((site/'search/search_index.json').read_text(encoding='utf-8'))
    if search['config']['lang'] != ['en']:
        raise ValueError('review the search workers before changing languages')
    assets = sorted(p.relative_to(site).as_posix() for p in (site/'assets').rglob('*')
                    if p.is_file() and p.parent != site/'assets')
    lines = ''.join(f'{sha(site/file)}  {file}\n' for file in assets)
    if hashlib.sha256(lines.encode()).hexdigest() != THEME_SHA:
        raise ValueError('review changed Material assets and their notices')
    notices = Path(__file__).with_name('site-notices.txt')
    if sha(notices) != NOTICES_SHA:
        raise ValueError('review changed notice text')
    for file in assets:
        if file.startswith('assets/javascripts/lunr/') or file == 'assets/images/favicon.png':
            (site/file).unlink()
    for source, name in [(ROOT/'LICENSE', 'license.txt'), (ROOT/'NOTICE', 'notice.txt'),
                         (notices, 'site-notices.txt')]:
        with (site/name).open('xb') as dest, source.open('rb') as src:
            shutil.copyfileobj(src, dest)
    print('Verified Material assets and installed the project and browser notices.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('site', type=Path)
    package(parser.parse_args().site.resolve(strict=True))
