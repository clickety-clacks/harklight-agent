#!/usr/bin/env python3
"""Seal prepared release bytes and verify Check A before publication."""
import argparse
import json
from pathlib import Path
import re
import sys

from customer_boundary import digest

TARGETS = ('aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu')


def load(path):
    return json.loads(path.read_text())


def checksums(root, version):
    expected = {f'harklight-agent-{version}-{target}.tar.gz' for target in TARGETS}
    rows = {}
    for line in (root / 'SHA256SUMS').read_text().splitlines():
        checksum, name = line.split()
        name = name.removeprefix('*')
        if name in rows or not re.fullmatch('[a-f0-9]{64}', checksum):
            raise ValueError('Malformed or duplicate archive checksum')
        rows[name] = checksum
    if set(rows) != expected:
        raise ValueError('Checksums must cover exactly the four native archives')
    for name, checksum in rows.items():
        if digest(root / name) != checksum:
            raise ValueError(f'Archive checksum differs: {name}')
    return rows


def seal(root, tag, commit, run_id):
    sums = checksums(root, tag.removeprefix('v'))
    for name, checksum in sums.items():
        path = root / (name + '.inventory.json')
        inventory = load(path)
        if inventory['package_sha256'] != checksum or inventory['source_commit'] != commit or inventory['package_file'] != name:
            raise ValueError('Native inventory does not identify prepared archive')
        inventory['release_files'] = sums
        inventory['release_context'] = dict(tag=tag, source_commit=commit)
        for text in ('release-notes.md', 'harklight-agent.rb', 'compatibility.json'):
            inventory['texts']['release/' + text] = (root / text).read_text()
        path.write_text(json.dumps(inventory, indent=2) + '\n')
    proof = dict(schema=1, tag=tag, source_commit=commit, prepare_run_id=str(run_id), files={
        path.name: digest(path) for path in sorted(root.iterdir()) if path.is_file() and path.name != 'customer-boundary-proof.json'})
    (root / 'customer-boundary-proof.json').write_text(json.dumps(proof, indent=2) + '\n')


def verify(root, tag, commit, run_id):
    proof = load(root / 'customer-boundary-proof.json')
    if (proof['tag'], proof['source_commit'], proof['prepare_run_id']) != (tag, commit, str(run_id)):
        raise ValueError('Prepared proof differs from tag/source/run')
    sums = checksums(root, tag.removeprefix('v'))
    required = set(sums) | {name + '.inventory.json' for name in sums} | {
        'SHA256SUMS', 'release-notes.md', 'harklight-agent.rb', 'compatibility.json'}
    if not required.issubset(proof['files']):
        raise ValueError('Prepared proof omits required release surfaces')
    for name, checksum in proof['files'].items():
        if Path(name).name != name or digest(root / name) != checksum:
            raise ValueError(f'Prepared bytes differ from proof: {name}')
    for name, checksum in sums.items():
        inventory_path = root / (name + '.inventory.json')
        report_path = root / (name + '.inventory.json.check-a.json')
        if report_path.name not in proof['files']:
            raise ValueError(f'Prepared proof omits Check A: {name}')
        report = load(report_path)
        if (report['check'] != 'A' or report.get('clean') is not True or
                report['package_file'] != name or report['package_sha256'] != checksum or
                report['source_commit'] != commit or report['inventory_sha256'] != digest(inventory_path)):
            raise ValueError(f'Check A failed or differs from sealed native inventory: {name}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    sealing = sub.add_parser('seal')
    gate = sub.add_parser('verify')
    for command in (sealing, gate):
        command.add_argument('--payload', required=True, type=Path)
        command.add_argument('--tag', required=True)
        command.add_argument('--source-commit', required=True)
        command.add_argument('--prepare-run-id', required=True)
    args = parser.parse_args()
    try:
        if args.command == 'seal':
            seal(args.payload, args.tag, args.source_commit, args.prepare_run_id)
        else:
            verify(args.payload, args.tag, args.source_commit, args.prepare_run_id)
        print(f'Customer boundary: {args.command} succeeded')
        return 0
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        print(f'Customer boundary blocked: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
