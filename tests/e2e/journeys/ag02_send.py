"""AG-02 Send every kind of message and read it back."""
import json
import uuid

from . import Journey


def labels(message):
    return [a["label"] for a in message["answer_ui"]["actions"]]


def run(j):
    agent, phone = j.agent(), j.device()
    sender = j.sender()

    def read_back(sent):
        got = agent.ok("message-get", "--item-id", sent.item)
        return got.get("message", got)

    def seen_by_person(sent):
        return j.item(phone, sent.item)["message"]

    # FYI: a Seen action, no answer controls.
    fyi = j.send(agent, "--body", "Build finished", kind="fyi", sender=sender)
    shown = seen_by_person(fyi)
    j.equal((shown["title"], shown["body"], shown["message_type"], labels(shown)),
            (fyi.title, "Build finished", "fyi", ["Seen"]), "an FYI reaches the person with a Seen action")

    # Request with choices, in the order given, and the optional message fields.
    request = j.send(agent, "--choice", "Ship", "--choice", "Hold", "--choice=--not-yet",
                     "--choice-style", "Hold=destructive",
                     "--importance", "high", "--by-when", "2031-01-02T03:04:05+01:00",
                     "--stake", "the release", "--thread", "release-1", "--display-name", "Release bot",
                     "--default", "Ship", "--default-at", "2031-01-02T03:04:05Z", sender=sender)
    shown = seen_by_person(request)
    j.equal(labels(shown)[:3], ["Ship", "Hold", "--not-yet"], "choices keep their order and exact text")
    j.equal(shown["by_when"], 1925085845000, "an RFC 3339 by-when arrives as the same instant")
    j.equal((shown["stake"], shown["thread"]), ("the release", "release-1"), "stake and thread arrive")
    j.equal(("thread" in request.output, "thread_reminder" in request.output), (False, False),
            "a passed thread is not reported as assigned")
    j.equal(shown["urgency"], "high", "the importance estimate arrives")
    j.equal(shown["display_name"], "Release bot", "the display name arrives")
    j.equal(shown["default"], {"value": "Ship", "at": 1925089445000}, "the default and when it applies arrive")
    # The Server currently holds choice styles back from clients, so this is what the Agent sends.
    j.equal(request.output["prepared"]["message"]["choice_styles"], {"choice-2": "destructive"},
            "the choice style is sent for the choice it names")

    # Named choices from a file.
    choices = j.path("choices.json", json.dumps([{"id": "go", "label": "Go"}, {"id": "stop", "label": "Stop"}]))
    named = j.send(agent, "--choices-json", choices, sender=sender)
    ids = [a["id"] for a in seen_by_person(named)["answer_ui"]["actions"]]
    j.equal(ids[:2], ["go", "stop"], "named choice IDs are kept")

    # A written reply request.
    written = j.send(agent, "--reply", sender=sender)
    j.equal(labels(seen_by_person(written)), ["Reply"], "a reply request offers Reply")

    # Progress: sent, then updated in place; lowering keeps earlier notes.
    progress = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "progress",
                        "--title", j.unique("Deploy"), "--progress", "20", "--progress-stage", "build",
                        "--progress-note", "compiling", "--ask", "Deploy this release")
    session, item = progress["session_handle"], progress["item_id"]
    for percent, stage, note in (("60", "test", "running"), ("60", "build", "again"), ("40", "build", "redo")):
        updated = agent.ok("progress", "--session", session, "--request", item, "--percent", percent,
                           "--stage", stage, "--note", note)
        j.equal(updated["kind"], "committed", f"progress update to {percent}% {stage} commits")
    now = j.item(phone, item)
    j.equal(now["item_id"], item, "progress updates stay on one item")
    j.equal(now["message"]["ask"], "Deploy this release", "Progress updates keep ask")
    bar = now["message"]["progress"]
    j.equal((bar["percent"], bar["stage"]), (40, "build"), "the person sees the latest percent and stage")
    j.equal(sum(s["width"] for s in bar["segments"]), 40, "the bar's widths add up to the percent")
    j.check("compiling" in [s["note"] for s in bar["segments"]], "lowering the percent keeps earlier notes")

    # Invalid input is refused before anything is sent.
    before = len(agent.ok("messages", "--sender", sender)["messages"])
    for args, needle in (
        (["--type", "request", "--title", "x"], "--choice"),
        (["--type", "nope", "--title", "x"], "nope"),
        (["--type", "request", "--title", "x", "--reply", "--importance", "wrong"], "importance"),
        (["--type", "request", "--title", "x", "--reply", "--by-when", "tomorrow"], "by-when"),
        (["--type", "progress", "--title", "x", "--progress", "10", "--progress-stage", "s", "--reply"], ""),
        (["--kind", "progress", "--title", "x"], "progress"),
    ):
        result = agent.run("send", "--session", "new", "--sender-id", sender, *args)
        j.check(result.code != 0 and needle in result.text, f"send is refused locally: {' '.join(args)}")
    j.equal(len(agent.ok("messages", "--sender", sender)["messages"]), before, "refused sends create nothing")

    # Reading back: get, by sender and message ID, list, entries, search, paging.
    got = read_back(request)
    j.equal((got["item_id"], got["message"]["title"], got["revision"]), (request.item, request.title, 1),
            "message-get returns the sent message")
    j.equal(got.get("thread"), "release-1", "message-get shows the thread")
    mine = agent.ok("messages", "--sender", sender)["messages"]
    expected = [item, written.item, named.item, request.item, fyi.item]
    j.equal(next(m for m in mine if m["item_id"] == request.item).get("thread"), "release-1",
            "messages shows the thread")
    j.equal([m["item_id"] for m in mine], expected, "messages lists this sender's messages, newest first")
    one = agent.ok("messages", "--session", request.session)["messages"]
    j.equal([m["item_id"] for m in one], [request.item], "messages filters by session")

    seen, page, pages = [], None, 0
    while True:
        found = agent.ok("search", "--sender", sender, "--limit", "2", *(["--page", page] if page else []))
        seen += [m["item_id"] for m in found["items"]]
        pages += 1
        page = found.get("next_page")
        if not page:
            break
    j.equal(seen, expected, "search pages through every message once")
    j.check(pages >= 3, "search honours the page limit")
    by_text = agent.ok("search", "--q", named.title)["items"]
    j.equal([m["item_id"] for m in by_text], [named.item], "search finds a message by its text")

    message_id = next(m for m in agent.ok("search", "--sender", sender)["items"]
                      if m["item_id"] == request.item)["message"]["message_id"]
    by_id = agent.ok("message-get", f"--message-id={message_id}", "--sender-id", sender)
    j.equal((by_id["item"]["item_id"], by_id["view"]), (request.item, "account"),
            "message-get finds a message by sender and message ID")

    # Search by session and by message ID.
    for args, what in ((["--session", request.session], "session"), ([f"--message-id={message_id}"], "message ID")):
        found = agent.ok("search", *args)["items"]
        j.equal([m["item_id"] for m in found], [request.item], f"search filters by {what}")
    found = agent.ok("search", "--session", request.session, "--sender", j.sender())
    j.equal(found["items"], [], "search filters combine")

    for n in range(3):
        agent.ok("reply", "--item-id", written.item, "--body", f"note {n}")
    newest = agent.ok("message-entries", "--item-id", written.item, "--limit", "2")
    j.equal([e["text"] for e in newest["entries"]], ["note 1", "note 2"], "message-entries returns the newest page")
    j.equal(newest["older"], True, "and says older entries exist")
    older = agent.ok("message-entries", "--item-id", written.item, "--before", newest["entries"][0]["entry_id"])
    j.equal([e["text"] for e in older["entries"]], ["note 0"], "message-entries pages back")

    missing = agent.refused("message-get", "--item-id", "i999999999")
    j.equal(missing.json["error"], "not_found", "an unknown item is a definite not_found")

    # Another agent of the same account reads it as an account view.
    other = j.agent("other")
    foreign = other.ok("message-get", "--item-id", request.item)
    j.equal((foreign["view"], foreign["item"]["item_id"], foreign["item"]["message"]["title"]),
            ("account", request.item, request.title), "another connection of the account reads it as an account view")

    # Entries belong to the sender's own connection.
    status, _ = j.device_request(other, "GET", f"/v2/agent/messages/{written.item}/entries")
    j.equal(status, 404, "another connection cannot read the sender's entries")

    # A choice screen with no illustrations member is stored with an empty list.
    screen = {
        "schema": "attention-client.ui/1", "requires": ["scene/1", "result/1", "response/1"],
        "inputs": [{"kind": "response", "id": "pick", "label": "Pick a time", "actions": [
            {"id": i, "label": i.title(), "kind": "value", "value": i} for i in ("morning", "afternoon")]}],
        "open": {"kind": "stack", "axis": "vertical", "children": [
            {"kind": "text", "text": "When should we start?", "style": "title"},
            {"kind": "input", "id": "pick", "layout": "cards"}]},
        "resolved": {"kind": "text", "text": "Answer recorded", "style": "body"},
        "submission": {"label": "Send", "result": {
            "kind": "object", "members": [{"name": "pick", "value": {"kind": "input", "id": "pick"}}]}}}
    walk = j.send(agent, "--answer-ui", j.path("screen.json", json.dumps(screen)), sender=j.sender())
    stored = dict(screen, illustrations=[])
    for what, message in (("the sender", read_back(walk)["message"]), ("the person", seen_by_person(walk))):
        j.equal((message["answer_ui"], "answer_ui_unavailable" in message), (stored, False),
                f"{what} reads the screen with an empty illustrations list")

    # A list page token belongs to the connection and filters that made it.
    bulk = j.sender()
    many = j.send(agent, "--reply", sender=bulk)
    ids = [many.item] + [j.send(agent, "--reply", sender=bulk, session=many.session).item for _ in range(50)]
    first = agent.ok("messages", "--session", many.session)
    j.equal([m["item_id"] for m in first["messages"]], ids[:0:-1], "a page holds the newest fifty")
    token = first["next_page"]
    last = agent.ok("messages", "--session", many.session, "--page", token)
    j.equal(([m["item_id"] for m in last["messages"]], last.get("next_page")), ([many.item], None),
            "the next page holds the rest")
    stolen = other.refused("messages", "--session", many.session, "--page", token)
    unfiltered = agent.refused("messages", "--page", token)
    j.equal((stolen.json["error"], unfiltered.json["error"]), ("invalid_field", "invalid_field"),
            "the token works for no other connection or filter")

    # Prepare is offline until execute; execute and retry give one message.
    op = str(uuid.uuid4())
    title = j.unique("Prepared")
    prepared = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "fyi", "--title", title,
                        "--prepare", "--op-id", op)
    j.check(prepared["kind"] != "committed", "send --prepare does not commit")
    j.equal(agent.ok("search", "--q", title)["items"], [], "a prepared send is not on the Server")
    done = agent.ok("send", "--execute", "--op-id", op)
    again = agent.ok("retry", "--op-id", op)
    j.equal((done["kind"], again["item_id"]), ("committed", done["item_id"]), "execute commits and retry returns the same item")
    j.equal(len(agent.ok("search", "--q", title)["items"]), 1, "execute and retry create one message")

    # The same operation key with different input is refused, not sent twice.
    changed = agent.run("send", "--session", "new", "--sender-id", sender, "--type", "fyi",
                        "--title", title + " changed", "--op-id", op)
    j.check(changed.code != 0, "an operation key cannot be reused for a different send")
    j.equal(len(agent.ok("search", "--q", title)["items"]), 1, "and creates nothing")


JOURNEYS = [Journey("AG-02 send every kind of message and read it back", ["send"], run)]
