#!/usr/bin/env python3
"""Check A: resolve references in digest-bound native customer inventories."""
import argparse
import hashlib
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

    # SHA-256 of lowercase private host tokens; keep names out of public source.
    private_names = {
        '2c8c4f00dee0bb25cb5cda2ef243456e7fa9a11dbb37a24b159d3c35177a0393',
        '34831eccb70007e3ed06bb8ba0e2c80e661c440d09fb6513c96cd1fdeb5c57cc',
        '425f582e5c8a6b5a980f2cfe36b5f057b8052c7ba70ff2c9802c8f5ccf2178af',
        '833dc869548f1c4cf789a9fed733def2aae92697070cb31066b883ea6f91d4aa',
        '8b3d8d8d557b66d3a2524117171e1ad4cb6affb18b29f5ef2196755736d649ef',
        'b6ff9914366deb5d4d4a43d7d44c85ec462977d28600694816168ff707ade897',
        'c0d93ea09e20eb4c5ca5b8f26dead01bd67c5599fadc8ceb44ba7e24d48722fc',
        'c6c2307ac025abfed680cb646bc38ca3c3d6e02662a0f2faa143dcff22268a49',
        'c9bc5884fe86a6255d97633cb65e61d4a73f7eca69206fdfdc692d5bc6c6ec67',
        'd2f447346a412ee95872a46a3e2fa1348d08af52ff6ab3edd4dc48ed30c8660a',
        'e5f3fb38acf855bcada5710aad0bb6ef29e18a4a71e646df138d4e0fa88c66c2',
        'fe05771a3d1c86c1f2849cb099d8f5377f65e461ba999dbacf8337cdd501743e',
    }
    for name, content in texts.items():
        for token in re.findall(r'[A-Za-z]+', content):
            if hashlib.sha256(token.lower().encode()).hexdigest() in private_names:
                finding(name, token, 'Internal host name in shipped text')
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
