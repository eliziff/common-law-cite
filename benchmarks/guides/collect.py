"""Fetch each public guide once. Keep source bytes and searchable copies private."""
import argparse
import csv
import hashlib
import json
import os
import re
import subprocess
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import urljoin

HERE = Path(__file__).resolve().parent
CACHE = HERE.parent / 'local-data' / 'citation-guides'
CLI = HERE.parents[2] / 'legal-pdf-parser' / 'target' / 'release' / ('legalpdf.exe' if os.name == 'nt' else 'legalpdf')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def collect(row, download, path=None):
    key, url = row['id'], row['url']
    path = path or CACHE / key
    receipt = path.with_suffix('.json')
    if receipt.exists():
        meta = json.loads(receipt.read_text(encoding='utf8'))
        if meta['url'] != url:
            raise ValueError(f'{key}: URL changed, review the edition before replacing it')
        raw = path.with_suffix('.' + meta['format'])
        if digest(raw.read_bytes()) != meta['sha256']:
            raise ValueError(f'{key}: cached file differs from receipt')
        return raw
    if not download:
        raise ValueError(f'{key}: missing, run with --download')
    if not url.startswith('https://'):
        raise ValueError(key)
    data = subprocess.run(['curl', '-fsSL', '--proto', '=https', '--connect-timeout', '12',
                           '--max-time', '90', '--max-filesize', '100000000', url],
                          check=True, stdout=subprocess.PIPE).stdout
    if path.suffix in ('.gif', '.png', '.jpg', '.css'):
        fmt = path.suffix[1:]
        valid = {'gif': b'GIF8', 'png': b'\x89PNG', 'jpg': b'\xff\xd8'}
        # The publisher wraps the stylesheet in an XHTML style element.
        if fmt == 'css':
            if b'{' not in data or b'}' not in data:
                raise ValueError(f'{key}: invalid stylesheet')
        elif not data.startswith(valid[fmt]):
            raise ValueError(f'{key}: invalid asset {path.name}')
    elif data.startswith(b'%PDF-'):
        fmt = 'pdf'
    elif '.pdf' not in url.lower() and b'<html' in data[:8192].lower():
        fmt = 'html'
    else:
        raise ValueError(f'{key}: unexpected response')
    raw = path.with_suffix('.' + fmt)
    raw.parent.mkdir(exist_ok=True, parents=True)
    raw.write_bytes(data)
    meta = dict(row, format=fmt, sha256=digest(data), bytes=len(data),
                retrieved=datetime.now(timezone.utc).isoformat())
    receipt.write_text(json.dumps(meta, indent=2) + '\n', encoding='utf8')
    return raw


def retrieve(row, download):
    if row['id'] != 'nz-third':
        return [collect(row, download)]
    # Keep the publisher's filenames so relative links still work offline.
    from bs4 import BeautifulSoup
    directory = CACHE / row['id']
    toc = collect(row, download, directory / 'table_of_contents.html')
    html = BeautifulSoup(toc.read_bytes(), 'html.parser')
    pages = {toc.name: toc}
    for a in html.select('a[href]'):
        name = a['href'].split('#')[0]
        if name in pages or not re.fullmatch(r'[a-z0-9_.-]+\.html', name):
            continue
        page = dict(row, url=urljoin(row['url'], name), title=name)
        pages[name] = collect(page, download, directory / name)
    for name in ('style/style.css', 'images/nzlf-logo.gif', 'images/nzlsg_cover3.jpg',
                 'images/tr-logo.png'):
        asset = dict(row, url=urljoin(row['url'], name), title=name)
        collect(asset, download, directory / name)
    return list(pages.values())


def extract(raw, cli):
    out = raw.with_suffix('.txt')
    if out.exists() and out.stat().st_size:
        return
    temp = out.with_suffix('.part')
    try:
        if raw.suffix == '.pdf':
            subprocess.run([cli, 'extract-text', raw, '--out', temp], check=True,
                           stdout=subprocess.DEVNULL)
        else:
            from bs4 import BeautifulSoup
            html = BeautifulSoup(raw.read_bytes(), 'html.parser')
            for node in html.select('script,style,nav,footer,noscript'):
                node.decompose()
            body = html.find('main') or html.body
            if not body:
                raise ValueError(f'{raw.stem}: missing HTML body')
            temp.write_text(body.get_text('\n', strip=True), encoding='utf8')
        if temp.stat().st_size < 300:
            raise ValueError(f'{raw.stem}: inspect extraction')
        temp.replace(out)
    finally:
        temp.unlink(missing_ok=True)


def write_index(entries):
    total = sum(len(files) for _, files in entries)
    directories = sum(r['mode'] == 'directory' for r, _ in entries)
    originals = sum(r['mode'] == 'original' for r, _ in entries)
    lines = ['# Citation guides', '',
             f'{len(entries) - directories} entries cover manuals, chapters and practice directions. '
             f'{directories} more are resource directories. Of {total} PDF and HTML files, '
             f'{originals} have no searchable copy.', '',
             'Open the original to check layout and notation. Text copies are for searching.',
             'The New Zealand contents page links to local chapters and appendices.', '',
             '- [Collection notes and gaps](../../guides/README.md)']
    if (CACHE / 'EXAMPLES.md').exists():
        lines.append('- [Sample passages and parser output](EXAMPLES.md)')
    group = None
    for row, files in entries:
        key = row['id']
        jurisdiction = key.split('-')[0]
        if group != jurisdiction:
            group = jurisdiction
            lines.extend(['', '## ' + group.upper(), ''])
        path = files[0].relative_to(CACHE)
        links = [f"[{row['title']}]({path.as_posix()})", row['issuer']]
        if row['mode'] == 'directory':
            links.append('directory only')
        if row['mode'] == 'original':
            links.append('original only')
        elif len(files) == 1:
            links.append(f"[text]({path.with_suffix('.txt').as_posix()})")
        else:
            links.append(f'[{len(files)} local pages and text copies]({key}/)')
        links.extend([f"[source]({row['url']})", f"[receipt]({path.with_suffix('.json').as_posix()})"])
        lines.append('- ' + ' · '.join(links))
    (CACHE / 'INDEX.md').write_text('\n'.join(lines) + '\n', encoding='utf8')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--download', action='store_true', help='retrieve missing public sources')
    parser.add_argument('--legalpdf', type=Path, default=CLI)
    parser.add_argument('ids', nargs='*')
    args = parser.parse_args()
    with (HERE / 'sources.tsv').open(encoding='utf8') as stream:
        rows = list(csv.DictReader(stream, delimiter='\t'))
    ids = {r['id'] for r in rows}
    if len(ids) != len(rows) or any(not re.fullmatch('[a-z0-9-]+', k) for k in ids):
        parser.error('invalid or duplicate source ID')
    if len({r['url'] for r in rows}) != len(rows):
        parser.error('duplicate source URL')
    if any(r['mode'] not in ('original', 'directory', 'text') for r in rows):
        parser.error('unknown source mode')
    if set(args.ids) - ids:
        parser.error('unknown source ID')
    CACHE.mkdir(exist_ok=True, parents=True)
    failed, entries = [], []
    with ThreadPoolExecutor(4) as pool:
        jobs = [(r, pool.submit(retrieve, r, args.download)) for r in rows
                if not args.ids or r['id'] in args.ids]
        for row, job in jobs:
            key = row['id']
            try:
                files = job.result()
                if row['mode'] != 'original':
                    for raw in files:
                        extract(raw, args.legalpdf)
                entries.append((row, files))
                print(key, len(files), sum(x.stat().st_size for x in files), flush=True)
            except (OSError, ValueError, subprocess.CalledProcessError) as exc:
                failed.append(key)
                print(key, exc, flush=True)
    if failed:
        raise SystemExit('Failed: ' + ', '.join(failed))
    if not args.ids:
        write_index(entries)


if __name__ == '__main__':
    main()
