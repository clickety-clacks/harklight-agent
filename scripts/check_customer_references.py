#!/usr/bin/env python3
"""Check A: resolve references in digest-bound native customer inventories."""
import argparse
import ipaddress
import json
from pathlib import Path
import re
import shlex
import urllib.request
from urllib.parse import quote as urlquote, urlsplit

from customer_boundary import digest, finish

RECORD = re.compile(r'\b(?:wi|asg|att|art|dr|s)_[0-9a-f]{8}(?:-[0-9a-f-]{27,})?\b')
FLAGS = re.compile(r'(?<![\w-])--[a-z][a-z0-9-]*')
URL = re.compile(r'''https?://(?:<[^>\s]+>|[^\s<>`"'\)\]])+''')
PATH = re.compile(r'`((?:~/|/|\./|\.\./|skills/|docs/)[^`\n]+)`')
LINK = re.compile(r'\[[^\]]*\]\(([^\s)]+)\)')
NAME = re.compile(r'\b(skill|role|rule)\s+[`"]([a-z][\w.:-]*)[`"]')


def placeholder(value):
    return bool(re.search(r'<[^>]*>|\$[\w{]|\{[^}]+\}', value))


def check(inventory):
    report = {key: inventory[key] for key in ('package_file', 'package_sha256', 'source_commit')}
    report.update(check='A', digest_kind='archive', findings=[], errors=[],
                  files_read=list(inventory['texts']), skipped_files=inventory['skipped_files'],
                  runtime_references=[])
    texts = inventory['texts']
    helps = {name.removeprefix('harklight-agent ').removesuffix(' --help'): text
             for name, text in texts.items() if name.startswith('harklight-agent ') and name.endswith(' --help')}
    top = texts.get('harklight-agent --help', '')
    helps[''] = top
    global_flags = set(FLAGS.findall(top))
    files = {row['file'] for row in inventory['files']}
    urls = {}
    release_files = inventory.get('release_files', {})
    release_context = inventory.get('release_context', {})
    # Runtime paths resolve through package-owned instructions, rather than the
    # build runner's filesystem. Preserve the actual passage as evidence.
    runtime_paths = {}
    for paragraph in texts['README.md'].split('\n\n'):
        if re.search(r'installs|default|directory|reads|exists|hook|state', paragraph, re.I):
            for value in PATH.findall(paragraph):
                if value.startswith(('~/', 'skills/')):
                    runtime_paths[value] = paragraph


    def finding(name, quote, reason):
        row = dict(file=name, quote=quote, reason=reason)
        if row not in report['findings']:
            report['findings'].append(row)

    for name, content in texts.items():
        for match in RECORD.finditer(content):
            finding(name, match.group(), 'Internal record identifier in shipped text')
        for line in content.replace('\\\n', ' ').splitlines():
            for match in re.finditer(r'(?<![\w/-])harklight-agent\s+([^`\n]+)', line):
                quote = match.group()
                try:
                    tokens = shlex.split(match[1])
                except ValueError:
                    continue  # Wrapped prose; the reader also sees the complete file.
                command = []
                index = 0
                while index < len(tokens):
                    token = tokens[index]
                    if token in ('--account', '--remote', '--ca-file', '--identity-dir'):
                        index += 2
                        continue
                    if token.startswith('-') or placeholder(token) or token in ('"', "'"):
                        break
                    candidate = ' '.join([*command, token])
                    if candidate in helps:
                        command.append(token)
                        index += 1
                    else:
                        if not command and re.fullmatch('[a-z][a-z0-9-]*', token):
                            finding(name, quote, f'Command {token} absent from archive help')
                        break
                if command:
                    help_text = helps[' '.join(command)]
                    for flag in FLAGS.findall(match[1]):
                        if flag not in global_flags and flag not in FLAGS.findall(help_text):
                            finding(name, quote, f'Flag {flag} absent from archive command help')
            for named in NAME.finditer(line):
                kind, value = named.groups()
                if not placeholder(value) and not (kind == 'skill' and value == 'harklight'):
                    finding(name, named.group(), f'{kind} does not resolve in this package')
            for value in PATH.findall(line) + [x for x in LINK.findall(line) if not re.match(r'[a-z]+:|#', x)]:
                value = value.split('#')[0]
                if not value or placeholder(value):
                    continue
                relative = str(Path(name).parent / value).removeprefix('./')
                if value in files or relative in files:
                    continue
                if value in runtime_paths or value.startswith('/v2/'):
                    report['runtime_references'].append(dict(file=name, quote=value,
                        reason='Customer runtime surface documented by packaged README' if value in runtime_paths else 'Customer Server API route, not a local file',
                        evidence=runtime_paths.get(value, line)))
                    continue
                finding(name, value, 'Path is absent from archive; needs a public documented runtime resolution or rewrite')
            for value in URL.findall(line):
                value = value.rstrip('.,;:')
                if placeholder(value):
                    continue
                host = urlsplit(value).hostname or ''
                if host.endswith(('.example', '.example.com', '.example.org', '.example.net')) or host in ('example.com', 'example.org', 'example.net'):
                    report['runtime_references'].append(dict(file=name, quote=value, reason='Reserved documentation example domain'))
                    continue
                try:
                    address = ipaddress.ip_address(host)
                    example = address.is_private or address.is_loopback
                    if address.version == 4:
                        example = example or address in ipaddress.ip_network('100.64.0.0/10')
                except ValueError:
                    example = host == 'localhost'
                if example:
                    report['runtime_references'].append(dict(file=name, quote=value, reason='Documented customer service address; not public web'))
                    continue
                archive_name = value.rsplit('/', 1)[-1]
                if value.startswith('https://github.com/clickety-clacks/harklight-agent/releases/download/') and archive_name in release_files:
                    report['runtime_references'].append(dict(file=name, quote=value,
                        reason='Resolves to exact prepared release asset', sha256=release_files[archive_name]))
                    continue
                resolved = value
                tag = release_context.get('tag')
                commit = release_context.get('source_commit')
                compare_prefix = 'https://github.com/clickety-clacks/harklight-agent/compare/'
                release_prefix = 'https://github.com/clickety-clacks/harklight-agent/releases/tag/'
                if name.startswith('release/') and tag and commit == inventory['source_commit']:
                    if value == release_prefix + urlquote(tag, safe=''):
                        report['runtime_references'].append(dict(file=name, quote=value,
                            reason='Candidate release page resolves to sealed release notes', source_commit=commit))
                        continue
                    if value.startswith(compare_prefix) and value.endswith('...' + urlquote(tag, safe='')):
                        resolved = value[:-len(urlquote(tag, safe=''))] + commit
                        report['runtime_references'].append(dict(file=name, quote=value,
                            reason='Candidate tag in compare URL resolves to prepared source commit', resolved_url=resolved))
                if value not in urls:
                    try:
                        request = urllib.request.Request(resolved, headers={'User-Agent': 'customer-package-check'})
                        with urllib.request.urlopen(request, timeout=30) as response:
                            urls[value] = ('Link redirects to sign-in' if re.search(r'/(login|signin|sign-in)(?:[/?]|$)', response.geturl()) else None)
                    except Exception as error:
                        urls[value] = f'Public link does not resolve without signing in: {error}'
                if urls[value]:
                    finding(name, value, urls[value])
    report['public_links_checked'] = len(urls)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('inventory', type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--allowlist', type=Path, default=Path(__file__).resolve().parents[1] / 'packaging/customer-boundary-allowlist.json')
    args = parser.parse_args()
    report = check(json.loads(args.inventory.read_text()))
    report['inventory_sha256'] = digest(args.inventory)
    return finish(report, args.allowlist, args.output)


if __name__ == '__main__':
    raise SystemExit(main())
