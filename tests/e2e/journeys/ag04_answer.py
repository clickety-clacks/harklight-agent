"""AG-04 A person answers and the agent hears."""
import base64
import json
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
    receipt = agent.ok("receipt", "--item-id", first.item)
    j.equal(receipt["response"]["message"]["terminal"]["delivery"]["outcome"], "handed", "receipt reports the handoff")
    result = agent.ok("result", "--item-id", first.item, "--status", "applied")
    j.equal(result["kind"], "committed", "result commits")
    seen = j.item(phone, first.item)
    j.equal(seen["result"]["status"], "applied", "the person sees the agent's result")
    entries = agent.ok("message-entries", "--item-id", first.item)["entries"]
    j.equal([e["result"]["status"] for e in entries if e["kind"] == "result"], ["applied"], "the result is an entry")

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
    # By sender and message ID.
    by_id = ask()
    listed = next(i for i in phone.ok("inbox", "--limit", "100")["items"] if i["item_id"] == by_id.item)
    message = listed["message"]
    got = phone.ok("item-get", "--message-id", message["message_id"], "--sender-id", message["sender_id"])
    j.equal(got["item"]["item_id"], by_id.item, "item-get resolves a sender and message ID")
    phone.ok("answer", "--message-id", message["message_id"], "--sender-id", message["sender_id"],
             "--request-revision", "1", "--choice", "choice-2")
    j.equal(wake(by_id.session, by_id.item)["answer"], "Hold", "answer resolves a sender and message ID")
    late = phone.refused("answer", "--item-id", by_id.item, "--request-revision", "1", "--choice", "choice-1")
    j.check(late.json["error"].startswith("already"), "a second answer is refused")

    # Seen, bulk Seen and dismiss.
    fyi = [ask("--body", f"n{n}", kind="fyi") for n in range(3)]
    phone.ok("seen", "--item-id", fyi[0].item)
    j.listen_until(agent, lambda l: l["data"]["item_id"] == fyi[0].item and l["data"]["seen"],
                   "Seen", "--session", fyi[0].session, "--ack2")
    j.equal(j.item(phone, fyi[0].item)["seen"], True, "Seen marks the FYI and the agent hears it")
    agent.ok("revise", "--item-id", fyi[2].item, "--base-revision", "1", "--title", fyi[2].title + " v2")
    done = phone.ok("bulk-seen", "--item", f"{fyi[1].item}:1", "--item", f"{fyi[2].item}:2")
    j.equal([r["outcome"] for r in done["response"]["results"]], ["marked", "marked"],
            "bulk Seen marks each FYI at the revision named for it")
    j.equal([j.item(phone, f.item)["terminal"]["answer"] for f in fyi[1:]], [{"kind": "seen"}] * 2,
            "bulk Seen settles each FYI in the snapshot as Seen")

    old = j.send(agent, kind="fyi", session=session)
    agent.ok("revise", "--item-id", old.item, "--base-revision", "1", "--title", old.title + " v2")
    now = j.send(agent, kind="fyi", session=session)
    done = phone.ok("bulk-seen", "--item", f"{old.item}:1", "--item", f"{now.item}:1")
    j.equal([r["outcome"] for r in done["response"]["results"]], ["stale", "marked"],
            "bulk Seen reports each item: a changed one is stale, the others marked")

    progress = agent.ok("send", "--session", session, "--sender-id", j.sender(), "--type", "progress",
                        "--title", j.unique("Job"), "--progress", "50", "--progress-stage", "run")
    agent.ok("progress", "--session", session, "--request", progress["item_id"], "--percent", "60", "--stage", "run")
    phone.ok("dismiss", "--item-id", progress["item_id"], "--request-revision", "2")
    j.equal(j.item(phone, progress["item_id"]).get("progress_dismissed"), True, "dismiss marks the Progress item dismissed")
    agent.ok("progress", "--session", session, "--request", progress["item_id"], "--percent", "70", "--stage", "run")
    j.check(not j.item(phone, progress["item_id"]).get("progress_dismissed"),
            "new progress brings a dismissed item back")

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


JOURNEYS = [Journey("AG-04 a person answers and the agent hears", ["answer", "inbox"], run)]
