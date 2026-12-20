"""AG-03 Change a sent message: revise, retract, supersede, lifecycle, end session."""
import json
import time
import uuid

from . import Journey


def message_id(agent, item):
    found = agent.ok("search", "--limit", "100")["items"]
    return next(m for m in found if m["item_id"] == item)["message"]["message_id"]


def run(j):
    agent, phone = j.agent(), j.device()
    sender = j.sender()

    def state(item):
        terminal = j.item(phone, item).get("terminal")
        return terminal["state"] if terminal else "open"

    # The sender's summary of the user's ask survives a revision and answer.
    summary = "Help me choose a release date"
    tracked = j.send(agent, "--reply", "--ask", summary, sender=sender)
    agent.ok("revise", "--item-id", tracked.item, "--base-revision", "1", "--title", tracked.title + " revised")
    phone.ok("answer", "--item-id", tracked.item, "--request-revision", "2", "--comment", "Next week")
    j.equal(j.item(phone, tracked.item)["message"]["ask"], summary, "person read keeps ask after answer")
    got = agent.ok("message-get", "--item-id", tracked.item)["message"]
    j.equal(got["message"]["ask"], summary, "agent read keeps ask after answer")
    replaced = j.send(agent, "--reply", "--ask", summary, sender=sender)
    agent.ok("revise", "--item-id", replaced.item, "--base-revision", "1", "--title", replaced.title,
             "--ask", "Choose another date")
    j.equal(j.item(phone, replaced.item)["message"]["ask"], "Choose another date", "revise can replace ask")

    # Revise in place.
    sent = j.send(agent, "--choice", "A", "--choice", "B", "--body", "first", "--stake", "money", sender=sender)
    title = j.unique("Revised")
    revised = agent.ok("revise", "--item-id", sent.item, "--base-revision", "1", "--title", title,
                       "--body", "second", "--choice", "C")
    j.equal(revised["response"]["message"]["revision"], 2, "revise makes revision 2")
    now = j.item(phone, sent.item)
    j.equal((now["message"]["title"], now["message"]["body"], now["request_revision"]),
            (title, "second", 2), "the person sees the revised message under the same item")
    j.equal([a["label"] for a in now["message"]["answer_ui"]["actions"]][:1], ["C"], "with the new choices")
    old = agent.ok("message-get", "--item-id", sent.item, "--revision", "1")
    j.check(sent.title in json.dumps(old), "revision 1 can still be read")

    newer = agent.ok("message-get", "--item-id", sent.item, "--revision", "2")["revision"]
    j.equal((newer["request_revision"], newer["message"]["title"]), (2, title), "so can revision 2, as itself")
    agent.refused("message-get", "--item-id", sent.item, "--revision", "9")
    status, _ = j.device_request(j.agent("other"), "GET", f"/v2/agent/messages/{sent.item}/revisions/1")
    j.equal(status, 404, "another connection cannot read the sender's revisions")

    stale = agent.refused("revise", "--item-id", sent.item, "--base-revision", "1", "--title", "stale")
    j.check("revision" in stale.text, "a stale base revision is refused")
    j.equal(j.item(phone, sent.item)["message"]["title"], title, "and changes nothing")
    phone.refused("answer", "--item-id", sent.item, "--request-revision", "1", "--choice", "choice-1")
    j.equal(state(sent.item), "open", "an answer to the old revision is refused")

    whole = j.path("message.json", json.dumps({
        "title": j.unique("Whole"), "message_type": "request", "created_at": 1796000000000,
        "answer_ui": {"schema": "attention-client.actions/1",
                      "actions": [{"id": "ok", "kind": "value", "label": "OK", "value": "OK"}]}}))
    agent.ok("revise", "--item-id", sent.item, "--base-revision", "2", "--message-json", whole)
    j.equal(j.item(phone, sent.item)["message"]["answer_ui"]["actions"][0]["id"], "ok",
            "a whole message from a file replaces the content")

    named = j.path("choices.json", json.dumps([{"id": "yes", "label": "Yes"}]))
    agent.ok("revise", "--item-id", sent.item, "--base-revision", "3", "--title", title, "--choices-json", named,
             "--reply")
    actions = j.item(phone, sent.item)["message"]["answer_ui"]["actions"]
    j.equal([(a["id"], a["label"], a["kind"]) for a in actions], [("yes", "Yes", "value"), ("reply", "Other", "text")],
            "revise replaces choices with named choices and keeps a written answer open")

    # Other: every send and revision of a request with choices offers it exactly once.
    other = {"id": "harklight:other", "kind": "text", "label": "Other"}
    reply = {"id": "reply", "kind": "text", "label": "Reply"}
    why = {"id": "why", "kind": "text", "label": "Why"}
    yes, no = [{"id": i, "kind": "value", "label": i.title(), "value": i} for i in ("yes", "no")]
    pick = j.send(agent, "--choice", "Yes", sender=sender)

    def actions():
        return j.item(phone, pick.item)["message"]["answer_ui"]["actions"]

    def replace(base, offered, run=agent.ok):
        message = {"title": pick.title, "message_type": "request", "created_at": 1796000000000,
                   "answer_ui": {"schema": "attention-client.actions/1", "actions": offered}}
        return run("revise", "--item-id", pick.item, "--base-revision", str(base), "--message-json",
                   j.path("actions.json", json.dumps(message)))

    j.equal([a["id"] for a in actions()], ["choice-1", "harklight:other"], "a send with choices gets Other")
    replace(1, [no])
    j.equal(actions(), [no, other], "so does a revision that replaces the choices")
    agent.ok("revise", "--item-id", pick.item, "--base-revision", "2", "--title", pick.title,
             "--body", "More")
    j.equal(actions(), [no, other], "a revision that keeps them keeps one Other")
    refused = replace(3, [no, reply, why], run=agent.refused)
    j.equal(refused.json["error"], "invalid_field", "two text actions beside choices are refused")
    j.equal((actions(), j.item(phone, pick.item)["request_revision"]), ([no, other], 3), "and change nothing")
    replace(3, [reply, yes])
    j.equal(actions(), [dict(reply, label="Other"), yes], "a single text action is the Other, with its ID and place")
    replace(4, [yes, other])
    j.equal(actions(), [yes, other], "Harklight's own Other sent back is unchanged")

    # A revision can change the type, with controls to match.
    notice = j.send(agent, kind="fyi", sender=sender)
    asked = {"title": j.unique("Question"), "message_type": "request", "created_at": 1796000000000,
             "answer_ui": {"schema": "attention-client.actions/1", "actions": [reply]}}
    j.equal(j.item(phone, notice.item)["message"]["message_type"], "fyi", "it starts as an FYI")
    agent.ok("revise", "--item-id", notice.item, "--base-revision", "1", "--message-json",
             j.path("asked.json", json.dumps(asked)))
    now = j.item(phone, notice.item)
    j.equal((now["request_revision"], now["message"]["message_type"], now["message"]["answer_ui"]["actions"]),
            (2, "request", [reply]), "a revision turns an FYI into a request")

    # Retract, by item and by message ID.
    done = agent.ok("retract", "--item-id", sent.item)
    j.equal((done["kind"], state(sent.item)), ("committed", "retracted"), "retract closes the message for the person")
    again = agent.refused("retract", "--item-id", sent.item)
    j.equal(again.json["error"], "already_retracted", "a second retract is a definite refusal")
    refused = agent.refused("lifecycle", "--item-id", sent.item, "--action", "cleared")
    j.equal(refused.json["error"], "already_closed", "lifecycle on a closed message is refused")
    kept = agent.ok("retry", "--op-id", done["op_id"])
    j.equal(kept["kind"], "committed", "retrying a committed operation reports the same outcome")

    by_id = j.send(agent, "--reply", sender=sender)
    agent.ok("retract", f"--message-id={message_id(agent, by_id.item)}")
    j.equal(state(by_id.item), "retracted", "retract by message ID finds the item")
    nothing = agent.run("retract", "--message-id", "no-such-message")
    j.check(nothing.code != 0, "retract of an unknown message ID sends no write")

    # Lifecycle actions set by the sender.
    for action in ("answered", "cleared", "expired", "superseded"):
        target = j.send(agent, "--reply", sender=sender)
        agent.ok("lifecycle", "--item-id", target.item, "--action", action)
        j.equal(state(target.item), action, f"lifecycle {action} shows on the person's side")

    # Closing is stamped when it happens, and only once.
    closing = j.send(agent, "--reply", sender=sender)
    before = time.time() * 1000
    agent.ok("lifecycle", "--item-id", closing.item, "--action", "cleared")
    at = agent.ok("message-get", "--item-id", closing.item)["message"]["terminal"]["at_ms"]
    j.check(abs(at - before) < 60_000, "lifecycle stamps the time of the transition")
    again = agent.refused("lifecycle", "--item-id", closing.item, "--action", "expired")
    j.equal((again.json["error"], state(closing.item)), ("already_closed", "cleared"),
            "a second transition is refused")

    # Supersede, by the item named and by the journal's own operation.
    first = j.send(agent, "--reply", sender=sender)
    second = j.send(agent, "--reply", "--supersedes", first.item, sender=sender)
    j.equal((state(first.item), state(second.item)), ("superseded", "open"), "--supersedes closes the earlier message")
    third = j.send(agent, "--reply", "--supersedes-local", second.op, sender=sender)
    j.equal((state(second.item), state(third.item)), ("superseded", "open"), "--supersedes-local closes the earlier message")
    found = agent.ok("search", "--sender", sender, "--state", "superseded")["items"]
    listed = {m["item_id"] for m in found}
    j.check({first.item, second.item} <= listed and third.item not in listed, "search filters by state")

    # Repeating an operation does not apply it twice, and its key cannot carry another change.
    plain = j.send(agent, "--reply", sender=sender)
    op = str(uuid.uuid4())
    agent.ok("revise", "--item-id", plain.item, "--base-revision", "1", "--title", "once", "--op-id", op)
    replay = agent.ok("retry", "--op-id", op)
    j.equal(replay["kind"], "committed", "retrying the operation reports it committed")
    j.equal(j.item(phone, plain.item)["request_revision"], 2, "and does not revise twice")
    changed = agent.run("revise", "--item-id", plain.item, "--base-revision", "2", "--title", "twice", "--op-id", op)
    j.check(changed.code != 0, "an operation key cannot carry a different revision")



def superseding(j):
    """A message that replaced another can still be changed."""
    agent, phone = j.agent(), j.device()
    sender = j.sender()
    old = j.send(agent, "--reply", sender=sender)
    new = j.send(agent, "--reply", "--supersedes", old.item, sender=sender)
    agent.ok("revise", "--item-id", new.item, "--base-revision", "1", "--title", j.unique("Again"))
    j.equal(j.item(phone, new.item)["request_revision"], 2, "a superseding message can be revised")
    first = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "progress",
                     "--title", j.unique("Job"), "--progress", "10", "--progress-stage", "run")
    second = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "progress",
                      "--title", j.unique("Job"), "--progress", "10", "--progress-stage", "run",
                      "--supersedes", first["item_id"])
    agent.ok("progress", "--session", second["session_handle"], "--request", second["item_id"],
             "--percent", "50", "--stage", "run")
    j.equal(j.item(phone, second["item_id"])["message"]["progress"]["percent"], 50,
            "a superseding Progress message can be updated")


JOURNEYS = [Journey("AG-03 change a sent message", ["send"], run),
            Journey("AG-03b change a message that superseded another", ["send"], superseding)]
