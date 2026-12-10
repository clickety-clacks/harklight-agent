"""AG-04 A person answers and the agent hears."""
import base64
import json
import os
import uuid

from . import Journey


# A custom answer screen (attention-client.ui/1) with one picture choice.
SCREEN = {
    "schema": "attention-client.ui/1",
    "requires": ["scene/1", "result/1", "illustration/1", "response/1", "image/1"],
    "illustrations": [{"id": "cover", "label": "Cover", "width": 100, "height": 100,
                       "primitives": [{"kind": "image", "x": 0, "y": 0, "width": 100, "height": 100,
                                       "file": "cover.png"}]}],
    "inputs": [{"kind": "response", "id": "cover-choice", "label": "Choose a cover",
                "actions": [{"id": "blue", "label": "Blue cover", "kind": "value", "value": "blue",
                             "illustration": "cover"}]}],
    "open": {"kind": "input", "id": "cover-choice", "layout": "cards"},
    "resolved": {"kind": "text", "text": "Recorded", "style": "body"},
    "submission": {"label": "Send answer", "result": {"kind": "input", "id": "cover-choice"}},
}
PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")


def run(j):
    agent, phone = j.agent(), j.device()
    session = str(uuid.uuid4())

    def ask(*args, kind="request"):
        return j.send(agent, *(args or ("--choice", "Ship", "--choice", "Hold")), kind=kind, session=session)

    def answered(line, item):
        return line["kind"] == "message" and line["data"]["item_id"] == item and \
            line["data"]["terminal"]["state"] == "answered"

    def wake(handle, item):
        line, _ = j.listen_until(agent, lambda l: answered(l, item), f"the answer to {item}",
                                 "--session", handle, "--ack2")
        return line["data"]["terminal"]

    # The inbox, and one item opened.
    first = ask()
    inbox = phone.ok("inbox")
    j.check(first.item in [i["item_id"] for i in inbox["items"]], "the request is in the person's inbox")
    page = phone.ok("inbox", "--limit", "1")
    j.equal(len(page["items"]), 1, "the inbox honours a page size")
    second = ask()
    page = phone.ok("inbox", "--limit", "1")
    rest = phone.ok("inbox", "--limit", "1", "--page", page["next_page"])
    j.check(rest["items"] and rest["items"][0]["item_id"] != page["items"][0]["item_id"],
            "the next page continues where the first stopped")

    # An item with its conversation, a page at a time.
    for n in range(2):
        agent.ok("reply", "--item-id", second.item, "--body", f"more {n}")
    opened = phone.ok("item-get", "--item-id", second.item, "--entries", "--limit", "1")
    j.equal((opened["item"]["item"]["item_id"], [e["text"] for e in opened["entries"]["entries"]],
             opened["entries"]["older"]), (second.item, ["more 1"], True),
            "item-get --entries returns the item and the newest page of its entries")

    # An answer names the revision the person saw.
    changed = ask()
    agent.ok("revise", "--item-id", changed.item, "--base-revision", "1", "--title", changed.title + " v2")
    stale = phone.refused("answer", "--item-id", changed.item, "--request-revision", "1", "--choice", "choice-1")
    j.equal(stale.json["error"], "stale_request", "an answer to a revision that has changed is refused")
    rev = j.item(phone, changed.item)["rev"]
    for words in (("--comment", "too late"), ()):
        stale = phone.refused("answer", "--item-id", changed.item, "--request-revision", "1", *words)
        j.equal(stale.json["error"], "stale_request", "so is a written answer or No comment to it")
    now = j.item(phone, changed.item)
    j.equal((now.get("terminal"), now["rev"]), (None, rev), "and nothing is applied")
    phone.ok("answer", "--item-id", changed.item, "--request-revision", "2", "--choice", "choice-1")
    j.equal(wake(changed.session, changed.item)["answer"], "Ship", "the answer to the current revision arrives")

    # A listener that is already waiting wakes on the answer.
    waiting = agent.stream("listen", "--session", first.session, "--next", "--ack2")
    phone.ok("answer", "--item-id", first.item, "--request-revision", "1", "--choice", "choice-1",
             "--comment", "after lunch")
    woke = waiting.event(lambda l: answered(l, first.item), "the answer")
    j.equal(waiting.wait().code, 0, "listen --next exits after delivering the answer")
    terminal = woke["data"]["terminal"]
    j.equal((terminal["answer"], terminal["outcome"]["id"], terminal["outcome"]["note"]),
            ("Ship", "choice-1", "after lunch"), "the agent hears the choice and its note")

    # Handoff receipt, then the result.
    receipt = agent.ok("receipt", "--item-id", first.item, "--agent", "e2e")
    j.equal(receipt["response"]["message"]["terminal"]["delivery"]["outcome"], "handed", "receipt reports the handoff")
    handed = receipt["response"]["message"]["terminal"]["delivery"]
    j.equal((handed["delivered"], handed["agent"]), (True, "e2e"), "delivered, to the agent it names")
    result = agent.ok("result", "--item-id", first.item, "--status", "applied")
    j.equal(result["kind"], "committed", "result commits")
    seen = j.item(phone, first.item)
    j.equal(seen["result"]["status"], "applied", "the person sees the agent's result")
    entries = agent.ok("message-entries", "--item-id", first.item)["entries"]
    j.equal([e["result"]["status"] for e in entries if e["kind"] == "result"], ["applied"], "the result is an entry")

    delivery = agent.ok("message-get", "--item-id", first.item)["message"]["terminal"]["delivery"]
    j.equal((delivery["delivered"], delivery["acted"]), (True, True), "the answer is delivered and acted on")
    twice = agent.refused("result", "--item-id", first.item, "--status", "received")
    j.equal(twice.json["error"], "already_closed", "one result settles it")

    # Other: the request offers it, and it is answered with the person's own words.
    other = ask()
    offered = j.item(phone, other.item)["message"]["answer_ui"]["actions"][-1]
    j.equal(offered, {"id": "harklight:other", "kind": "text", "label": "Other"},
            "a request with choices also offers Other")
    phone.ok("answer", "--item-id", other.item, "--request-revision", "1", "--comment", "neither")
    terminal = wake(other.session, other.item)
    j.equal((terminal["outcome"], terminal["answer"]), ({"kind": "reply", "text": "neither"}, "neither"),
            "the agent hears a written answer in place of a choice")
    # A written answer.
    written = ask("--reply")
    phone.ok("answer", "--item-id", written.item, "--request-revision", "1", "--comment", "In words")
    j.equal(wake(written.session, written.item)["answer"], "In words", "a written answer arrives")
    # No comment.
    none = ask("--reply")
    phone.ok("answer", "--item-id", none.item, "--request-revision", "1")
    terminal = wake(none.session, none.item)
    j.equal((terminal["state"], terminal.get("answer"), terminal["outcome"]), ("answered", None, {"kind": "no_comment"}),
            "No comment answers without words")
    j.equal(j.item(phone, none.item)["terminal"]["answer"], {"kind": "no_comment"},
            "the person's item shows No comment")
    # A note beside a choice whose value is not text; an empty note is no note.
    choices = [{"id": "approve", "label": "Approve", "kind": "value", "value": "approved"},
               {"id": "defer", "label": "Defer", "kind": "value", "value": {"later": True}}]

    def valued():
        sent = ask()
        message = {"title": sent.title, "message_type": "request", "created_at": 1796000000000,
                   "answer_ui": {"schema": "attention-client.actions/1", "actions": choices}}
        agent.ok("revise", "--item-id", sent.item, "--base-revision", "1", "--message-json",
                 j.path("valued.json", json.dumps(message)))
        return sent

    noted = valued()
    phone.ok("answer", "--item-id", noted.item, "--request-revision", "2", "--choice", "defer",
             "--comment", "Only after the review \u2713")
    terminal = wake(noted.session, noted.item)
    j.equal((terminal["answer"], terminal["outcome"]),
            ({"later": True}, {"kind": "choice", "id": "defer", "label": "Defer",
                               "note": "Only after the review \u2713"}),
            "the agent hears the choice's value with the note beside it")
    shown = j.item(phone, noted.item)["terminal"]["answer"]
    j.equal((shown["kind"], shown["id"], shown.get("note")), ("choice", "defer", "Only after the review \u2713"),
            "and the person's item shows the note")
    plain = valued()
    status, body = j.device_request(phone, "POST", f"/v2/items/{plain.item}/answer",
                                    {"request_revision": 2, "choice": "approve", "comment": ""})
    j.equal(status, 200, f"a choice with an empty note is accepted: {body}")
    j.equal(wake(plain.session, plain.item)["outcome"], {"kind": "choice", "id": "approve", "label": "Approve"},
            "an empty note leaves no note")
    # A custom answer screen: the picture goes with it, and the result comes back unchanged.
    screen = j.path("screen.json", json.dumps(SCREEN))
    picture = j.path("cover.png", PNG)
    custom = ask("--answer-ui", screen, "--file", picture)
    value = {"cover": "blue", "n": [1, None]}
    result_file = j.path("result.json", json.dumps(value))
    selections = j.path("selections.json", json.dumps([{"input_id": "cover-choice", "action_id": "blue"}]))
    phone.ok("answer", "--item-id", custom.item, "--request-revision", "1", "--result-json", result_file,
             "--selections-json", selections)
    terminal = wake(custom.session, custom.item)
    j.check(terminal["answer"] == value or terminal.get("outcome", {}).get("result") == value,
            "the structured result arrives unchanged")
    j.equal(terminal.get("selections"), [{"input_id": "cover-choice", "action_id": "blue"}], "with the selections")
    null = ask("--answer-ui", screen, "--file", picture)
    phone.ok("answer", "--item-id", null.item, "--request-revision", "1", "--result-json",
             j.path("null.json", "null"))
    terminal = wake(null.session, null.item)
    j.check("answer" in terminal and terminal["answer"] is None, "a null result is an answer of its own")
    # Plain words settle a custom screen too.
    instead = ask("--answer-ui", screen, "--file", picture)
    phone.ok("answer", "--item-id", instead.item, "--request-revision", "1", "--comment", "None of these")
    j.equal(wake(instead.session, instead.item)["answer"], "None of these",
            "a written answer settles a custom answer screen")
    # Long bodies: a reply and a structured result well over 64 KB.
    big = ask("--answer-ui", screen, "--file", picture)
    long = "a long pasted reply " * 10000
    # One command-line argument cannot carry this much, so post it as the app does.
    status, got = j.device_request(phone, "POST", f"/v2/items/{big.item}/replies", {"text": long})
    j.equal(status, 200, "a 200 KB reply is accepted")
    entries = agent.ok("message-entries", "--item-id", big.item)["entries"]
    j.check(long in [e.get("text") for e in entries], "a 200 KB reply arrives whole")
    rows = [{"choice": "blue", "note": f"row {n}"} for n in range(4000)]
    big_file = j.path("big.json", json.dumps(rows))
    j.check(os.path.getsize(big_file) > 64 * 1024, "the result is over 64 KB")
    phone.ok("answer", "--item-id", big.item, "--request-revision", "1", "--result-json", big_file)
    terminal = j.item(phone, big.item)["terminal"]
    j.equal(terminal["state"], "answered", "a large structured result is accepted")
    # By sender and message ID.
    by_id = ask()
    listed = next(i for i in phone.ok("inbox", "--limit", "100")["items"] if i["item_id"] == by_id.item)
    message = listed["message"]
    got = phone.ok("item-get", f"--message-id={message['message_id']}", "--sender-id", message["sender_id"])
    j.equal(got["item"]["item_id"], by_id.item, "item-get resolves a sender and message ID")
    phone.ok("answer", f"--message-id={message['message_id']}", "--sender-id", message["sender_id"],
             "--request-revision", "1", "--choice", "choice-2")
    j.equal(wake(by_id.session, by_id.item)["answer"], "Hold", "answer resolves a sender and message ID")
    late = phone.refused("answer", "--item-id", by_id.item, "--request-revision", "1", "--choice", "choice-1")
    j.check(late.json["error"].startswith("already"), "a second answer is refused")
    # An FYI's Seen is its answer; nothing answers it again, or a retracted message.
    note = ask("--body", "a note", kind="fyi")
    phone.ok("answer", "--item-id", note.item, "--request-revision", "1", "--choice", "seen")
    j.equal(wake(note.session, note.item)["answer"], {"acknowledgment": "seen"}, "the agent hears Seen as the answer")
    for words in (("--choice", "seen"), ("--comment", "ok"), ()):
        again = phone.refused("answer", "--item-id", note.item, "--request-revision", "1", *words)
        j.equal(again.json["error"], "already_answered", "an answered FYI takes no other answer")
    gone = ask("--reply")
    agent.ok("retract", "--item-id", gone.item)
    again = phone.refused("answer", "--item-id", gone.item, "--request-revision", "1", "--comment", "Hi")
    j.equal(again.json["error"], "already_retracted", "a retracted message cannot be answered")

    # Acknowledge, bulk Acknowledge (and their earlier names) and dismiss.
    fyi = [ask("--body", f"n{n}", kind="fyi") for n in range(3)]
    phone.ok("acknowledge", "--item-id", fyi[0].item)
    j.listen_until(agent, lambda l: l["data"]["item_id"] == fyi[0].item and l["data"]["acknowledged"],
                   "Acknowledged", "--session", fyi[0].session, "--ack2")
    j.equal(j.item(phone, fyi[0].item)["acknowledged"], True,
            "Acknowledge marks the FYI and the agent hears it")
    agent.ok("revise", "--item-id", fyi[2].item, "--base-revision", "1", "--title", fyi[2].title + " v2")
    done = phone.ok("bulk-acknowledge", "--item", f"{fyi[1].item}:1", "--item", f"{fyi[2].item}:2")
    j.equal([r["outcome"] for r in done["response"]["results"]], ["marked", "marked"],
            "bulk Acknowledge marks each FYI at the revision named for it")
    j.equal([j.item(phone, f.item)["terminal"]["answer"] for f in fyi[1:]], [{"kind": "acknowledged"}] * 2,
            "bulk Acknowledge settles each FYI in the snapshot as Acknowledged")

    old = j.send(agent, kind="fyi", session=session)
    agent.ok("revise", "--item-id", old.item, "--base-revision", "1", "--title", old.title + " v2")
    now = j.send(agent, kind="fyi", session=session)
    done = phone.ok("bulk-seen", "--item", f"{old.item}:1", "--item", f"{now.item}:1")
    j.equal([r["outcome"] for r in done["response"]["results"]], ["stale", "marked"],
            "bulk-seen, the earlier name, reports each item: a changed one is stale, the others marked")

    progress = agent.ok("send", "--session", session, "--sender-id", j.sender(), "--type", "progress",
                        "--title", j.unique("Job"), "--progress", "50", "--progress-stage", "run")
    agent.ok("progress", "--session", session, "--request", progress["item_id"], "--percent", "60", "--stage", "run")
    phone.ok("dismiss", "--item-id", progress["item_id"], "--request-revision", "2")
    j.equal(j.item(phone, progress["item_id"]).get("progress_dismissed"), True, "dismiss marks the Progress item dismissed")
    agent.ok("progress", "--session", session, "--request", progress["item_id"], "--percent", "70", "--stage", "run")
    j.check(not j.item(phone, progress["item_id"]).get("progress_dismissed"),
            "new progress brings a dismissed item back")

    # Dismissal outlasts an unrelated edit and ends when the message stops being Progress.
    job = j.send(agent, "--progress", "10", "--progress-stage", "run", kind="progress", session=session)
    phone.ok("dismiss", "--item-id", job.item, "--request-revision", "1")
    agent.ok("revise", "--item-id", job.item, "--base-revision", "1", "--title", job.title + " v2")
    now = j.item(phone, job.item)
    j.equal((now["request_revision"], now.get("progress_dismissed")), (2, True),
            "a new title keeps the dismissal")
    content = {k: v for k, v in now["message"].items() if k not in ("sender_id", "message_id", "supersedes")}
    ordinary = {k: v for k, v in content.items() if k != "progress"}
    agent.ok("revise", "--item-id", job.item, "--base-revision", "2", "--message-json",
             j.path("ordinary.json", json.dumps(ordinary)))
    now = j.item(phone, job.item)
    j.equal((now["request_revision"], "progress" in now["message"], bool(now.get("progress_dismissed"))),
            (3, False, False), "leaving Progress clears the dismissal")
    agent.ok("revise", "--item-id", job.item, "--base-revision", "3", "--message-json",
             j.path("progress.json", json.dumps(content)))
    now = j.item(phone, job.item)
    j.equal((now["request_revision"], "progress" in now["message"], bool(now.get("progress_dismissed"))),
            (4, True, False), "and Progress again starts undismissed")
    refused = phone.exits(5, "dismiss", "--item-id", fyi[0].item, "--request-revision", "1")
    j.equal(refused.json["error"], "unsupported", "an ordinary FYI cannot be dismissed")

    # Handoff that did not happen, and rerouted.
    missed = ask()
    phone.ok("answer", "--item-id", missed.item, "--request-revision", "1", "--choice", "choice-1")
    wake(missed.session, missed.item)
    told = agent.ok("receipt", "--item-id", missed.item, "--not-handed", "the session had ended")
    j.check("the session had ended" in json.dumps(told["response"]), "receipt --not-handed records why")
    moved = ask()
    phone.ok("answer", "--item-id", moved.item, "--request-revision", "1", "--choice", "choice-1")
    wake(moved.session, moved.item)
    told = agent.ok("receipt", "--item-id", moved.item, "--rerouted")
    j.equal(told["response"]["message"]["terminal"]["delivery"]["rerouted"], True, "receipt --rerouted is recorded")

    ordering(j, agent, phone, session)


def whole_inbox(phone, page=None):
    """Every item from here to the end of the inbox, a page at a time."""
    items = []
    while True:
        got = phone.ok("inbox", "--limit", "20", *(("--page", page) if page else ()))
        items += got["items"]
        page = got.get("next_page")
        if not page:
            return items


def ordering(j, agent, phone, session):
    """Order and paging of the inbox and of one item's entries."""
    def ask(*args):
        return j.send(agent, "--reply", *args, session=session)

    # One item's entries, backwards a page at a time.
    talk = ask()
    for n in range(1, 6):
        agent.ok("reply", "--item-id", talk.item, "--body", f"Note {n}")
    path = f"/v2/items/{talk.item}/entries"
    status, whole = j.device_request(phone, "GET", path)
    j.equal((status, whole["older"], [e["text"] for e in whole["entries"] if e.get("text")]),
            (200, False, [f"Note {n}" for n in range(1, 6)]), "unpaged entries are all there, oldest first")
    j.check(all(e["item_id"] == talk.item and e["rev"] >= 1 for e in whole["entries"]),
            "each entry names its item and a rev")
    pages, query = [], "?limit=2"
    while len(pages) <= len(whole["entries"]):
        status, got = j.device_request(phone, "GET", path + query)
        j.equal(status, 200, f"a page of entries: {got}")
        pages.insert(0, got["entries"])
        if not got["older"]:
            break
        query = f"?limit=2&before={got['entries'][0]['entry_id']}"
    j.equal([e for p in pages for e in p], whole["entries"], "pages before each other cover every entry once")
    j.check(len(pages[0]) <= 2 and all(len(p) == 2 for p in pages[1:]), "each page is the size asked for")

    # Arrivals between two pages move nothing that was already there.
    for _ in range(4):
        ask()
    first = phone.ok("inbox", "--limit", "3")
    keys = {i["item_id"]: i["rank"]["key"] for i in first["items"]}
    late = {ask().item, ask().item}
    shown = [i["item_id"] for i in first["items"] + whole_inbox(phone, first["next_page"])]
    j.equal(len(shown), len(set(shown)), "no item repeats across pages")
    now = whole_inbox(phone)
    j.equal([i["item_id"] for i in now if i["item_id"] not in shown and i["item_id"] not in late], [],
            "no item that was already there is skipped")
    j.equal({i["item_id"]: i["rank"]["key"] for i in now if i["item_id"] in keys}, keys,
            "the first page's items keep their rank keys")
    j.check(all(i["rev"] > first["rev"] for i in now if i["item_id"] in late),
            "each arrival has a change after the first page")
    j.equal(len([i for i in now if i["item_id"] in late]), 2, "and both arrivals are in the inbox")

    # An Alarm stays ahead of newer ordinary messages, across a restart.
    before = [i["item_id"] for i in whole_inbox(phone)]
    alarm = ask("--importance", "alarm")
    newer = ask()
    j.fixture("stop")
    j.fixture("start")
    items = whole_inbox(phone)
    ids = [i["item_id"] for i in items]
    j.equal(items[ids.index(alarm.item)]["message"].get("alarm"), True, "the inbox marks the Alarm")
    j.check(ids.index(alarm.item) < ids.index(newer.item), "an older Alarm ranks before a newer message")
    alarms = [bool(i["message"].get("alarm")) for i in items if not i.get("terminal")]
    j.equal(alarms, sorted(alarms, reverse=True), "every open Alarm precedes the ordinary messages")
    j.equal([i for i in ids if i not in (alarm.item, newer.item)], before,
            "and the other items keep their order")


JOURNEYS = [Journey("AG-04 a person answers and the agent hears", ["answer", "inbox"], run)]
