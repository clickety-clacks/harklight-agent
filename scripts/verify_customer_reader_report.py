#!/usr/bin/env python3
"""Seal prepared release bytes and verify off-CI reader evidence before publication."""
import argparse
import json
from pathlib import Path
import re
import sys
import urllib.request
import hashlib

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


def verify(root, report, tag, commit, run_id, allowlist):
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
    if report['tag'] != tag or report['source_commit'] != commit:
        raise ValueError('Reader report differs from release tag/source')
    packages = {row['file']: row for row in report['packages']}
    if set(packages) != set(sums) or len(packages) != len(report['packages']):
        raise ValueError('Reader must cover each native archive exactly once')
    entries = load(allowlist)['entries']
    for name, checksum in sums.items():
        row = packages[name]
        reading = row['report']
        inventory_path = root / (name + '.inventory.json')
        inventory = load(inventory_path)
        if (row['sha256'] != checksum or reading['package_sha256'] != checksum or
                reading['package_file'] != name or reading['source_commit'] != commit or
                reading['inventory_sha256'] != digest(inventory_path)):
            raise ValueError(f'Reader does not identify sealed native inventory: {name}')
        if (reading['check'] != 'B' or reading['digest_kind'] != 'archive' or
                reading.get('clean') is not True or reading.get('blankness_passed') is not True or
                reading.get('errors') or set(reading['files_read']) != set(inventory['texts']) or
                len(reading['files_read']) != len(inventory['texts'])):
            raise ValueError(f'Reader failed or omitted customer text: {name}')
        for finding in reading['findings']:
            if finding.get('quote_exact') is False or not any(
                    entry['file'] == finding['file'] and entry['quote'] == finding['quote'] and
                    entry.get('approved_by') and entry.get('reason') for entry in entries):
                raise ValueError(f'Open reader finding: {name}: {finding}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    sealing = sub.add_parser('seal')
    gate = sub.add_parser('verify')
    combine = sub.add_parser('combine')
    for command in (sealing, gate):
        command.add_argument('--payload', required=True, type=Path)
        command.add_argument('--tag', required=True)
        command.add_argument('--source-commit', required=True)
        command.add_argument('--prepare-run-id', required=True)
    combine.add_argument('--tag', required=True)
    combine.add_argument('--output', required=True, type=Path)
    combine.add_argument('reports', nargs='+', type=Path)
    source = gate.add_mutually_exclusive_group(required=True)
    source.add_argument('--report-json')
    source.add_argument('--report-url')
    gate.add_argument('--report-sha256')
    gate.add_argument('--allowlist', type=Path, default=Path(__file__).resolve().parents[1] / 'packaging/customer-boundary-allowlist.json')
    args = parser.parse_args()
    try:
        if args.command == 'seal':
            seal(args.payload, args.tag, args.source_commit, args.prepare_run_id)
        elif args.command == 'combine':
            readings = [load(path) for path in args.reports]
            report = dict(tag=args.tag, source_commit=readings[0]['source_commit'], packages=[
                dict(file=row['package_file'], sha256=row['package_sha256'], report=row) for row in readings])
            args.output.write_text(json.dumps(report, indent=2) + '\n')
        else:
            if args.report_url:
                if not args.report_sha256:
                    raise ValueError('Report URL requires SHA-256')
                with urllib.request.urlopen(args.report_url, timeout=30) as response:
                    raw = response.read()
                if hashlib.sha256(raw).hexdigest() != args.report_sha256:
                    raise ValueError('Report download digest differs')
            else:
                raw = args.report_json
            verify(args.payload, json.loads(raw), args.tag, args.source_commit, args.prepare_run_id, args.allowlist)
        print(f'Customer boundary: {args.command} succeeded')
        return 0
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        print(f'Customer boundary blocked: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
