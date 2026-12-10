#!/usr/bin/env python3
"""`e2e/run --stack <stack.json> --select <areas|all> --out <dir>` (contract C2)."""
import argparse
import datetime
import importlib
import json
import os
import pkgutil
import subprocess
import sys
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import harness  # noqa: E402
import journeys  # noqa: E402


def load_journeys():
    found = []
    for module in pkgutil.iter_modules(journeys.__path__):
        found.extend(importlib.import_module(f"journeys.{module.name}").JOURNEYS)
    return sorted(found, key=lambda j: j.name)


def now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def command_output(argv):
    try:
        done = subprocess.run(argv, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done.stdout.strip() if done.returncode == 0 else None


def find_agent(stack):
    agent = os.environ.get("HARKLIGHT_E2E_AGENT")
    if agent:
        return os.path.abspath(agent)
    for server in stack["servers"].values():
        for person in server["people"].values():
            for identity in person["identities"].values():
                if identity.get("agent"):
                    return identity["agent"]
    return None


def server_rows(stack):
    return {name: {"version": s["version"], "package_sha256": s.get("package_sha256"),
                   "source_commit": s.get("source_commit")} for name, s in stack["servers"].items()}


class Report:
    def __init__(self, out, header, selected):
        self.path = f"{out}/result.json"
        self.data = {**header, "operations": [
            {"name": j.name, "areas": j.areas, "status": "not_run", "detail": "not reached",
             "duration_ms": None, "evidence": None, "stands_in": [], "checks": []}
            for j in selected], "passed": False}
        self.write()

    def write(self):
        with open(self.path + ".tmp", "w") as f:
            json.dump(self.data, f, indent=2)
            f.write("\n")
        os.replace(self.path + ".tmp", self.path)


def main():
    parser = argparse.ArgumentParser(prog="e2e/run", description=__doc__)
    parser.add_argument("--stack", required=True)
    parser.add_argument("--select", required=True, help="all, or comma-separated area names")
    parser.add_argument("--out", required=True)
    parser.add_argument("--only", help="for use by hand: comma-separated journey ids, e.g. AG-03")
    args = parser.parse_args()

    stack_path = os.path.abspath(args.stack)
    try:
        with open(stack_path) as f:
            stack = json.load(f)
    except (OSError, ValueError) as error:
        parser.error(f"cannot read --stack: {error}")
    agent = find_agent(stack)
    if not agent:
        parser.error("set HARKLIGHT_E2E_AGENT to the harklight-agent binary under test")
    tool = os.environ.get("HARKLIGHT_E2E_STACK_TOOL")
    if not tool:
        parser.error("set HARKLIGHT_E2E_STACK_TOOL to the stack fixture's `stack` script")

    areas = "all" if args.select == "all" else [a for a in args.select.split(",") if a]
    selected = [j for j in load_journeys() if areas == "all" or set(j.areas) & set(areas)]
    if args.only:
        selected = [j for j in selected if j.id in args.only.split(",")]

    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    repo = os.path.dirname(os.path.dirname(HERE))
    version = (command_output([agent, "--version"]) or "unknown").split()[-1]
    report = Report(out, {
        "schema": 1, "suite": "agent",
        "suite_commit": command_output(["git", "-C", repo, "rev-parse", "HEAD"]),
        "select": areas,
        "versions": {"server": stack["servers"]["main"]["version"], "agent": version},
        "servers": server_rows(stack), "started_at": now(), "finished_at": None,
    }, selected)

    suite = harness.Suite(stack_path, os.path.abspath(tool), agent, out)
    skipped = []
    for item, row in zip(selected, report.data["operations"]):
        started = time.monotonic()
        context = harness.Journey(suite, item.id)
        try:
            item.run(context)
            row.update(status="pass", detail="")
        except journeys.DoesNotApply as reason:
            # Written as not_run until the final rewrite drops it into the note.
            row.update(status="not_run", detail=str(reason))
            skipped.append(row)
        except journeys.NotRun as reason:
            row.update(status="not_run", detail=str(reason))
        except Exception as error:  # a journey's failure never stops the others
            context.log(traceback.format_exc())
            detail = str(error) if isinstance(error, harness.Failed) else f"{type(error).__name__}: {error}"
            row.update(status="fail", detail=detail[:2000])
        finally:
            context.close()
        row.update(duration_ms=int((time.monotonic() - started) * 1000), evidence=f"evidence/{item.id}/",
                   checks=context.checks, stands_in=context.stands_in)
        report.write()
        print(f"{row['status']:8} {item.name} ({row['duration_ms'] / 1000:.1f}s) {row['detail'][:300]}", flush=True)

    report.data["servers"] = server_rows(suite.stack())  # including those journeys added
    # Journeys for a feature the Server under test predates leave the result and
    # are named in its note (contract C2), so they neither pass nor fail the leg.
    if skipped:
        report.data["operations"] = [r for r in report.data["operations"] if not any(r is s for s in skipped)]
        report.data["note"] = "Left out because the Server under test predates the feature: " + "; ".join(
            f"{r['name'].split()[0]} ({r['detail']})" for r in skipped)
    report.data["finished_at"] = now()
    report.data["passed"] = all(r["status"] == "pass" for r in report.data["operations"])
    report.write()
    sys.exit(0 if report.data["passed"] else 1)


if __name__ == "__main__":
    main()
