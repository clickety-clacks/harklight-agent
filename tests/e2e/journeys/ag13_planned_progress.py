"""Exercise independent plan edits against an actual Server."""
import json

from . import DoesNotApply, Journey
from .ag10_mcp import Session
from .ag13_progress_reminders import (
    DAY_MS, FLOOR_MS, HOUR_MS, SPACING_MS, next_reminder, now_ms, rfc3339,
    sent_message, send_progress, start,
)


def planned_progress(j):
    agent = j.agent()
    features = agent.ok("capabilities").get("features") or {}
    if features.get("progress_plan") is not True:
        raise DoesNotApply("Server does not advertise progress_plan")
    person = j.device()
    due = (now_ms() + HOUR_MS) // 1000 * 1000
    first_plan = {"steps": ["Build", "Verify"], "current_step": "Build"}
    sent = send_progress(j, agent, "--progress-note", "The index is ready",
                         "--progress-plan-json", json.dumps(first_plan))
    item, session = sent["item_id"], sent["session_handle"]

    def check(plan):
        result = sent_message(agent, item)
        progress = result["message"]["progress"]
        j.equal(progress.get("plan"), plan, "agent reads the current plan")
        j.equal(j.item(person, item)["message"]["progress"].get("plan"), plan,
                "person reads the same plan")
        return result, {key: progress[key] for key in ("percent", "stage", "note", "segments")}

    def update(plan, *args):
        return agent.ok("progress", "--session", session, "--request", item,
                        "--progress-plan-json", json.dumps(plan), *args)

    _, original = check(first_plan)
    update({"steps": ["Build", "Verify", "Publish"]}, "--next-update-due", rfc3339(due))
    list_revision, after_list = check({"steps": ["Build", "Verify", "Publish"], "current_step": "Build"})
    j.equal(after_list, original, "list-only edit keeps the Progress report and segments")
    j.equal(list_revision["next_update_due_at_ms"], due, "a metadata-only edit accepts the usual deadline")

    update({"current_step": "Verify"})
    result, after_step = check({"steps": ["Build", "Verify", "Publish"], "current_step": "Verify"})
    j.equal(after_step, original, "current-step-only edit keeps the report and segments")
    if features.get("progress_reminders") is True:
        j.equal(result["next_update_due_at_ms"], list_revision["next_update_due_at_ms"],
                "a plan-only edit without a deadline keeps the existing due time")
        j.equal(result["progress_updated_at_ms"], list_revision["progress_updated_at_ms"],
                "a plan-only edit without a deadline keeps the update timestamp")

    update({"steps": None})
    check({"current_step": "Verify"})
    agent.ok("progress", "--session", session, "--request", item, "--percent", "60", "--stage", "verify")
    normal, _ = check({"current_step": "Verify"})
    if features.get("progress_reminders") is True:
        j.equal(normal["next_update_due_at_ms"], normal["progress_updated_at_ms"] + DAY_MS,
                "ordinary progress still defaults to a new one-day deadline")
    update({"current_step": None})
    check(None)
    mcp = Session(j, agent, "agent")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    made = mcp.ok("send", title=j.unique("MCP planned Progress"), type="progress", session="new",
                  progress={"percent": 10, "stage": "prepare"}, progress_plan=first_plan)["message"]
    item = made["item_id"]
    check(first_plan)
    for invalid in (None, ["Build"], "Build"):
        mcp.error("send", title=j.unique("Malformed plan"), type="progress", session="new",
                  progress={"percent": 10, "stage": "prepare"}, progress_plan=invalid)
        mcp.error("progress", session=made["session"], request=item, percent=50, stage="verify",
                  progress_plan=invalid)
        result, report = check(first_plan)
        j.equal((result["revision"], report["percent"]), (made["revision"], 10),
                "a malformed plan cannot commit a new report")
    mcp.ok("progress", session=made["session"], request=item, progress_plan={"current_step": None})
    check({"steps": ["Build", "Verify"]})

    ordinary = send_progress(j, agent)
    j.check("plan" not in sent_message(agent, ordinary["item_id"])["message"]["progress"],
            "ordinary Progress omits the plan")


def combined_progress(j):
    name, agent = start(j, "combined-progress",
                        "--env", f"ATTENTION_SERVER_TEST_PROGRESS_REMINDER_MS={FLOOR_MS},{SPACING_MS}")
    features = agent.ok("capabilities").get("features") or {}
    if not all(features.get(key) is True for key in ("progress_plan", "progress_blocked")):
        raise DoesNotApply("Server does not advertise both planned and blocked Progress")
    person = j.device(server=name)
    due = (now_ms() - HOUR_MS) // 1000 * 1000
    sent = send_progress(j, agent, "--progress-note", "Index ready", "--blocked", "Waiting for data",
                         "--progress-plan-json", '{"steps":["Build","Verify"],"current_step":"Build"}',
                         "--next-update-due", rfc3339(due))
    item, session = sent["item_id"], sent["session_handle"]
    original = sent_message(agent, item)
    advisory = next_reminder(j, agent, item, session, 1)

    agent.ok("progress", "--session", session, "--request", item,
             "--progress-plan-json", '{"current_step":"Verify"}')
    updated = sent_message(agent, item)
    current = updated["message"]["progress"]
    rendered = j.item(person, item)["message"]["progress"]
    j.equal(rendered, current, "person and agent see the same planned and blocked Progress")
    j.equal(current["plan"], {"steps": ["Build", "Verify"], "current_step": "Verify"},
            "the current step changes independently")
    for field in ("percent", "stage", "note", "segments", "blocked"):
        j.equal(current[field], original["message"]["progress"][field], f"the edit preserves {field}")
    for field in ("next_update_due_at_ms", "progress_updated_at_ms"):
        j.equal(updated[field], original[field], f"the edit preserves {field}")
    j.check(any(a["advisory_id"] == advisory["advisory_id"] and not a.get("moot")
                for a in updated["advisories"]),
            "the edit keeps the existing overdue reminder active")


JOURNEYS = [Journey("AG-13d Independent edits to Progress plan and current step",
                    ["fyi-progress"], planned_progress),
            Journey("AG-13e Planned and blocked Progress share the same reminder cycle",
                    ["fyi-progress"], combined_progress)]


def done_steps(j):
    agent = j.agent()
    features = agent.ok("capabilities").get("features") or {}
    if features.get("progress_plan_done_steps") is not True:
        raise DoesNotApply("Server does not advertise progress_plan_done_steps")
    person = j.device()

    def check(item, plan, label):
        j.equal(sent_message(agent, item)["message"]["progress"].get("plan"), plan,
                f"agent reads {label}")
        j.equal(j.item(person, item)["message"]["progress"].get("plan"), plan,
                f"person reads {label}")

    steps = ["Build", "Verify", "Publish"]
    created = {"steps": steps, "current_step": "Build", "done_steps": ["Publish"]}
    sent = send_progress(j, agent, "--progress-plan-json", json.dumps(created))
    item, session = sent["item_id"], sent["session_handle"]
    check(item, created, "done steps set on create")

    def update(plan):
        agent.ok("progress", "--session", session, "--request", item,
                 "--progress-plan-json", json.dumps(plan))

    update({"done_steps": ["Publish", "Build"]})
    check(item, {**created, "done_steps": ["Publish", "Build"]}, "done steps changed out of order")
    update({"current_step": "Verify"})
    check(item, {"steps": steps, "current_step": "Verify", "done_steps": ["Publish", "Build"]},
          "done steps kept when the update omits them")
    agent.ok("progress", "--session", session, "--request", item, "--percent", "70", "--stage", "verify")
    check(item, {"steps": steps, "current_step": "Verify", "done_steps": ["Publish", "Build"]},
          "done steps kept through an ordinary Progress report")
    update({"done_steps": None})
    check(item, {"steps": steps, "current_step": "Verify"}, "done steps cleared with null")

    old = {"steps": steps, "current_step": "Verify"}
    plain = send_progress(j, agent, "--progress-plan-json", json.dumps(old))
    check(plain["item_id"], old, "a plan without done steps unchanged")

    mcp = Session(j, agent, "agent")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    made = mcp.ok("send", title=j.unique("MCP done steps"), type="progress", session="new",
                  progress={"percent": 10, "stage": "prepare"}, progress_plan=created)["message"]
    check(made["item_id"], created, "MCP done steps on create")
    mcp.ok("progress", session=made["session"], request=made["item_id"],
           progress_plan={"done_steps": ["Verify"]})
    check(made["item_id"], {**created, "done_steps": ["Verify"]}, "MCP done steps on update")
    mcp.ok("progress", session=made["session"], request=made["item_id"],
           progress_plan={"done_steps": None})
    check(made["item_id"], {"steps": steps, "current_step": "Build"}, "MCP done steps cleared")


JOURNEYS.append(Journey("AG-13f Progress plan steps marked done in any order",
                        ["fyi-progress"], done_steps))


def current_steps(j):
    agent = j.agent()
    features = agent.ok("capabilities").get("features") or {}
    if features.get("progress_plan_current_steps") is not True:
        raise DoesNotApply("Server does not advertise progress_plan_current_steps")
    person = j.device()

    def check(item, plan, label, step=False):
        """Agent and person read the same plan and segments. A reader that knows only
        current_step still finds one active step from the list (the first), and a new
        report, when `step` is not False, is stamped with that first active step."""
        mine = sent_message(agent, item)["message"]["progress"]
        theirs = j.item(person, item)["message"]["progress"]
        j.equal(mine.get("plan"), plan, f"agent reads {label}")
        j.equal(theirs.get("plan"), plan, f"person reads {label}")
        j.equal(theirs.get("segments"), mine.get("segments"), f"person and agent read the same reports: {label}")
        active = (plan or {}).get("current_steps")
        if active:
            j.equal(theirs["plan"].get("current_step"), active[0],
                    f"a current_step-only reader sees the first active step: {label}")
            j.check(theirs["plan"]["current_step"] in theirs["plan"]["steps"],
                    f"that step is one of the plan's steps: {label}")
        if step is not False:
            newest = mine["segments"][-1]
            j.equal(newest.get("step"), step, f"the new report snapshots the first active step: {label}")
            j.equal("plan_revision" in newest, step is not None,
                    f"the snapshot carries plan_revision exactly when it has a step: {label}")

    steps = ["Build", "Test", "Publish"]
    created = {"steps": steps, "current_steps": ["Build", "Test"]}
    sent = send_progress(j, agent, "--progress-plan-json", json.dumps(created))
    item, session = sent["item_id"], sent["session_handle"]
    check(item, {**created, "current_step": "Build"}, "several active steps on create", step="Build")

    def update(plan=None, *report):
        args = ["progress", "--session", session, "--request", item, *report]
        if plan is not None:
            args += ["--progress-plan-json", json.dumps(plan)]
        agent.ok(*args)

    update({"steps": steps})
    check(item, {**created, "current_step": "Build"}, "both kept when a plan edit omits them")
    update({"current_steps": ["Test", "Publish"]}, "--percent", "55", "--stage", "test")
    check(item, {"steps": steps, "current_steps": ["Test", "Publish"], "current_step": "Test"},
          "two active steps replaced with a report", step="Test")
    update({"current_steps": ["Publish", "Build"], "current_step": "Test"})
    both = {"steps": steps, "current_steps": ["Publish", "Build"], "current_step": "Publish"}
    check(item, both, "current_steps wins when both are sent")
    update(None, "--percent", "65", "--stage", "publish")
    check(item, both, "active steps kept through an ordinary report", step="Publish")
    update({"current_step": "Test"}, "--percent", "75", "--stage", "test")
    check(item, {"steps": steps, "current_step": "Test"}, "a lone current step replaces the set", step="Test")
    update({"current_steps": ["Publish"]})
    check(item, {"steps": steps, "current_steps": ["Publish"], "current_step": "Publish"},
          "one active step through current_steps")
    update({"current_steps": None}, "--percent", "90", "--stage", "publish")
    check(item, {"steps": steps}, "active steps cleared with null", step=None)


JOURNEYS.append(Journey("AG-13g Progress plan with several active steps",
                        ["fyi-progress"], current_steps))
