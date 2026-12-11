"""Exercise independent plan edits against an actual Server."""
import json

from . import DoesNotApply, Journey
from .ag10_mcp import Session
from .ag13_progress_reminders import DAY_MS, HOUR_MS, now_ms, rfc3339, sent_message, send_progress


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
    mcp.ok("progress", session=made["session"], request=item, progress_plan={"current_step": None})
    check({"steps": ["Build", "Verify"]})

    ordinary = send_progress(j, agent)
    j.check("plan" not in sent_message(agent, ordinary["item_id"])["message"]["progress"],
            "ordinary Progress omits the plan")


JOURNEYS = [Journey("AG-13d Independent edits to Progress plan and current step",
                    ["fyi-progress"], planned_progress)]
