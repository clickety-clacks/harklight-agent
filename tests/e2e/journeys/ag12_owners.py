"""AG-12 owner-declared delivery: every reader hears the account, only the owner acks.

A conversation's owner is the sender of the message that started it. A reader
declares the owners it answers for with --owner and may narrow what it hears
with --filter-owner. Rows it does not own are observations: never marked
Delivered, still pending for their owner.
"""
import hashlib
import json
import os
import subprocess

from harness import Failed, wait_until

from . import Journey, NotRun, DoesNotApply


def chat(item, text):
    return lambda l: l.get("kind") == "entry" and l["data"]["item_id"] == item and l["data"].get("text") == text


def answer(item):
    return lambda l: (l.get("kind") == "message" and l["data"]["item_id"] == item
                      and (l["data"].get("terminal") or {}).get("state") == "answered")


def delivered(phone, item, text):
    found = phone.ok("item-get", "--item-id", item, "--entries")["entries"]["entries"]
    entry = next((e for e in found if e.get("text") == text), None)
    if entry is None:
        raise Failed(f"the person does not see {text!r} on {item}")
    return (entry.get("delivery") or {}).get("delivered") is True


def owners(*ids):
    return [arg for each in ids for arg in ("--owner", each)]


def supported(j, agent):
    """Owner declarations need a Server with the account feed (AG-11 runs the previous release)."""
    probe = agent.run("read", "--all-sessions", "--owner", j.sender("probe"))
    if probe.code == 5 and "owner_declaration" in probe.out:
        raise DoesNotApply("the Server has no owner-declared delivery")
    return agent


def follow(agent, *declaration):
    return agent.stream("listen", "--follow", "--all-sessions", "--ack2", *declaration)


def caught_up(*streams):
    """Wait until each follower is past its start-up read, so what is posted next is live work to it."""
    for stream in streams:
        stream.event(lambda l: l.get("kind") == "caught_up", "the follower to catch up")


def earlier(stream, match):
    for text in stream.seen:
        try:
            value = json.loads(text)
            if match(value):
                return value
        except (ValueError, KeyError, TypeError):
            pass
    return None


def not_seen(stream, match):
    return earlier(stream, match) is None


def heard(stream, match, what):
    """A line the stream printed, whether before or after this call; arrival order is not fixed."""
    return earlier(stream, match) or stream.event(match, what)


def shared_connection(j):
    """Two systems on one connection: each hears both, acks only its own."""
    agent, phone = supported(j, j.agent()), j.device()
    a, b = j.sender("system-a"), j.sender("system-b")
    ma = j.send(agent, "--choice", "Yes", "--choice", "No", sender=a)
    mb = j.send(agent, "--choice", "Yes", "--choice", "No", sender=b)

    # Only A is listening. It hears B's work but leaves it pending for B.
    stream_a = follow(agent, *owners(a))
    caught_up(stream_a)
    phone.ok("person-reply", "--item-id", ma.item, "--text", "for a")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "for b")
    phone.ok("answer", "--item-id", mb.item, "--request-revision", "1", "--choice", "choice-1")
    got = heard(stream_a, chat(ma.item, "for a"), "A's own Chat")
    j.equal((got.get("owner"), got.get("owned")), (a, True), "A's stream owns A's Chat")
    other = heard(stream_a, chat(mb.item, "for b"), "B's Chat on A's stream")
    j.equal((other.get("owner"), other.get("owned")), (b, False), "A hears B's Chat as an observation")
    other = heard(stream_a, answer(mb.item), "B's answer on A's stream")
    j.equal(other.get("owned"), False, "A hears B's answer as an observation")
    wait_until(lambda: delivered(phone, ma.item, "for a"), "A's Chat marked delivered")
    j.check(not delivered(phone, mb.item, "for b"), "B's Chat stays undelivered while only A listens")

    # B comes back with a pending read and gets all of its own work.
    rows = agent.lines("read", "--all-sessions", "--ack2", *owners(b))
    mine = [r for r in rows if r.get("owned") is True]
    j.check(any(chat(mb.item, "for b")(r) for r in mine), "B's pending read delivers its Chat")
    j.check(any(answer(mb.item)(r) for r in mine), "B's pending read delivers its answer")
    j.check(not any(chat(ma.item, "for a")(r) and r.get("pending") is not False for r in rows),
            "A's already delivered Chat is not B's pending work")
    j.check(delivered(phone, mb.item, "for b"), "B's read marks its Chat delivered")

    # Both listening: each gets its own answers and Chat and hears the other's.
    stream_b = follow(agent, *owners(b))
    caught_up(stream_b)
    phone.ok("person-reply", "--item-id", ma.item, "--text", "again a")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "again b")
    phone.ok("answer", "--item-id", ma.item, "--request-revision", "1", "--choice", "choice-2")
    for stream, own, other, name in ((stream_a, ma, mb, "A"), (stream_b, mb, ma, "B")):
        own_text = "again a" if own is ma else "again b"
        other_text = "again b" if own is ma else "again a"
        j.equal(heard(stream, chat(own.item, own_text), f"{name}'s Chat").get("owned"), True,
                f"{name} owns its Chat")
        j.equal(heard(stream, chat(other.item, other_text), f"the other Chat on {name}").get("owned"), False,
                f"{name} hears the other system's Chat without owning it")
    j.equal(heard(stream_a, answer(ma.item), "A's answer").get("owned"), True, "A owns its answer")
    j.equal(heard(stream_b, answer(ma.item), "A's answer on B").get("owned"), False, "B hears A's answer")

    # A handoff receipt from the owner marks the Chat acted on.
    rows = phone.ok("item-get", "--item-id", mb.item, "--entries")["entries"]["entries"]
    turn = next(e for e in rows if e.get("text") == "again b")
    agent.ok("receipt", "--item-id", mb.item, "--entry-id", turn["entry_id"])
    wait_until(lambda: next(e for e in phone.ok("item-get", "--item-id", mb.item, "--entries")["entries"]["entries"]
                            if e.get("text") == "again b")["delivery"]["acted"], "B's receipt")


def topology(j):
    """The same owner gets the same results on its own connection or a shared one."""
    shared, own, phone = supported(j, j.agent("shared")), j.agent("own"), j.device()
    x, y = j.sender("x"), j.sender("y")
    on_shared = j.send(shared, "--choice", "Yes", sender=x)
    on_own = j.send(own, "--choice", "Yes", sender=x)
    other = j.send(shared, "--choice", "Yes", sender=y)
    for sent in (on_shared, on_own, other):
        phone.ok("person-reply", "--item-id", sent.item, "--text", "before")

    # X reads on its own connection: both of X's conversations, nothing of Y's.
    rows = own.lines("read", "--all-sessions", "--ack2", *owners(x))
    owned = {r["data"]["item_id"] for r in rows if r.get("owned") is True and r.get("kind") == "entry"}
    j.equal(owned, {on_shared.item, on_own.item}, "X's reader on its own connection gets X's work from both")
    j.check(delivered(phone, on_shared.item, "before") and delivered(phone, on_own.item, "before"),
            "both of X's Chats are delivered")
    j.check(not delivered(phone, other.item, "before"), "Y's Chat is still pending")

    # The same declaration on the shared connection gets the same live results.
    x_shared, x_own = follow(shared, *owners(x)), follow(own, *owners(x))
    caught_up(x_shared, x_own)
    for sent in (on_shared, on_own, other):
        phone.ok("person-reply", "--item-id", sent.item, "--text", "after")
    for stream, where in ((x_shared, "shared"), (x_own, "own")):
        for sent in (on_shared, on_own):
            j.equal(heard(stream, chat(sent.item, "after"), f"X's Chat on the {where} connection").get("owned"),
                    True, f"X owns its Chat heard on the {where} connection")
        j.equal(heard(stream, chat(other.item, "after"), f"Y's Chat on the {where} connection").get("owned"),
                False, f"Y's Chat is an observation on the {where} connection")
    j.check(not delivered(phone, other.item, "after"), "no X reader acks Y's Chat")


def observer(j):
    """A hear-everything reader that owns nothing acks nothing; a filter narrows what is heard."""
    agent, phone = supported(j, j.agent()), j.device()
    a, b = j.sender("a"), j.sender("b")
    ma, mb = j.send(agent, "--choice", "Yes", sender=a), j.send(agent, "--choice", "Yes", sender=b)
    nobody = follow(agent, *owners(j.sender("nobody")))
    only_a = agent.stream("listen", "--follow", "--all-sessions", "--filter-owner", a)
    caught_up(nobody, only_a)
    phone.ok("person-reply", "--item-id", mb.item, "--text", "to b")
    phone.ok("person-reply", "--item-id", ma.item, "--text", "to a")
    for item, text in ((mb.item, "to b"), (ma.item, "to a")):
        j.equal(heard(nobody, chat(item, text), "Chat on the observer").get("owned"), False,
                "the observer hears it without owning it")
    j.equal(heard(only_a, chat(ma.item, "to a"), "A's Chat on the filtered reader").get("owned"), False,
            "a filter-only reader owns nothing")
    j.check(not_seen(only_a, chat(mb.item, "to b")), "the filtered reader does not receive B's Chat")
    j.check(not delivered(phone, ma.item, "to a") and not delivered(phone, mb.item, "to b"),
            "nothing is marked delivered by readers that own nothing")


def declared_list(j):
    """A long declaration of exact ids and a prefix, with a comma in an id."""
    agent, phone = supported(j, j.agent()), j.device()
    exact = j.sender("with,comma")
    prefix = f"app:e2e/pfx-{j.token}-"
    under_prefix, outside = prefix + "one", j.sender("outside")
    sent = {who: j.send(agent, "--choice", "Yes", sender=who) for who in (exact, under_prefix, outside)}
    for each in sent.values():
        phone.ok("person-reply", "--item-id", each.item, "--text", "listed")
    declaration = [f"app:e2e/filler-{j.token}-{n}" for n in range(98)] + [exact, prefix + "*"]
    rows = agent.lines("read", "--all-sessions", "--ack2", *owners(*declaration))
    status = {r["data"]["item_id"]: r.get("owned") for r in rows if r.get("kind") == "entry"}
    j.equal(len(declaration), 100, "the declaration has 100 entries")
    j.equal((status.get(sent[exact].item), status.get(sent[under_prefix].item), status.get(sent[outside].item)),
            (True, True, False), "exact id with a comma and prefix are owned; the rest observed")
    j.check(delivered(phone, sent[exact].item, "listed") and delivered(phone, sent[under_prefix].item, "listed"),
            "owned Chats are delivered")
    j.check(not delivered(phone, sent[outside].item, "listed"), "the observed Chat stays pending")


def late_declaration(j):
    """Rows only observed or filtered out stay pending until a declaring pending read."""
    agent, phone = supported(j, j.agent()), j.device()
    a, b = j.sender("a"), j.sender("b")
    mb = j.send(agent, "--choice", "Yes", sender=b)
    ma = j.send(agent, "--choice", "Yes", sender=a)
    phone.ok("person-reply", "--item-id", mb.item, "--text", "early")
    phone.ok("person-reply", "--item-id", ma.item, "--text", "marker")
    a_reader = follow(agent, *owners(a))
    filtered = agent.stream("listen", "--follow", "--all-sessions", "--ack2", *owners(a), "--filter-owner", a)
    j.equal(heard(a_reader, chat(mb.item, "early"), "B's Chat on A's reader").get("owned"), False,
            "A observes B's Chat")
    heard(filtered, chat(ma.item, "marker"), "A's Chat on the filtered reader")
    j.check(not_seen(filtered, chat(mb.item, "early")), "the filtered reader never receives B's Chat")
    j.check(not delivered(phone, mb.item, "early"), "B's Chat is still pending after being observed")

    prepared = agent.ok("read", "--all-sessions", "--pending", "--prepare", "--ack2", *owners(b))
    j.equal(prepared["kind"], "baseline_prepared", "B prepares a pending read")
    rows = agent.lines("read", "--all-sessions", "--pending", "--resume", prepared["token"], "--ack2", *owners(b))
    got = next((r for r in rows if chat(mb.item, "early")(r)), None)
    j.check(got is not None and got.get("owned") is True and got.get("pending") is not False,
            "the late declaration's pending read serves B's earlier Chat as its own work")
    j.check(delivered(phone, mb.item, "early"), "and acknowledges it")


def one_identity(j):
    """Two systems run concurrently on one identity dir and keep separate checkpoints across a restart."""
    agent, phone = supported(j, j.agent()), j.device()
    a, b = j.sender("a"), j.sender("b")
    ma, mb = j.send(agent, "--choice", "Yes", sender=a), j.send(agent, "--choice", "Yes", sender=b)
    sa, sb = follow(agent, *owners(a)), follow(agent, *owners(b))
    caught_up(sa, sb)
    phone.ok("person-reply", "--item-id", ma.item, "--text", "first a")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "first b")
    j.equal(heard(sa, chat(ma.item, "first a"), "A's first Chat").get("owned"), True, "A gets its Chat")
    j.equal(heard(sb, chat(mb.item, "first b"), "B's first Chat").get("owned"), True, "B gets its Chat")
    heard(sa, chat(mb.item, "first b"), "B's first Chat on A")
    heard(sb, chat(ma.item, "first a"), "A's first Chat on B")
    sa.stop(), sb.stop()
    last = {name: max(json.loads(t)["rev"] for t in st.seen if '"rev"' in t) for name, st in (("a", sa), ("b", sb))}

    phone.ok("person-reply", "--item-id", ma.item, "--text", "while away a")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "while away b")
    sa, sb = follow(agent, *owners(a)), follow(agent, *owners(b))
    j.equal(heard(sa, chat(ma.item, "while away a"), "A's Chat after restart").get("owned"), True,
            "A resumes and gets its new Chat")
    j.equal(heard(sb, chat(mb.item, "while away b"), "B's Chat after restart").get("owned"), True,
            "B resumes and gets its new Chat")
    heard(sa, chat(mb.item, "while away b"), "B's Chat on A after restart")
    heard(sb, chat(ma.item, "while away a"), "A's Chat on B after restart")
    for name, st in (("a", sa), ("b", sb)):
        revs = [json.loads(t) for t in st.seen]
        j.check(not any(v.get("kind") == "baseline" for v in revs),
                f"{name.upper()} resumes from a checkpoint of its own, without a new baseline")
        j.check(min(v["rev"] for v in revs if "rev" in v) >= last[name],
                f"{name.upper()} replays nothing before the last row it printed")
    j.check(delivered(phone, ma.item, "while away a") and delivered(phone, mb.item, "while away b"),
            "both new Chats are delivered")


def upgrade(j):
    """Existing pending and delivered conversations survive a Server upgrade to owner delivery."""
    previous = os.environ.get("HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    old_agent = os.environ.get("HARKLIGHT_E2E_PREVIOUS_AGENT")
    if not previous or not old_agent:
        raise NotRun("needs HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE and HARKLIGHT_E2E_PREVIOUS_AGENT")
    supported(j, j.agent())
    name = j.extra_server("owner-upgrade", package=previous)
    old, phone = j.agent(server=name, binary=old_agent), j.device(server=name)
    a, b = j.sender("a"), j.sender("b")
    ma = j.send(old, "--choice", "Yes", sender=a)
    mb = j.send(old, "--choice", "Yes", sender=b)
    phone.ok("person-reply", "--item-id", ma.item, "--text", "delivered before")
    old.lines("read", "--session", ma.session)
    j.check(delivered(phone, ma.item, "delivered before"), "the old Agent delivers A's Chat before the upgrade")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "pending before")
    phone.ok("answer", "--item-id", mb.item, "--request-revision", "1", "--choice", "choice-1")

    j.fixture("upgrade", "--server-package", j.server()["package_dir"], server=name)
    j.check(delivered(phone, ma.item, "delivered before"), "Delivered survives the upgrade")
    j.check(not delivered(phone, mb.item, "pending before"), "pending work stays pending")

    # The old Agent keeps working unchanged on the upgraded Server.
    mc = j.send(old, "--choice", "Yes", sender=a)
    phone.ok("person-reply", "--item-id", mc.item, "--text", "old agent after")
    rows = old.lines("read", "--session", mc.session)
    j.check(any(chat(mc.item, "old agent after")(r) for r in rows), "the old Agent still reads its session")

    # The new Agent on the same identity declares B and gets B's old pending work.
    new = old.__class__(j, j.suite.agent, old.env, "new")
    rows = new.lines("read", "--all-sessions", "--ack2", *owners(b))
    j.check(any(chat(mb.item, "pending before")(r) and r.get("owned") is True for r in rows),
            "B's pending Chat from before the upgrade is delivered to B")
    j.check(any(answer(mb.item)(r) and r.get("owned") is True for r in rows),
            "B's answer from before the upgrade is delivered to B")
    j.check(delivered(phone, mb.item, "pending before"), "and marked delivered")


def availability(phone, sent):
    return (phone.ok("item-get", "--item-id", sent.item)["item"].get("availability") or {}).get("state")


def listening(j):
    """The listening indicator follows the declared owner, not the connection."""
    first, second, phone = supported(j, j.agent("first")), j.agent("second"), j.device()
    x, y = j.sender("x"), j.sender("y")
    mx, my = j.send(first, "--choice", "Yes", sender=x), j.send(first, "--choice", "Yes", sender=y)
    nobody = follow(first, *owners(j.sender("nobody")))
    nobody.event(lambda l: "kind" in l, "the reader that owns nothing starts")
    x_reader = follow(second, *owners(x))
    x_reader.event(lambda l: "kind" in l, "X's reader starts")
    wait_until(lambda: availability(phone, mx) == "listening",
               "X's conversation shows listening through the other connection")
    j.check(availability(phone, my) != "listening",
            "a reader that owns nothing sets no listening state on its own connection")
    x_reader.stop()
    wait_until(lambda: availability(phone, mx) != "listening", "X's conversation stops listening with its reader")


def rollback(j):
    """A declared reader misses no work across a Server rollback and re-upgrade."""
    previous = os.environ.get("HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    if not previous:
        raise NotRun("needs HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    supported(j, j.agent())
    name = j.extra_server("rollback")
    agent, phone = j.agent(server=name), j.device(server=name)
    a = j.sender("a")
    sent = j.send(agent, "--choice", "Yes", sender=a)
    phone.ok("person-reply", "--item-id", sent.item, "--text", "before rollback")
    rows = agent.lines("read", "--all-sessions", "--ack2", *owners(a))
    j.check(any(chat(sent.item, "before rollback")(r) for r in rows), "the declared reader saves a checkpoint")

    j.fixture("upgrade", "--server-package", previous, server=name)
    rolled_back_to = tuple(int(n) for n in j.server(name)["version"].split("."))
    phone.ok("person-reply", "--item-id", sent.item, "--text", "while rolled back")
    j.fixture("upgrade", "--server-package", j.server()["package_dir"], server=name)

    rows = agent.lines("read", "--all-sessions", "--ack2", *owners(a))
    if rolled_back_to < (0, 2, 49):  # no account log before 0.2.49
        j.check(any(r.get("kind") == "baseline" for r in rows), "the declared reader re-baselines")
    got = next((r for r in rows if chat(sent.item, "while rolled back")(r)), None)
    j.check(got is not None and got.get("owned") is True,
            "the Chat written by the rolled-back Server reaches its owner after the re-upgrade")
    j.check(delivered(phone, sent.item, "while rolled back"), "and is marked delivered")


def shared(j):
    """Shared conversations join the account feed: the sender that started one owns it."""
    from .ag09_shared_groups import start, theirs
    name, agent, people, devices = start(j, "owners")
    supported(j, agent)
    other = j.agent("other", server=name)
    owner = j.sender("shared")
    sent = agent.ok("send", "--session", "new", "--sender-id", owner, "--type", "request",
                    "--title", j.unique("Shared"), "--choice", "Yes", "--person-id", people["alice"])
    devices["alice"].ok("person-reply", "--item-id", theirs(devices["alice"], sent["item_id"]),
                        "--shared", "--text", "shared chat")

    def pending(reader, *declaration):
        prepared = reader.ok("read", "--all-sessions", "--shared", "--pending", "--prepare", "--ack2", *declaration)
        j.check(prepared.get("continuation"), "a shared owner-declared baseline continues into shared activity")
        rows = reader.lines("read", "--all-sessions", "--shared", "--pending", "--resume", prepared["token"],
                            "--ack2", *declaration)
        return next((r for r in rows if r.get("kind") == "entry" and r["data"].get("text") == "shared chat"), None)

    seen = pending(other, *owners(j.sender("nobody")))
    j.check(seen is not None and (seen.get("owner"), seen.get("owned")) == (owner, False),
            "a reader on another connection hears the shared Chat without owning it")
    got = pending(other, *owners(owner))
    j.check(got is not None and got.get("owned") is True,
            "the sender that started the shared conversation owns its Chat on any connection")
    other.ok("receipt", "--item-id", sent["item_id"], "--shared", "--entry-id", got["data"]["entry_id"])


def device_id(client):
    """A connection's id: the SHA-256 of its certificate's public key."""
    pem = os.path.join(client.env["HARKLIGHT_IDENTITY_DIR"], "identity.pem")
    key = subprocess.run(["openssl", "x509", "-in", pem, "-pubkey", "-noout"],
                         capture_output=True, check=True).stdout
    der = subprocess.run(["openssl", "pkey", "-pubin", "-outform", "DER"], input=key,
                         capture_output=True, check=True).stdout
    return hashlib.sha256(der).hexdigest()


def revoked(j):
    """A connection removed while a declared baseline is in progress does not wedge that baseline."""
    first, second, phone = supported(j, j.agent("first")), j.agent("second"), j.device()
    a = j.sender("a")
    gone, kept = j.send(first, "--choice", "Yes", sender=a), j.send(second, "--choice", "Yes", sender=a)
    for sent in (gone, kept):
        phone.ok("person-reply", "--item-id", sent.item, "--text", "waiting")
    prepared = second.ok("read", "--all-sessions", "--pending", "--prepare", "--ack2", *owners(a))

    j.fixture("owner", "revoke-device", "--device", device_id(first))

    rows = second.lines("read", "--all-sessions", "--pending", "--resume", prepared["token"], "--ack2", *owners(a))
    j.equal(rows[-1].get("kind"), "baseline_complete", "the saved baseline still completes")
    own = next((r for r in rows if chat(kept.item, "waiting")(r)), None)
    j.check(own is not None and own.get("owned") is True, "the owner's Chat on a current connection is delivered")
    lost = next((r for r in rows if chat(gone.item, "waiting")(r)), None)
    j.check(lost is None or lost.get("owned") is False, "the removed connection's Chat is not owned")
    j.check(delivered(phone, kept.item, "waiting"), "and marked delivered")


def focus_follower(j):
    """A focus follower beside two systems on one connection acknowledges nothing.

    `focus --follow` reads the change feed only to print focus, so the Chat and
    answers it is served stay pending until their owner reads them.
    """
    agent, phone = supported(j, j.agent()), j.device()
    a, b = j.sender("a"), j.sender("b")
    ma = j.send(agent, "--choice", "Yes", "--choice", "No", sender=a)
    mb = j.send(agent, "--choice", "Yes", "--choice", "No", sender=b)
    # Work waiting before the follower starts: its start-up catch-up must not take it.
    phone.ok("person-reply", "--item-id", ma.item, "--text", "early a")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "early b")
    phone.ok("answer", "--item-id", mb.item, "--request-revision", "1", "--choice", "choice-1")

    focused = agent.stream("focus", "--follow")
    focus = lambda l: l.get("kind") == "focus"
    focused.event(focus, "the focus read")
    focused.event(focus, "the focus feed's first frame")
    observer = follow(agent, *owners(j.sender("nobody")))
    caught_up(observer)

    # Work arriving while it follows.
    phone.ok("person-reply", "--item-id", ma.item, "--text", "live a")
    phone.ok("person-reply", "--item-id", mb.item, "--text", "live b")
    heard(observer, chat(mb.item, "live b"), "the live Chat on another reader")
    status, _ = j.device_request(phone, "PUT", "/v2/devices/me/focus",
                                 {"screen": "message", "item_id": ma.item, "ttl_s": 120})
    j.equal(status, 200, "the device reports focus")
    focused.event(lambda l: focus(l) and ma.item in json.dumps(l), "the focus change on the follower")
    j.check(not_seen(focused, lambda l: l.get("kind") != "focus"), "the focus follower prints only focus")
    j.check(not any(delivered(phone, m.item, text) for m, text in
                    ((ma, "early a"), (mb, "early b"), (ma, "live a"), (mb, "live b"))),
            "no Chat is marked delivered while only the focus follower and an observer read")

    # A reads its own work; B's stays pending.
    rows = agent.lines("read", "--all-sessions", "--ack2", *owners(a))
    mine = {r["data"].get("text") for r in rows if r.get("owned") is True and r.get("kind") == "entry"}
    j.check({"early a", "live a"} <= mine, "A's read delivers both of its Chats")
    j.check(delivered(phone, ma.item, "early a") and delivered(phone, ma.item, "live a"), "A's Chats are delivered")
    j.check(not delivered(phone, mb.item, "early b") and not delivered(phone, mb.item, "live b"),
            "B's Chats stay pending while B is away")

    # B was offline the whole time: its pending read gets all of its work.
    prepared = agent.ok("read", "--all-sessions", "--pending", "--prepare", "--ack2", *owners(b))
    rows = agent.lines("read", "--all-sessions", "--pending", "--resume", prepared["token"], "--ack2", *owners(b))
    mine = [r for r in rows if r.get("owned") is True]
    for text in ("early b", "live b"):
        j.check(any(chat(mb.item, text)(r) for r in mine), f"B's pending read delivers {text!r}")
    j.check(any(answer(mb.item)(r) for r in mine), "B's pending read delivers its answer")
    j.check(delivered(phone, mb.item, "early b") and delivered(phone, mb.item, "live b"),
            "B's read marks its Chats delivered")
    j.check(focused.process.poll() is None, "the focus follower is still running")


JOURNEYS = [
    Journey("AG-12 two systems on one connection", ["feed", "chat"], shared_connection),
    Journey("AG-12b same owner on its own or a shared connection", ["feed"], topology),
    Journey("AG-12c a reader that owns nothing and a filtered reader", ["feed"], observer),
    Journey("AG-12d a 100-entry declaration with a prefix", ["feed"], declared_list),
    Journey("AG-12e late declaration then pending read", ["feed"], late_declaration),
    Journey("AG-12f two systems on one identity dir across a restart", ["feed", "upgrade"], one_identity),
    Journey("AG-12g upgrade with pending and delivered work", ["upgrade"], upgrade),
    Journey("AG-12h listening follows the owner", ["feed"], listening),
    Journey("AG-12i Server rollback and re-upgrade", ["upgrade"], rollback),
    Journey("AG-12j shared conversations on the owner feed", ["feed", "shared-groups"], shared),
    Journey("AG-12k a connection removed during a declared baseline", ["feed"], revoked),
    Journey("AG-12l a focus follower acknowledges nothing", ["feed", "focus-priority"], focus_follower),
]
