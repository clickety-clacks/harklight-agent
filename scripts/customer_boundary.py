#!/usr/bin/env python3
"""Digest-bound customer text inventory from a native release archive."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile


def digest(path):
    h = hashlib.sha256()
    with Path(path).open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def inventory(archive, commit):
    report = dict(schema=1, package_file=archive.name, package_sha256=digest(archive),
                  source_commit=commit, files=[], texts={}, skipped_files=[])
    with tempfile.TemporaryDirectory(prefix='customer-package-') as temporary:
        room = Path(temporary)
        root = room / 'package'
        root.mkdir()
        with tarfile.open(archive) as source:
            members = source.getmembers()
            for member in members:
                path = Path(member.name)
                if path.is_absolute() or '..' in path.parts or not (member.isfile() or member.isdir()):
                    raise ValueError('Archive must contain only regular files and directories')
            source.extractall(root)
        roots = list(root.iterdir())
        if len(roots) != 1 or not roots[0].is_dir():
            raise ValueError('Archive must contain one package directory')
        root = roots[0]
        for path in sorted(root.rglob('*')):
            if not path.is_file():
                continue
            name = path.relative_to(root).as_posix()
            report['files'].append(dict(file=name, sha256=digest(path)))
            reason = None
            if name == 'harklight-agent':
                reason = 'Native executable; customer text exported through help and skill below'
            elif 'THIRD_PARTY_NOTICES' in path.name:
                reason = 'Third-party dependency license notices'
            else:
                try:
                    content = path.read_text(encoding='utf-8')
                    if '\0' in content:
                        reason = 'Binary file (NUL bytes)'
                    else:
                        report['texts'][name] = content
                except UnicodeError:
                    reason = 'Not UTF-8 text'
            if reason:
                report['skipped_files'].append(dict(file=name, reason=reason))
        home = room / 'home'
        home.mkdir()
        env = dict(HOME=str(home), PATH=os.environ.get('PATH', ''), LANG='C.UTF-8',
                   XDG_CONFIG_HOME=str(home / 'config'), XDG_DATA_HOME=str(home / 'data'))
        binary = str(root / 'harklight-agent')

        def run(arguments):
            return subprocess.run([binary, *arguments], cwd=home, env=env, check=True,
                                  capture_output=True, text=True, timeout=30).stdout

        def help_for(commands):
            content = run([*commands, '--help'])
            report['texts']['harklight-agent ' + ' '.join([*commands, '--help'])] = content
            section = content.split('Commands:\n', 1)
            if len(section) > 1:
                section = section[1].split('\nOptions:', 1)[0]
                for command in re.findall(r'^  ([a-z][a-z0-9-]*)\s', section, re.M):
                    if command != 'help':
                        help_for([*commands, command])
            return content

        help_for([])
        skill_help = report['texts']['harklight-agent skill --help']
        match = re.search(r'\[possible values: ([^\]]+)\]', skill_help)
        if not match:
            raise ValueError('Cannot discover supported bundled skill variants from archive help')
        for harness in match[1].split(', '):
            report['texts'][f'harklight-agent skill --harness {harness}'] = run(['skill', '--harness', harness])
        if 'README.md' not in report['texts']:
            raise ValueError('Package has no public README')
    return report



def finish(report, allowlist, output):
    entries = json.loads(Path(allowlist).read_text())['entries']
    for entry in entries:
        if not all(entry.get(key) for key in ('file', 'quote', 'reason', 'approved_by')):
            raise ValueError('Allowlist entries need file, quote, reason and approved_by')
    for finding in report['findings']:
        entry = next((entry for entry in entries if entry['file'] == finding['file']
                      and entry['quote'] == finding['quote']), None)
        finding['allowlisted'] = entry is not None
        if entry:
            finding['approval'] = entry
    report['clean'] = not report.get('errors') and not any(
        not finding['allowlisted'] for finding in report['findings'])
    Path(output).parent.mkdir(parents=True, exist_ok=True)
    Path(output).write_text(json.dumps(report, indent=2) + '\n')
    print(f"Check {report['check']}: {'clean' if report['clean'] else 'blocked'}; report: {output}")
    return 0 if report['clean'] else 1

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('--source-commit', required=True)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    value = inventory(args.archive.resolve(), args.source_commit)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(value, indent=2) + '\n')
    print(f"Inventoried {len(value['texts'])} customer text surfaces: {args.archive.name}")


if __name__ == '__main__':
    main()
