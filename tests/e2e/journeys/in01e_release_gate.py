"""IN-01e The release gate: customer text read from the prepared archives, and publication only on an exact report.

This drives the release tools the way the release workflow and its owner do, on
release archives in the journey's own scratch folder. No Server, release, tag,
tap or fleet is touched. It needs:

  HARKLIGHT_E2E_AGENT_PACKAGE  the Agent release archive under test (Linux)

The four native archive names are filled with copies of that one archive, since
only it can run here; the inventories still come from extracting and running
each archive. Generated release notes and compatibility JSON are stood in for.
The off-CI reader is a stand-in command that answers the gate's fixed protocol
and decides findings as the journey tells it; no model is called. A stand-in
`claude` on PATH checks how the default reader is started. Check A looks up
the package's public links anonymously, so it needs the network; the candidate
is labelled with a public released commit so its pre-tag compare link resolves.
"""
import hashlib
import json
import os
import shlex
import shutil
import sys
import re
import tarfile

from harness import Failed

from . import Journey
from .in01_install import archive, clean_env, command

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
SCRIPTS = f"{REPO}/scripts"
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
NATIVE = "x86_64-unknown-linux-gnu"
PRIVATE_TERMS = ["e2e-private-term-one", "e2e-private-term-two"]
# Sealed release text links GitHub's pre-tag compare and release pages. Check A
# resolves the candidate tag in them to the sealed source commit and fetches the
# result, so the candidate's source commit and previous tag must be public: a
# released commit and an earlier release tag of this repository stand in.
PUBLIC_COMMIT = "2e8100e148ed65c04b2c89ff7608663ea707d98c"
PREVIOUS_TAG = "v0.2.57"
GITHUB = "https://github.com/clickety-clacks/harklight-agent"
# Passages an isolated customer reader flagged in an earlier package. The
# package's text must read correctly to a new customer, so none may come back.
FLAGGED = f"{REPO}/tests/fixtures/flagged-customer-text.json"
# The rewritten wording a customer now reads in their place.
REWRITTEN = {
    "harklight-agent setup --help": '"Claude Code on YOUR-COMPUTER"',
    "harklight-agent send --help": "(for example a build ID)",
    "harklight-agent progress --help": "(for example a build ID)",
    "harklight-agent revise --help": "(for example a build ID)",
    "README.md": "a Progress message tracking a build carries the build's ID as a memento",
    "harklight-agent skill --harness claude-code": "a Progress message tracking a build carries the build's ID as a memento",
    "harklight-agent skill --harness tightbeam": "Use this procedure for conversations sent through Harklight Agent.",
    "harklight-agent skill --harness codex": "Say so only when you are using your harness's supported delivery path, described in its section of this skill.",
}

# The stand-in reader: blank, tool-free, and flags only the passage it is told to.
READER = r'''
import json, os, sys
prompt = sys.stdin.read()
mode = os.environ.get("E2E_READER_MODE", "clean")
if prompt.startswith("Before reading any product text"):
    terms = json.loads(prompt.rsplit("\n", 1)[1])
    known = terms[:1] if mode == "knows-terms" else []
    print(json.dumps({"tools": [], "known_terms": known, "checked_terms": terms}))
    sys.exit()
marker = "\nFile path in the package: "
start = prompt.index(marker, prompt.index("Answer with JSON only")) + len(marker)
name, content = prompt[start:].split("\n<file>\n", 1)
content = content.rsplit("\n</file>\n", 1)[0]
home = os.environ.get("HOME", "")
with open(os.environ["E2E_READER_LOG"], "a") as f:
    f.write(json.dumps({"file": name, "argv": sys.argv[1:], "cwd": os.getcwd(), "home": home,
                        "home_entries": sorted(os.listdir(home)) if os.path.isdir(home) else None,
                        "xdg": [os.environ.get(k) for k in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME")]}) + "\n")
flag = json.loads(os.environ.get("E2E_READER_FLAG", "null"))
if flag and flag["file"] == name and flag["quote"] in content:
    print(json.dumps({"org_specific": True, "findings": [{"quote": flag["quote"], "why": "Stand-in reader decision"}]}))
else:
    print(json.dumps({"org_specific": False, "findings": []}))
'''


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def load(path):
    with open(path) as f:
        return json.load(f)


def write_json(path, value):
    with open(path, "w") as f:
        json.dump(value, f, indent=2)
        f.write("\n")
    return path


def flat(text):
    return " ".join(text.split())


def customer_text_reads_correctly(j, name, texts):
    """The packaged text a new customer reads: rewritten wording present, no flagged passage left."""
    for surface, wording in REWRITTEN.items():
        j.check(flat(wording) in flat(texts.get(surface, "")), f"{name}: {surface} reads {wording!r}")
    j.check("Verified with" not in texts["README.md"] and "## Build\n" not in texts["README.md"],
            f"{name}: the README carries no dated test records or source build steps")
    every = {surface: flat(text) for surface, text in texts.items() if not surface.startswith("release/")}
    for passage in load(FLAGGED)["passages"]:
        quote = flat(passage["quote"])
        found = sorted(surface for surface, text in every.items() if quote in text)
        j.check(not found, f"{name}: the flagged passage from {passage['file']} is gone: {quote[:70]!r}"
                           + (f" (still in {', '.join(found)})" if found else ""))
    j.check(not any(re.search(r"\btopline\b", text) for text in every.values()),
            f"{name}: no customer text mentions a topline")


def release_gate(j):
    source = archive("HARKLIGHT_E2E_AGENT_PACKAGE")
    j.stands_in += ["non-Linux native archives (copies of the Linux archive)", "generated release notes",
                    "compatibility matrix", "off-CI customer reader"]
    env = clean_env(j.home)

    def tool(script, *args, extra=None):
        return command(j, [sys.executable, f"{SCRIPTS}/{script}", *args], {**env, **(extra or {})})

    with tarfile.open(source) as tar:
        top = tar.getmembers()[0].name.split("/")[0]
        tar.extractall(j.path("unpacked"), filter="tar")
    version = command(j, [j.path(f"unpacked/{top}/harklight-agent"), "--version"], env).stdout.split()[-1]
    tag = f"v{version}"
    commit = PUBLIC_COMMIT
    run_id = "4242"
    empty = write_json(j.path("empty-allowlist.json"), {"entries": []})

    # ---- Check A on a package whose README names an internal record: blocked,
    # and suppressed only by an exact, approved allowlist entry.
    dirty_dir = j.path(f"dirty/{top}")
    shutil.copytree(j.path(f"unpacked/{top}"), dirty_dir)
    record = "wi_0123abcd"
    with open(f"{dirty_dir}/README.md", "a") as f:
        f.write(f"\nTracked internally as {record}.\n")
    dirty = j.path(f"harklight-agent-{version}-{NATIVE}.dirty.tar.gz")
    with tarfile.open(dirty, "w:gz") as tar:
        tar.add(dirty_dir, arcname=top)
    dirty_inventory = j.path("dirty.inventory.json")
    done = tool("customer_boundary.py", dirty, "--source-commit", commit, "--output", dirty_inventory)
    j.equal(done.returncode, 0, "the changed package's customer text is inventoried")
    blocked = j.path("dirty.check-a.json")
    done = tool("check_customer_references.py", dirty_inventory, "--output", blocked, "--allowlist", empty)
    findings = load(blocked)["findings"]
    j.check(done.returncode == 1 and not load(blocked)["clean"] and
            any(f["file"] == "README.md" and f["quote"] == record and not f["allowlisted"] for f in findings),
            "Check A blocks a README that names an internal record identifier")
    approval = {"file": "README.md", "quote": record, "reason": "E2E fixture", "approved_by": "e2e release owner"}
    near = write_json(j.path("near-allowlist.json"), {"entries": [{**approval, "quote": "wi_0123abce"}]})
    done = tool("check_customer_references.py", dirty_inventory, "--output", j.path("near.check-a.json"), "--allowlist", near)
    j.check(done.returncode == 1 and not load(j.path("near.check-a.json"))["clean"],
            "an allowlist entry for a different quote does not suppress the finding")
    unapproved = write_json(j.path("unapproved-allowlist.json"),
                            {"entries": [{k: v for k, v in approval.items() if k != "approved_by"}]})
    done = tool("check_customer_references.py", dirty_inventory, "--output", j.path("unapproved.check-a.json"),
                "--allowlist", unapproved)
    j.check(done.returncode != 0 and not os.path.exists(j.path("unapproved.check-a.json")),
            "an allowlist entry without an approver is refused and writes no report")
    exact = write_json(j.path("exact-allowlist.json"), {"entries": [approval]})
    done = tool("check_customer_references.py", dirty_inventory, "--output", j.path("exact.check-a.json"), "--allowlist", exact)
    suppressed = load(j.path("exact.check-a.json"))
    j.check(done.returncode == 0 and suppressed["clean"] and
            all(f["allowlisted"] and f["approval"] == approval for f in suppressed["findings"]),
            "only the exact approved entry suppresses the finding, and the report carries the approval")

    # ---- Preparation: four archives, inventories from each, checksums, formula, seal.
    payload = j.path("prepared")
    os.makedirs(payload)
    names = [f"harklight-agent-{version}-{target}.tar.gz" for target in TARGETS]
    for name in names:
        shutil.copyfile(source, f"{payload}/{name}")
    sums = {name: sha256(f"{payload}/{name}") for name in names}
    with open(f"{payload}/SHA256SUMS", "w") as f:
        f.writelines(f"{sums[name]}  {name}\n" for name in names)
    formula = command(j, [sys.executable, f"{SCRIPTS}/write_homebrew_formula.py"], {
        **env, "VERSION": version, "OUT": f"{payload}/harklight-agent.rb",
        **{f"SHA_{target.upper().replace('-', '_')}": sums[f"harklight-agent-{version}-{target}.tar.gz"]
           for target in TARGETS}})
    j.equal(formula.returncode, 0, "the release formula is written for the four archives")
    with open(f"{payload}/release-notes.md", "w") as f:
        f.write(f"Harklight Agent {version}.\n\nWorks with the Harklight Server releases listed in compatibility.json.\n\n"
                f"Release page: {GITHUB}/releases/tag/{tag}\n\n"
                f"**Full Changelog**: {GITHUB}/compare/{PREVIOUS_TAG}...{tag}\n")
    write_json(f"{payload}/compatibility.json", {"agent": version, "servers": ["stand-in"]})
    unsealed = j.path("unsealed")
    os.makedirs(unsealed)
    for name in names:
        inventory = f"{payload}/{name}.inventory.json"
        done = tool("customer_boundary.py", f"{payload}/{name}", "--source-commit", commit, "--output", inventory)
        j.equal(done.returncode, 0, f"customer text is inventoried from {name}")
        texts = load(inventory)["texts"]
        j.check("README.md" in texts and "harklight-agent --help" in texts and
                any(k.startswith("harklight-agent skill --harness ") for k in texts),
                f"the {name} inventory has the README, command help and bundled skills")
        if name.endswith(f"-{NATIVE}.tar.gz"):
            customer_text_reads_correctly(j, name, texts)
        shutil.copyfile(inventory, f"{unsealed}/{name}.inventory.json")
        # Native-build diagnostics are not prepared release payload. Keep them
        # outside it so sealing cannot bind a report rewritten after enrichment.
        built_a = f"{unsealed}/{name}.check-a.json"
        done = tool("check_customer_references.py", inventory, "--output", built_a)
        j.check(done.returncode == 0 and load(built_a)["clean"],
                f"Check A on the built {name} is clean with the tag's allowlist")

    def seal():
        return tool("verify_customer_reader_report.py", "seal", "--payload", payload, "--tag", tag,
                    "--source-commit", commit, "--prepare-run-id", run_id)
    j.equal(seal().returncode, 0, "preparation seals the archives, inventories and release text")
    proof = load(f"{payload}/customer-boundary-proof.json")
    j.check(set(names) | {"SHA256SUMS", "release-notes.md", "harklight-agent.rb", "compatibility.json"} <= set(proof["files"]),
            "the proof binds every archive and release text surface")
    for name in names:
        inventory = f"{payload}/{name}.inventory.json"
        sealed = load(inventory)
        j.check("release/release-notes.md" in sealed["texts"] and sealed["release_files"] == sums,
                f"the sealed {name} inventory carries the frozen release text and asset digests")
        j.equal(sealed["release_context"], {"tag": tag, "source_commit": commit},
                f"the sealed {name} inventory names its candidate tag and source commit")
        done = tool("check_customer_references.py", inventory, "--output", f"{inventory}.check-a.json")
        sealed_a = load(f"{inventory}.check-a.json")
        j.check(done.returncode == 0 and sealed_a["clean"],
                f"Check A on the sealed {name} inventory, release text included, is clean")
        runtime = {r["quote"]: r for r in sealed_a["runtime_references"] if r["file"] == "release/release-notes.md"}
        compare = runtime.get(f"{GITHUB}/compare/{PREVIOUS_TAG}...{tag}") or {}
        page = runtime.get(f"{GITHUB}/releases/tag/{tag}") or {}
        j.check(compare.get("resolved_url") == f"{GITHUB}/compare/{PREVIOUS_TAG}...{commit}",
                f"the {name} notes' pre-tag compare link is checked against the sealed source commit")
        j.check(page.get("source_commit") == commit and "sealed release notes" in page.get("reason", ""),
                f"the {name} notes' candidate release page resolves to the sealed notes")

    # A compare link to a tag other than the candidate is fetched as it stands and blocks.
    stray_tag = "v99.0.0-e2e"
    stray = load(f"{payload}/{names[0]}.inventory.json")
    stray["texts"]["release/release-notes.md"] += f"\nCompare: {GITHUB}/compare/{PREVIOUS_TAG}...{stray_tag}\n"
    stray_path = write_json(j.path("stray.inventory.json"), stray)
    done = tool("check_customer_references.py", stray_path, "--output", j.path("stray.check-a.json"))
    j.check(done.returncode == 1 and any(f["quote"] == f"{GITHUB}/compare/{PREVIOUS_TAG}...{stray_tag}"
                                         for f in load(j.path("stray.check-a.json"))["findings"]),
            "a compare link to a tag that is not the candidate is not resolved to the source commit and blocks")

    # ---- Check B off CI with the stand-in reader.
    reader = j.path("reader.py", READER)
    reader_command = f"{shlex.quote(sys.executable)} -I {shlex.quote(reader)}"

    def check_b(inventory, output, mode="clean", flag=None, allowlist=empty, terms=True):
        log = j.path(f"{os.path.basename(output)}.reads")
        extra = {"E2E_READER_MODE": mode, "E2E_READER_LOG": log, "E2E_READER_FLAG": json.dumps(flag)}
        if terms:
            extra["CUSTOMER_READER_BLANK_TERMS"] = json.dumps(PRIVATE_TERMS)
        tool_env = {**env, **extra}
        if not terms:
            tool_env.pop("CUSTOMER_READER_BLANK_TERMS", None)  # even if the runner has it set
        done = command(j, [sys.executable, f"{SCRIPTS}/check_customer_reader.py", inventory, "--output", output,
                           "--reader-command", reader_command, "--allowlist", allowlist], tool_env)
        reads = [json.loads(line) for line in open(log)] if os.path.exists(log) else []
        return done, reads

    def isolated(reads, what):
        homes = [r["home"] for r in reads]
        j.check(reads and all(r["cwd"] == r["home"] and r["home_entries"] == [] and all(x and x.startswith(r["home"]) for x in r["xdg"])
                              for r in reads) and len(set(homes)) == len(homes) and
                not {j.home, os.path.expanduser("~")} & set(homes),
                f"{what}: each reader call starts in its own empty HOME and XDG folders, not the operator's")

    done, reads = check_b(f"{payload}/{names[0]}.inventory.json", j.path("no-terms.json"), terms=False)
    j.check(done.returncode != 0 and not reads, "Check B refuses to read without the private terms to probe")
    done, reads = check_b(f"{payload}/{names[0]}.inventory.json", j.path("knows-terms.json"), mode="knows-terms")
    knows = load(j.path("knows-terms.json"))
    j.check(done.returncode == 1 and not reads and not knows["clean"] and not knows["files_read"] and
            not any(term in json.dumps(knows) for term in PRIVATE_TERMS),
            "a reader that knows a private term reads no product text, blocks, and the report keeps no term")

    reports = {}
    for name in names:
        inventory = f"{payload}/{name}.inventory.json"
        output = j.path(f"{name}.check-b.json")
        done, reads = check_b(inventory, output)
        report = load(output)
        j.check(done.returncode == 0 and report["clean"] and report["blankness_passed"] and
                sorted(r["file"] for r in reads) == sorted(load(inventory)["texts"]),
                f"the reader reads every customer text surface of {name} and finds it clean")
        isolated(reads, name)
        reports[name] = output

    # The default reader is the Claude Code CLI in bare mode, found on PATH; a
    # stand-in `claude` answers the same protocol and records how it was started.
    bin_dir = j.path("reader-bin")
    os.makedirs(bin_dir)
    with open(f"{bin_dir}/claude", "w") as f:
        f.write(f"#!{sys.executable} -I\n{READER}")
    os.chmod(f"{bin_dir}/claude", 0o755)
    default_log = j.path("default-reader.reads")
    done = command(j, [sys.executable, f"{SCRIPTS}/check_customer_reader.py", f"{payload}/{names[0]}.inventory.json",
                       "--output", j.path("default-reader.json")],
                   {**env, "PATH": f"{bin_dir}:{env.get('PATH', '')}", "E2E_READER_LOG": default_log,
                    "CUSTOMER_READER_BLANK_TERMS": json.dumps(PRIVATE_TERMS)})
    default_reads = [json.loads(line) for line in open(default_log)] if os.path.exists(default_log) else []
    argv = default_reads[0]["argv"] if default_reads else []
    j.check(done.returncode == 0 and load(j.path("default-reader.json"))["clean"] and argv[:2] == ["--bare", "-p"] and
            all(argv.count(a) for a in ("--strict-mcp-config", "--disable-slash-commands", "--no-session-persistence")) and
            argv[argv.index("--setting-sources") + 1] == "" and argv[argv.index("--tools") + 1] == "",
            "the default reader runs claude --bare -p with no settings, MCP servers, tools or session persistence")
    isolated(default_reads, "the default reader")

    quote = next(line for line in load(f"{payload}/{names[2]}.inventory.json")["texts"]["README.md"].splitlines()
                 if len(line.strip()) > 20)
    flag = {"file": "README.md", "quote": quote}
    flagged_approval = {**flag, "reason": "E2E fixture", "approved_by": "e2e release owner"}
    flagged = j.path("flagged.check-b.json")
    done, _ = check_b(f"{payload}/{names[2]}.inventory.json", flagged, flag=flag)
    j.check(done.returncode == 1 and not load(flagged)["clean"] and
            load(flagged)["findings"] == [{"file": "README.md", "quote": quote, "reason": "Stand-in reader decision",
                                           "quote_exact": True, "allowlisted": False}],
            "the reader's finding blocks Check B with its exact file and quote")
    reader_approved = j.path("reader-approved.check-b.json")
    done, _ = check_b(f"{payload}/{names[2]}.inventory.json", reader_approved, flag=flag,
                      allowlist=write_json(j.path("reader-allowlist.json"), {"entries": [flagged_approval]}))
    j.check(done.returncode == 0 and load(reader_approved)["clean"],
            "the reader's finding is clean in its own report when its local allowlist approves it")
    stale = j.path("stale.check-b.json")
    check_b(f"{unsealed}/{names[1]}.inventory.json", stale)

    def combine(output, paths, combine_tag=tag):
        done = tool("verify_customer_reader_report.py", "combine", "--tag", combine_tag, "--output", output, *paths)
        j.equal(done.returncode, 0, f"the reports combine into {os.path.basename(output)}")
        return output

    def with_report(name, path):
        return [path if each == name else reports[each] for each in names]

    clean = combine(j.path("reader-report.json"), [reports[name] for name in names])
    cases = {
        "missing": None,
        "another tag": combine(j.path("other-tag.json"), [reports[n] for n in names], "v0.0.0-e2e"),
        "three archives": combine(j.path("three.json"), [reports[n] for n in names[:3]]),
        "before sealing": combine(j.path("stale.json"), with_report(names[1], stale)),
        "a blocked reading": combine(j.path("blocked.json"), with_report(names[2], flagged)),
        "a finding the tag never approved": combine(j.path("self-approved.json"), with_report(names[2], reader_approved)),
    }

    # ---- Publication's gate: refusal of anything but the exact prepared report.
    def verify(*args, prepare_run=run_id, allowlist=None):
        # Without --allowlist the gate uses the tag's packaged allowlist.
        chosen = ["--allowlist", allowlist] if allowlist else []
        return tool("verify_customer_reader_report.py", "verify", "--payload", payload, "--tag", tag,
                    "--source-commit", commit, "--prepare-run-id", prepare_run, *chosen, *args)

    def report_json(path):
        with open(path) as f:
            return ["--report-json", f.read()]

    for what, path in cases.items():
        done = verify(*(report_json(path) if path else []))
        j.check(done.returncode != 0 and "succeeded" not in done.stdout, f"publication refuses a report for {what}")
    done = verify(*report_json(clean), prepare_run="4243")
    j.check(done.returncode != 0 and "Prepared proof differs" in done.stderr,
            "publication refuses a clean report against another prepare run")
    done = verify("--report-url", "file://" + clean)
    j.check(done.returncode != 0 and "requires SHA-256" in done.stderr, "publication refuses a report URL without its digest")
    done = verify("--report-url", "file://" + clean, "--report-sha256", "0" * 64)
    j.check(done.returncode != 0 and "digest differs" in done.stderr, "publication refuses a report whose download digest differs")

    near_tag = write_json(j.path("near-tag-allowlist.json"), {"entries": [{**flagged_approval, "quote": quote + "."}]})
    done = verify(*report_json(cases["a finding the tag never approved"]), allowlist=near_tag)
    j.check(done.returncode != 0 and "Open reader finding" in done.stderr,
            "the tag's approval of a different quote leaves the reader finding open")
    tag_allowlist = write_json(j.path("tag-allowlist.json"), {"entries": [flagged_approval]})
    done = verify(*report_json(cases["a finding the tag never approved"]), allowlist=tag_allowlist)
    j.check(done.returncode == 0 and "verify succeeded" in done.stdout,
            "publication accepts the finding once the tag's allowlist approves that exact passage")

    done = verify(*report_json(clean))
    j.check(done.returncode == 0 and "verify succeeded" in done.stdout,
            "publication accepts the exact clean report for the prepared archives")
    done = verify("--report-url", "file://" + clean, "--report-sha256", sha256(clean))
    j.check(done.returncode == 0 and "verify succeeded" in done.stdout,
            "publication accepts the same report by URL with its SHA-256")

    notes = f"{payload}/release-notes.md"
    with open(notes) as f:
        original = f.read()
    with open(notes, "a") as f:
        f.write("Added after reading.\n")
    try:
        done = verify(*report_json(clean))
        j.check(done.returncode != 0 and "Prepared bytes differ from proof: release-notes.md" in done.stderr,
                "publication refuses once release text changes after it was read")
    finally:
        with open(notes, "w") as f:
            f.write(original)
    if verify(*report_json(clean)).returncode != 0:
        raise Failed("restoring the frozen release text did not restore the prepared payload")


JOURNEYS = [
    Journey("IN-01e the release gate reads every prepared archive and publishes only on an exact clean report",
            ["install"], release_gate),
]
