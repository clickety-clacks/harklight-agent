"""AG-13 Progress due times and reminders (`features.progress_reminders`).

Both journeys start their own Server with ATTENTION_SERVER_PROGRESS_SEEN=1 and
report not_run when that Server does not advertise `progress_reminders`.
"""
import datetime
import time

from harness import Failed

from . import Journey, NotRun, DoesNotApply
from .ag10_mcp import Session

HOUR_MS = 3_600_000
DAY_MS = 24 * HOUR_MS
# The reminder journey shortens the Server's reminder timings (normally 30 minutes
# after an update at the earliest, then 24 hours apart) with a test-only setting.
FLOOR_MS, SPACING_MS = 2_000, 4_000
REMINDER_DEADLINE = 60


def now_ms():
    return int(time.time() * 1000)


def rfc3339(ms):
    return datetime.datetime.fromtimestamp(ms / 1000, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def start(j, label, *env):
    name = j.extra_server(label, "--env", "ATTENTION_SERVER_PROGRESS_SEEN=1", *env)
    agent = j.agent(server=name)
    features = agent.ok("capabilities").get("features") or {}
    if features.get("progress_reminders") is not True:
        raise DoesNotApply(f"Server {j.server(name)['version']} does not advertise progress_reminders")
    return name, agent


def sent_message(agent, item):
    got = agent.ok("message-get", "--item-id", item)
    return got.get("message", got)


def send_progress(j, agent, *args):
    return agent.ok("send", "--session", "new", "--sender-id", j.sender(), "--type", "progress",
                    "--title", j.unique("Index rebuild"), "--progress", "40", "--progress-stage", "build", *args)


def due_time(j):
    """The agent's due time rides sends and `progress` updates; omitted, it is one day."""
    name, agent = start(j, "due")
    phone = j.device(server=name)

    before = now_ms()
    sent = send_progress(j, agent, "--next-update-due", "6h")
    after = now_ms()
    j.equal(sent["kind"], "committed", "a Progress send with --next-update-due commits")
    item, session = sent["item_id"], sent["session_handle"]
    got = sent_message(agent, item)
    due = got.get("next_update_due_at_ms")
    j.check(isinstance(due, int) and before + 6 * HOUR_MS <= due <= after + 6 * HOUR_MS,
            f"the sent message is due six hours after the send: {due}")
    j.check(isinstance(got.get("progress_updated_at_ms"), int), "the sent message carries progress_updated_at_ms")
    j.equal(j.item(phone, item).get("next_update_due_at_ms"), due, "the person's item carries the same due time")

    at = now_ms() + 3 * HOUR_MS
    updated = agent.ok("progress", "--session", session, "--request", item, "--percent", "60", "--stage", "index",
                       "--next-update-due", rfc3339(at))
    j.equal(updated["kind"], "committed", "a progress update with an RFC 3339 due time commits")
    j.equal(sent_message(agent, item).get("next_update_due_at_ms"), at // 1000 * 1000,
            "the update sets the due time it was given")

    agent.ok("progress", "--session", session, "--request", item, "--percent", "70", "--stage", "index")
    got = sent_message(agent, item)
    j.equal(got.get("next_update_due_at_ms"), got.get("progress_updated_at_ms", 0) + DAY_MS,
            "an update without a due time resets it to one day after that update")

    plain = send_progress(j, agent)
    got = sent_message(agent, plain["item_id"])
    j.equal(got.get("next_update_due_at_ms"), got.get("progress_updated_at_ms", 0) + DAY_MS,
            "a send without a due time is due one day later")

    sender = j.sender()
    agent.exits(2, "send", "--session", "new", "--sender-id", sender, "--type", "progress", "--title", "x",
                "--progress", "10", "--progress-stage", "s", "--next-update-due", "tomorrow")
    j.equal(agent.ok("messages", "--sender", sender)["messages"], [],
            "an unreadable due time is refused before anything is sent")

    # The MCP send and progress tools take the same value as next_update_due.
    mcp = Session(j, agent, "agent")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    before = now_ms()
    made = mcp.ok("send", title=j.unique("MCP rebuild"), type="progress", session="new",
                  progress={"percent": 10, "stage": "start"}, next_update_due="45m")["message"]
    item = made["item_id"]
    due = sent_message(agent, item).get("next_update_due_at_ms")
    j.check(isinstance(due, int) and before + 45 * 60_000 <= due <= now_ms() + 45 * 60_000,
            f"the MCP send's due time is 45 minutes out: {due}")
    mcp.ok("progress", session=made["session"], request=item, percent=20, stage="run",
           next_update_due="2d")
    due = sent_message(agent, item).get("next_update_due_at_ms")
    j.check(isinstance(due, int) and due >= before + 2 * DAY_MS, f"the MCP progress update's due time is two days out: {due}")


def reminder(j):
    """An overdue bar below 100% comes back to the agent as a progress_update_due advisory.

    Its Server runs with ATTENTION_SERVER_TEST_PROGRESS_REMINDER_MS, so the
    floor and spacing are seconds instead of 30 minutes and 24 hours.
    """
    name, agent = start(j, "remind",
                        "--env", f"ATTENTION_SERVER_TEST_PROGRESS_REMINDER_MS={FLOOR_MS},{SPACING_MS}")
    sent = send_progress(j, agent, "--next-update-due", rfc3339(now_ms() - HOUR_MS))
    item, session = sent["item_id"], sent["session_handle"]

    advisory = next_reminder(j, agent, item, session, 1)
    j.equal((advisory["reminder"], advisory["percent"], advisory["request_revision"]), (1, 40, 1),
            "the agent hears the first reminder for its 40% bar on the feed")
    j.check(advisory.get("text"), "the reminder carries its text")

    listed = sent_message(agent, item).get("advisories") or []
    j.check(advisory["advisory_id"] in [a.get("advisory_id") for a in listed],
            "the reminder is listed in the sent message's advisories")

    acked = agent.ok("advisory-ack", "--item-id", item, "--advisory-id", advisory["advisory_id"])
    j.equal((acked["kind"], acked["response"]["delivered"]), ("committed", True), "the agent acknowledges it")

    second = next_reminder(j, agent, item, session, 2)
    j.check(second["evaluated_at_ms"] - advisory["evaluated_at_ms"] >= SPACING_MS,
            "the second reminder comes one spacing after the first")
    time.sleep(2 * SPACING_MS / 1000)
    reminders = [a for a in sent_message(agent, item).get("advisories") or []
                 if a.get("advisory_type") == "progress_update_due"]
    j.equal(len(reminders), 2, "there is no third reminder")


def next_reminder(j, agent, item, session, number):
    end = time.monotonic() + REMINDER_DEADLINE
    seen = []
    while True:
        left = end - time.monotonic()
        if left <= 0:
            raise Failed(f"no progress_update_due reminder {number} within {REMINDER_DEADLINE}s; saw {seen[-5:]}")
        for line in j.next_changes(agent, "--session", session, deadline=max(1, left)):
            seen.append(line)
            data = line.get("data") or {}
            advisory = data.get("advisory") or {}
            if (line.get("kind") == "advisory" and data.get("item_id") == item
                    and advisory.get("advisory_type") == "progress_update_due"
                    and advisory.get("reminder") == number):
                return advisory


def blocked_progress(j):
    """Blocked Progress carries a reason without changing due times or reminders."""
    name, agent = start(j, "blocked",
                        "--env", f"ATTENTION_SERVER_TEST_PROGRESS_REMINDER_MS={FLOOR_MS},{SPACING_MS}")
    if agent.ok("capabilities").get("features", {}).get("progress_blocked") is not True:
        raise DoesNotApply(f"Server {j.server(name)['version']} does not advertise progress_blocked")
    phone = j.device(server=name)
    at = (now_ms() - HOUR_MS) // 1000 * 1000
    sent = send_progress(j, agent, "--blocked", "Waiting for the export",
                         "--next-update-due", rfc3339(at))
    item, session = sent["item_id"], sent["session_handle"]

    def check(reason, due):
        for message in (sent_message(agent, item), j.item(phone, item)):
            progress = message["message"]["progress"]
            if reason is None:
                j.check("blocked" not in progress, "ordinary Progress omits the reason")
            else:
                j.equal(progress.get("blocked"), reason, "the read carries the current reason")
            j.equal(message.get("next_update_due_at_ms"), due, "the due time is independent")

    check("Waiting for the export", at)
    advisory = next_reminder(j, agent, item, session, 1)
    j.equal(advisory["request_revision"], 1, "the overdue blocked revision still sends a reminder")

    later = at + 3 * HOUR_MS
    agent.ok("progress", "--session", session, "--request", item, "--percent", "60", "--stage", "verify",
             "--blocked", "Waiting for verification", "--next-update-due", rfc3339(later))
    check("Waiting for verification", later)
    agent.ok("progress", "--session", session, "--request", item, "--percent", "70", "--stage", "verify",
             "--next-update-due", rfc3339(later))
    check(None, later)

    mcp = Session(j, agent, "agent")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    made = mcp.ok("send", title=j.unique("MCP blocked Progress"), type="progress", session="new",
                  progress={"percent": 10, "stage": "prepare", "blocked": "Waiting for input"},
                  next_update_due=rfc3339(later))["message"]
    item = made["item_id"]
    check("Waiting for input", later)
    mcp.ok("progress", session=made["session"], request=item, percent=20, stage="prepare",
           blocked="Waiting for staging", next_update_due=rfc3339(later))
    check("Waiting for staging", later)
    for invalid in (None, 123, {"why": "Waiting"}):
        mcp.error("progress", session=made["session"], request=item, percent=30, stage="prepare",
                  blocked=invalid, next_update_due=rfc3339(later))
        check("Waiting for staging", later)
        mcp.error("send", title=j.unique("Invalid blocked reason"), type="progress", session="new",
                  progress={"percent": 10, "stage": "prepare", "blocked": invalid})


JOURNEYS = [Journey("AG-13 Progress due time on send and update", ["send", "mcp"], due_time),
            Journey("AG-13b a Progress reminder reaches the agent", ["fyi-progress"], reminder),
            Journey("AG-13c Blocked Progress and its timeout", ["fyi-progress", "mcp"], blocked_progress)]
