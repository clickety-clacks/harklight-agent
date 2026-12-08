"""AG-06 The feed keeps its place, including across a stopped Server and broken connections."""
import hashlib
import json
import os
import subprocess

from harness import Failed, wait_until
from proxy import CUT_LARGE, DOWN, DROP_REQUESTS, HOLD_RESPONSES, PASS

from . import Journey


def chat(text):
    return lambda l: l["kind"] == "entry" and l["data"].get("text") == text


def texts(lines):
    return [l["data"]["text"] for l in lines if l.get("kind") == "entry" and "text" in l.get("data", {})]


def new_chats(stream):
    """Chats a follower received as new: later copies of one only add its delivered mark."""
    lines = [json.loads(l) for l in stream.seen if l.startswith("{")]
    return [l["data"]["text"] for l in lines
            if l.get("kind") == "entry" and "text" in l["data"] and not l["data"]["delivery"]["delivered"]]


def forward_only(stream):
    """A replayed entry comes again at a revision already seen, delivered mark or not."""
    lines = [json.loads(l) for l in stream.seen if l.startswith("{")]
    revs = [l["rev"] for l in lines if l.get("kind") == "entry"]
    return revs == sorted(set(revs))


def position(lines):
    return [l for l in lines if l.get("kind") == "caught_up"][-1]["rev"]


def run(j):
    agent, phone = j.agent(), j.device()
    sent = j.send(agent, "--reply")
    scope = ["--session", sent.session]

    def say(text, item=None):
        phone.ok("person-reply", "--item-id", item or sent.item, "--text", text)

    nowhere = agent.run("read")
    j.check(nowhere.code == 2 and "--all-sessions" in nowhere.text, "a feed command without a scope is refused")
    j.equal(agent.run("read", "--session", sent.session, "--all-sessions").code, 2, "and with two scopes")

    # The caller keeps its own place.
    first = agent.lines("read", *scope, "--snapshot")
    j.equal((first[0]["kind"], first[0]["reason"]), ("baseline", "first_contact"), "a snapshot starts from a baseline")
    start = position(first)
    say("one")
    say("two")
    after = agent.lines("read", *scope, "--after", start)
    j.equal(texts(after), ["one", "two"], "--after returns exactly what came later, in order")
    marked = agent.lines("read", *scope, "--after", position(after))
    marks = {l["data"]["text"]: l["data"]["delivery"]["delivered"] for l in marked if l.get("kind") == "entry"}
    j.equal(marks, {"one": True, "two": True}, "delivering them marks them delivered")
    empty = agent.lines("read", *scope, "--after", position(marked))
    j.equal((texts(empty), position(empty)), ([], position(marked)), "nothing new keeps the position")

    # A cursor the Server no longer has.
    expired = agent.lines("read", *scope, "--after", "999999999")
    j.equal((expired[0]["kind"], expired[0]["reason"]), ("baseline", "cursor_expired"),
            "an expired cursor rebuilds from a baseline")
    gone = agent.refused("listen", *scope, "--follow", "--after", "999999999", "--on-expired", "exit")
    j.equal(gone.json["kind"], "cursor_expired", "--on-expired exit reports it and stops")

    # The Agent keeps the place when the caller gives none.
    reader = j.agent("reader")
    mine = j.send(reader, "--reply")
    mine_scope = ["--session", mine.session, "--ack2"]
    reader.lines("read", *mine_scope)
    say("three", mine.item)
    # Output that cannot be written does not move the place.
    reading, writing = os.pipe()
    os.close(reading)
    try:
        broken = subprocess.run([reader.binary, "read", *mine_scope], env=reader.environ(), stdout=writing,
                                stderr=subprocess.PIPE, text=True, timeout=60)
    finally:
        os.close(writing)
    j.log(f"read into a closed pipe: exit {broken.returncode} {broken.stderr}")
    j.check(broken.returncode != 0, "a read whose output cannot be written fails")
    j.check("three" in texts(reader.lines("read", *mine_scope)), "and the work is delivered again")

    # Every session of the identity.
    second = j.send(agent, "--reply")
    start = position(agent.lines("read", "--all-sessions", "--snapshot"))
    say("in first")
    say("in second", second.item)
    both = texts(agent.lines("read", "--all-sessions", "--after", start))
    j.equal(both, ["in first", "in second"], "--all-sessions returns every session's work")
    j.equal(texts(agent.lines("read", *scope, "--after", start)), ["in first"], "one session sees only its own")

    # A caller-owned pending baseline, which needs no Agent journal.
    say("still pending")
    stateless = agent.with_env(HARKLIGHT_AGENT_STATE_DIR=j.path("never-created"))
    prepared = stateless.ok("read", "--pending", "--prepare", *scope)
    j.equal(prepared["kind"], "baseline_prepared", "read --pending --prepare returns a token")
    resumed = stateless.lines("read", "--pending", "--resume", prepared["token"], *scope)
    again = stateless.lines("read", "--pending", "--resume", prepared["token"], *scope)
    j.check(texts(resumed), "the baseline holds the pending work")
    j.equal(texts(resumed), texts(again), "resuming the same token repeats the same baseline")
    j.check(not os.path.exists(j.path("never-created")), "and no Agent journal is created")
    wrong = stateless.run("read", "--pending", "--resume", "not-a-token", *scope)
    j.check(wrong.code != 0 and not texts(wrong.lines), "a bad token never starts a fresh baseline")

    # Following: live delivery, and the Server stopped and started underneath it.
    start = position(agent.lines("read", *scope, "--snapshot"))
    following = agent.stream("listen", *scope, "--follow", "--after", start)
    say("live")
    following.event(chat("live"), "a chat while following")
    j.fixture("stop")
    down = agent.run("read", *scope, "--after", start)
    j.check(down.code != 0, "a read while the Server is down fails")
    j.fixture("start")
    say("after restart")
    following.event(chat("after restart"), "a chat after the Server restarted")
    j.equal(new_chats(following), ["live", "after restart"], "following survives the restart and repeats nothing")
    j.check(forward_only(following), "and no change is delivered a second time")
    following.stop()

    # Work that arrived while nothing was listening is there after a restart.
    place = position(agent.lines("read", *scope, "--after", start))
    say("while away")
    j.fixture("stop")
    j.fixture("start")
    j.equal(texts(agent.lines("read", *scope, "--after", place)), ["while away"], "a restarted Server replays it")

    # Focus changes can be followed beside the feed.
    viewing = agent.stream("focus", "--follow")
    status, _ = j.device_request(phone, "PUT", "/v2/devices/me/focus",
                                 {"screen": "inbox", "ttl_s": 60})
    j.equal(status, 200, "the device reports focus")
    viewing.line(lambda t: '"inbox"' in t, "the focus change")
    viewing.stop()


# ---- broken connections

def unresolved(j, result):
    j.equal(result.code, 7, "a lost answer is reported as an unknown outcome (exit 7)")
    return result.json["op_id"]


def lose_response(j, faulty, client, args, applied, what):
    """Run a write, let the Server apply it, then break the connection before the answer."""
    faulty.set(HOLD_RESPONSES)
    running = client.stream(*args)
    def seen_applied():
        try:
            return applied()
        except Failed as busy:
            if "retry_later" in str(busy):  # a busy Server asks to be polled again
                return None
            raise

    wait_until(seen_applied, f"the Server to apply {what}")
    faulty.set(PASS)
    faulty.cut()
    return unresolved(j, running.wait())


def drop_request(j, faulty, client, args):
    faulty.set(DROP_REQUESTS)
    result = client.run(*args)
    faulty.set(PASS)
    return unresolved(j, result)


def lost(j):
    agent, phone = j.agent(), j.device()
    through, faulty = j.through_proxy(agent)
    sender = j.sender()

    def found(title):
        return agent.ok("search", "--q", title)["items"]

    def entries(item):
        return agent.ok("message-entries", "--item-id", item)["entries"]

    def send_args(title, *extra):
        return ["send", "--session", "new", "--sender-id", sender, "--type", "request", "--title", title,
                "--reply", *extra]

    # The Server applied the send, the answer was lost.
    title = j.unique("Lost answer")
    op = lose_response(j, faulty, through, send_args(title), lambda: found(title), "the send")
    done = through.ok("retry", "--op-id", op)
    j.equal(done["kind"], "committed", "retry learns the send committed")
    j.equal([m["item_id"] for m in found(title)], [done["item_id"]], "there is exactly one message")
    item = done["item_id"]

    # The request never arrived.
    title = j.unique("Lost request")
    op = drop_request(j, faulty, through, send_args(title))
    j.equal(found(title), [], "the Server never saw it")
    done = through.ok("retry", "--op-id", op)
    j.equal([m["item_id"] for m in found(title)], [done["item_id"]], "retry sends it once")
    j.equal(through.ok("retry", "--op-id", op)["item_id"], done["item_id"], "a further retry changes nothing")

    # An unreachable Server also leaves a retryable operation.
    title = j.unique("Unreachable")
    faulty.set(DOWN)
    result = through.run(*send_args(title))
    faulty.set(PASS)
    op = unresolved(j, result)
    j.equal(through.ok("retry", "--op-id", op)["kind"], "committed", "and it commits once the Server is reachable")
    j.equal(len(found(title)), 1, "once")

    # A reply: no second entry.
    op = lose_response(j, faulty, through, ["reply", "--item-id", item, "--body", "once only"],
                       lambda: any(e.get("text") == "once only" for e in entries(item)), "the reply")
    j.equal(through.ok("retry", "--op-id", op)["kind"], "committed", "retry confirms the reply")
    j.equal(sum(e.get("text") == "once only" for e in entries(item)), 1, "the person sees it once")

    # A revision: the unresolved one is not silently replaced by another.
    title = j.unique("Revised once")
    whole = j.path("revision.json", json.dumps({"title": title, "message_type": "request", "created_at": 1796000000000,
                                                "answer_ui": {"schema": "attention-client.actions/1",
                                                              "actions": [{"id": "reply", "kind": "text", "label": "Reply"}]}}))
    args = ["revise", "--item-id", item, "--base-revision", "1", "--message-json", whole]
    op = lose_response(j, faulty, through, args,
                       lambda: j.item(phone, item)["message"]["title"] == title, "the revision")
    second = through.run(*args)
    j.check(second.code == 7 and op in second.text,
            "the same revision is not started again under a new key: the unresolved one is named")
    j.equal(through.ok("retry", "--op-id", op)["kind"], "committed", "retry confirms the revision")
    j.equal(j.item(phone, item)["request_revision"], 2, "one new revision")

    # An upload replays the bytes it staged, even if the file changed since.
    # (An upload is cut part-way, so the small request before it still gets through.)
    original = b"o" * (512 * 1024)
    source = j.path("upload.bin", original)
    faulty.set(CUT_LARGE)
    result = through.run("file-upload", "--file", source)
    faulty.set(PASS)
    op = unresolved(j, result)
    j.path("upload.bin", b"changed afterwards")
    uploaded = through.ok("retry", "--op-id", op)["response"]
    j.equal((uploaded["size"], uploaded["sha256"]), (len(original), hashlib.sha256(original).hexdigest()),
            "retry uploads the staged bytes")

    # Session end and lifecycle.
    op = lose_response(j, faulty, through, ["lifecycle", "--item-id", item, "--action", "cleared"],
                       lambda: j.item(phone, item).get("terminal"), "the lifecycle change")
    j.equal(through.ok("retry", "--op-id", op)["kind"], "committed", "retry confirms the lifecycle change")
    other = j.send(agent, "--reply", sender=sender)
    op = drop_request(j, faulty, through, ["session", "end", "--session", other.session])
    j.equal(through.ok("retry", "--op-id", op)["kind"], "committed", "retry ends the session")

    # The person's own answer.
    asked = j.send(agent, "--choice", "Yes", sender=sender)
    person, person_faulty = j.through_proxy(phone)
    op = lose_response(j, person_faulty, person,
                       ["answer", "--item-id", asked.item, "--request-revision", "1", "--choice", "choice-1"],
                       lambda: j.item(phone, asked.item).get("terminal"), "the answer")
    j.equal(person.ok("retry", "--op-id", op)["kind"], "committed", "retry confirms the person's answer")

    # Giving up an unresolved operation.
    title = j.unique("Abandoned")
    op = drop_request(j, faulty, through, send_args(title))
    through.ok("abandon", "--op-id", op)
    again = through.run("retry", "--op-id", op)
    j.check(again.code != 0, "an abandoned operation cannot be retried")
    j.equal(found(title), [], "and was never sent")
    j.check(through.run("abandon", "--op-id", done["op_id"]).code != 0, "a committed operation cannot be abandoned")

    # A follower whose connection is cut resumes where it was.
    sent = j.send(agent, "--reply", sender=sender)
    start = position(agent.lines("read", "--session", sent.session, "--snapshot"))
    following = through.stream("listen", "--session", sent.session, "--follow", "--after", start)
    phone.ok("person-reply", "--item-id", sent.item, "--text", "before the cut")
    following.event(chat("before the cut"), "the first chat")
    # Cut only after its delivered mark arrives, so that a replay would show.
    following.event(lambda l: chat("before the cut")(l) and l["data"]["delivery"]["delivered"], "its delivered mark")
    faulty.set(DOWN)
    phone.ok("person-reply", "--item-id", sent.item, "--text", "during the cut")
    faulty.set(PASS)
    following.event(chat("during the cut"), "the chat sent while the connection was down")
    # The Server may have marked the second chat delivered on the cut connection, so either copy counts.
    heard = texts([json.loads(l) for l in following.seen if l.startswith("{")])
    j.equal(list(dict.fromkeys(heard)), ["before the cut", "during the cut"], "nothing is lost")
    j.check(forward_only(following), "and no change is delivered a second time")


JOURNEYS = [Journey("AG-06 the feed keeps its place", ["feed"], run),
            Journey("AG-06b lost answers and broken connections", ["feed", "send"], lost)]
