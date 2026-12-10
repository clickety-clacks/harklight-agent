"""AG-15 Grouped choices: one request asking several questions, answered per group."""
import time
import uuid

from . import Journey, NotRun, DoesNotApply

SCHEMA = "attention-client.choice-groups/1"
OTHER = {"id": "harklight:other", "label": "Other", "kind": "text"}
# The API version that adds grouped choices. Clients that declare it see the
# groups outcome; a person device that declares an older one blocks grouped sends.
GROUPED = {"harklight-api-version": "2026-12-11"}
OLD = {"harklight-api-version": "2026-12-09"}


def req(j, client, method, path, body=None, headers=None, server="main"):
    """A request from a client that can show grouped choices."""
    return j.device_request(client, method, path, body, {**GROUPED, **(headers or {})}, server=server)


def item_of(j, phone, item, server):
    status, got = req(j, phone, "GET", f"/v2/items/{item}", server=server)
    return got["item"]


def choice(ident, label, value=None):
    return {"id": ident, "label": label, "kind": "value", "value": ident if value is None else value}


def screen(*groups):
    return {"schema": SCHEMA, "groups": [{"id": g, "question": q, "actions": a} for g, q, a in groups]}


def offsite():
    return screen(
        ("day", "Which day?", [choice("tue", "Tuesday"), choice("thu", "Thursday")]),
        ("place", "Where?", [choice("office", "Office", {"site": "office"}), choice("park", "Park", {"site": "park"}),
                             {"id": "elsewhere", "label": "Somewhere else", "kind": "text"}]),
    )


def send(j, agent, answer_ui, title=None, session=None, server="main", headers=None):
    body = {"sender": j.sender(), "session": session or str(uuid.uuid4()), "message": {"title": title or j.unique("Grouped"), "created_at": int(time.time() * 1000),
                                              "message_type": "request", "answer_ui": answer_ui}}
    return req(j, agent, "POST", "/v2/agent/messages", body, headers, server=server)


def answer(j, phone, item, body, server="main"):
    return req(j, phone, "POST", f"/v2/items/{item}/answer", {"request_revision": 1, **body}, server=server)


def run(j):
    # Its own Server: phones of other journeys declare no version and would hold grouped sends back.
    name = j.extra_server("grouped-choices", people="owner")
    agent, phone = j.agent(server=name), j.device(server=name)
    status, me = req(j, phone, "GET", "/v2/me", server=name)
    if not me["features"].get("choice_groups"):
        raise DoesNotApply("this Server does not offer grouped choices")

    def ans(item, body):
        return answer(j, phone, item, body, server=name)

    # The agent sends one request with two groups; Harklight gives each group its Other.
    session = str(uuid.uuid4())
    status, sent = send(j, agent, offsite(), session=session, server=name)
    j.equal(status, 200, "a grouped request is accepted")
    groups = sent["message"]["message"]["answer_ui"]["groups"]
    if groups[0]["actions"][-1] != OTHER:
        raise DoesNotApply("this Server does not offer grouped choices")
    j.equal([a["id"] for a in groups[0]["actions"]], ["tue", "thu", "harklight:other"],
            "a group with only choices gets Harklight's Other last")
    j.equal(groups[1]["actions"][-1], {"id": "elsewhere", "label": "Other", "kind": "text"},
            "a group's own written answer becomes its Other")
    item = sent["message"]["item_id"]

    # The person sees the same groups.
    shown = item_of(j, phone, item, name)
    j.equal(shown["message"]["answer_ui"]["groups"], groups, "the person sees every group with its Other")

    # Each group follows today's Choices and Other rules; refusals are today's.
    for what, bad in (
        ("two written answers in a group with choices",
         screen(("a", "A?", [choice("x", "X"), {"id": "t1", "label": "T1", "kind": "text"},
                             {"id": "t2", "label": "T2", "kind": "text"}]))),
        ("a repeated group id", screen(("a", "A?", [choice("x", "X")]), ("a", "B?", [choice("y", "Y")]))),
        ("a group without a question", screen(("a", "", [choice("x", "X")]))),
        ("a group with no actions", screen(("a", "A?", []))),
        ("no groups", {"schema": SCHEMA, "groups": []}),
    ):
        status, refused = send(j, agent, bad, server=name)
        j.equal((status, refused.get("error")), (400, "invalid_field"), f"{what} is refused, as today's typed refusals are")

    # Every group must be answered, each once, with a choice of its own.
    for what, body, field in (
        ("an answer missing a group", {"groups": [{"id": "day", "choice": "tue"}]}, "groups"),
        ("a group answered twice", {"groups": [{"id": "day", "choice": "tue"}, {"id": "day", "choice": "thu"},
                                               {"id": "place", "choice": "park"}]}, "groups"),
        ("a group that does not exist", {"groups": [{"id": "day", "choice": "tue"}, {"id": "place", "choice": "park"},
                                                    {"id": "time", "choice": "noon"}]}, "groups"),
        ("another group's choice", {"groups": [{"id": "day", "choice": "park"}, {"id": "place", "choice": "park"}]},
         "choice"),
        ("groups beside a top-level choice", {"choice": "tue", "groups": [{"id": "day", "choice": "tue"},
                                                                           {"id": "place", "choice": "park"}]}, "groups"),
        ("a top-level choice", {"choice": "tue"}, "choice"),
    ):
        status, refused = ans(item, body)
        j.equal((status, refused.get("error"), refused.get("field")), (400, "invalid_field", field),
                f"{what} is refused")
    j.check(not item_of(j, phone, item, name).get("terminal"), "and the request is still open")

    # One answer: a choice with a note in one group, the Other answer in the other.
    status, answered = ans(item, {"groups": [
        {"id": "place", "comment": "The library meeting room"},
        {"id": "day", "choice": "tue", "comment": "Morning if possible"},
    ]})
    j.equal(status, 200, "the person answers every group at once")
    expected = {"kind": "groups", "groups": [
        {"id": "day", "answer": {"kind": "choice", "id": "tue", "label": "Tuesday", "note": "Morning if possible"}},
        {"id": "place", "answer": {"kind": "reply", "text": "The library meeting room"}},
    ]}
    j.equal(answered["item"]["terminal"]["answer"], expected, "the person's answer has one outcome per group, in order")
    j.equal(item_of(j, phone, item, name)["terminal"]["answer"], expected, "and reads back the same")

    # The agent hears one answer with every group's answer.
    old_agent = agent.with_env(HARKLIGHT_API_VERSION="2026-12-09")
    line, _ = j.listen_until(old_agent, lambda l: l["kind"] == "message" and l["data"]["item_id"] == item and
                             l["data"].get("terminal"), "the grouped answer", "--session", session, "--ack2")
    terminal = line["data"]["terminal"]
    j.check("outcome" not in terminal,
            "an Agent that declares an older API version hears the answer without the groups outcome")
    j.equal(terminal["answer"], {"day": "tue", "place": "The library meeting room"},
            "the raw answer is keyed by group: the choice's value or the Other text")
    status, read = req(j, agent, "GET", f"/v2/agent/messages/{item}", server=name)
    j.equal((status, read["message"]["terminal"]["outcome"]), (200, expected), "and reading the message agrees")

    status, again = ans(item, {"groups": [{"id": "day", "choice": "thu"}, {"id": "place", "choice": "park"}]})
    j.equal((status, again.get("error")), (409, "already_answered"), "a second answer is refused as today")

    # A choice value can be any JSON value; an empty note is no note.
    status, sent = send(j, agent, offsite(), server=name)
    second = sent["message"]["item_id"]
    status, answered = ans(second, {"groups": [{"id": "day", "choice": "thu", "comment": ""},
                                                            {"id": "place", "choice": "park"}]})
    j.equal(answered["item"]["terminal"]["answer"]["groups"],
            [{"id": "day", "answer": {"kind": "choice", "id": "thu", "label": "Thursday"}},
             {"id": "place", "answer": {"kind": "choice", "id": "park", "label": "Park"}}],
            "choices without notes")
    status, read = req(j, agent, "GET", f"/v2/agent/messages/{second}", server=name)
    j.equal(read["message"]["terminal"]["answer"], {"day": "thu", "place": {"site": "park"}},
            "the agent gets each choice's own value")

    # A client that cannot show groups can still answer in writing, or with no comment.
    status, sent = send(j, agent, offsite(), server=name)
    written = sent["message"]["item_id"]
    status, answered = ans(written, {"comment": "Either works"})
    j.equal((status, answered["item"]["terminal"]["answer"]), (200, {"kind": "reply", "text": "Either works"}),
            "a written answer to the whole request reads as a reply")
    status, sent = send(j, agent, offsite(), server=name)
    status, answered = ans(sent["message"]["item_id"], {})
    j.equal((status, answered["item"]["terminal"]["answer"]), (200, {"kind": "no_comment"}), "and no comment as no comment")

    # One group is a valid grouped request; a written-only group stays an open question.
    status, sent = send(j, agent, screen(("why", "Why?", [{"id": "because", "label": "Because", "kind": "text"}]),
                                         ("ok", "OK?", [choice("yes", "Yes")])), server=name)
    j.equal(status, 200, "a group may be a written question")
    j.equal(sent["message"]["message"]["answer_ui"]["groups"][0]["actions"],
            [{"id": "because", "label": "Because", "kind": "text"}], "and it keeps its own label")
    status, answered = ans(sent["message"]["item_id"], {"groups": [{"id": "why", "comment": "Reasons"},
                                                                               {"id": "ok", "choice": "yes"}]})
    j.equal(answered["item"]["terminal"]["answer"]["groups"][0], {"id": "why", "answer": {"kind": "reply", "text": "Reasons"}},
            "and is answered in writing")

    # The answer survives a restart.
    j.fixture("stop", server=name)
    j.fixture("start", server=name)
    j.equal(item_of(j, phone, item, name)["terminal"]["answer"], expected, "the grouped answer is kept across a restart")


def run_shared(j):
    """A grouped request to several people: each answers every group, and the sender reads each answer."""
    from .ag09_shared_groups import GROUPS, start, theirs
    name, agent, people, devices = start(j, "grouped-shared")
    body = {"sender": j.sender(), "session": str(uuid.uuid4()),
            "recipients": {"kind": "people", "people": [people["alice"], people["bob"]]},
            "answer_policy": {"kind": "everyone"},
            "message": {"title": j.unique("Shared grouped"), "created_at": int(time.time() * 1000),
                        "message_type": "request", "answer_ui": offsite()}}
    status, sent = req(j, agent, "POST", "/v2/agent/messages", body, GROUPS, server=name)
    j.equal(status, 200, "a grouped request goes to several people")
    if sent["message"]["message"]["answer_ui"]["groups"][0]["actions"][-1] != OTHER:
        raise DoesNotApply("this Server does not offer grouped choices")
    item = sent["message"]["item_id"]
    answers = {
        "alice": [{"id": "day", "choice": "tue", "comment": "Early"}, {"id": "place", "choice": "office"}],
        "bob": [{"id": "day", "choice": "thu"}, {"id": "place", "comment": "Anywhere sunny"}],
    }
    for who, groups in answers.items():
        mine = theirs(devices[who], item)
        j.check(mine, f"{who} receives the grouped request")
        status, got = req(j, devices[who], "POST", f"/v2/items/{mine}/answer",
                                       {"request_revision": 1, "groups": groups}, GROUPS, server=name)
        j.equal(status, 200, f"{who} answers every group")
    status, read = req(j, agent, "GET", f"/v2/agent/messages/{item}", None, GROUPS, server=name)
    by_person = {a["person_id"]: a["terminal"] for a in read["message"]["shared"]["answers"]}
    alice, bob = by_person[people["alice"]], by_person[people["bob"]]
    j.equal(alice["outcome"]["groups"],
            [{"id": "day", "answer": {"kind": "choice", "id": "tue", "label": "Tuesday", "note": "Early"}},
             {"id": "place", "answer": {"kind": "choice", "id": "office", "label": "Office"}}],
            "the sender reads alice's answer per group, with her note")
    j.equal(alice["answer"], {"day": "tue", "place": {"site": "office"}}, "beside her raw keyed answer")
    j.equal(bob["outcome"]["groups"][1], {"id": "place", "answer": {"kind": "reply", "text": "Anywhere sunny"}},
            "and bob's Other answer as a reply")


def run_versions(j):
    """One account with an old phone and a new one: grouped sends and revisions are refused while the old phone
    is in use; a person with only new devices gets them, and each client reads the answer in its own version."""
    from .ag09_shared_groups import GROUPS
    name = j.extra_server("grouped-versions", "--env", "ATTENTION_SERVER_SHARED_MESSAGES=1",
                          "--env", "ATTENTION_SERVER_GROUPS=1", people="owner,alice")
    status, me = req(j, j.device("probe", server=name), "GET", "/v2/me", server=name)
    if not me["features"].get("choice_groups"):
        raise DoesNotApply("this Server does not offer grouped choices")
    people = {p: j.server(name)["people"][p]["person_id"] for p in ("owner", "alice")}
    to_owner = j.agent("owner-agent", server=name)
    to_alice = j.agent("alice-agent", server=name, person="alice")
    old_phone, new_phone = j.device("old", server=name), j.device("new", server=name)
    alice_phone = j.device("alice", server=name, person="alice")

    def refused_as_split(result, what):
        status, body = result
        j.equal((status, body.get("error"), body.get("field"), body.get("reason")),
                (400, "unsupported", "answer_ui", "grouped_choices_unsupported"), what)
        j.check("Send each question as its own request message" in body.get("message", ""),
                "and the refusal tells the agent to split its questions")

    def content(answer_ui=None, title=None):
        message = {"title": title or j.unique("Grouped"), "created_at": int(time.time() * 1000),
                   "message_type": "request"}
        return {**message, "answer_ui": answer_ui} if answer_ui else message

    split = {"schema": "attention-client.actions/1", "actions": [choice("tue", "Tuesday"), choice("thu", "Thursday")]}

    def shared_send(agent, to, answer_ui):
        return req(j, agent, "POST", "/v2/agent/messages",
                   {"sender": j.sender(), "session": str(uuid.uuid4()), "recipients": {"kind": "people", "people": [people[p] for p in to]},
                    "message": content(answer_ui)}, GROUPS, server=name)

    def revise(agent, item, message, headers=None):
        return req(j, agent, "PUT", f"/v2/agent/messages/{item}", {"message": message},
                   {"if-match": "1", **(headers or {})}, server=name)

    def inbox_item(phone, sent_item, headers):
        status, inbox = req(j, phone, "GET", "/v2/inbox?limit=100", None, headers, server=name)
        return next(i for i in inbox["items"] if i["message"]["message_id"] == sent_item)

    # Each phone reads the person feed, as the app does; the old one declares no version.
    status, _ = j.device_request(old_phone, "GET", "/v2/changes?after=0", server=name)
    j.equal(status, 200, "a phone that declares no version reads its feed")
    for phone in (new_phone, alice_phone):
        status, _ = req(j, phone, "GET", "/v2/changes?after=0", server=name)
        j.equal(status, 200, "a phone that can show grouped choices reads its feed")

    # The owner has an old phone in use: every grouped send and revision to them is refused.
    refused_as_split(send(j, to_owner, offsite(), server=name),
                     "a grouped request to a person with an old phone in use is refused")
    status, plain = req(j, to_owner, "POST", "/v2/agent/messages",
                        {"sender": j.sender(), "session": str(uuid.uuid4()), "message": content(split)}, server=name)
    j.equal(status, 200, "the same question sent on its own is accepted")
    refused_as_split(send(j, to_owner, offsite(), server=name, headers=OLD),
                     "the agent's own version does not matter, only the person's devices")
    refused_as_split(revise(to_owner, plain["message"]["item_id"], content(offsite())),
                     "a revision that makes a request grouped is refused")
    status, _ = revise(to_owner, plain["message"]["item_id"], content(title=j.unique("Retitled")))
    j.equal(status, 200, "a revision that leaves the answer screen out is not checked")
    refused_as_split(shared_send(to_owner, ("owner", "alice"), offsite()),
                     "a shared grouped request is refused when one recipient has an old phone in use")

    # A person whose devices all show grouped choices gets them, directly and shared.
    status, sent = send(j, to_alice, offsite(), server=name)
    j.equal(status, 200, "a grouped request to a person whose devices can all show it is accepted")
    item = sent["message"]["item_id"]
    status, shared = shared_send(to_alice, ("alice",), offsite())
    j.equal(status, 200, "and a shared one")
    status, pending = shared_send(to_alice, ("alice",), split)
    j.equal(status, 200, "a shared request to revise later is accepted")

    expected = {"kind": "groups", "groups": [
        {"id": "day", "answer": {"kind": "choice", "id": "thu", "label": "Thursday"}},
        {"id": "place", "answer": {"kind": "reply", "text": "By the lake"}}]}
    groups = {"groups": [{"id": "day", "choice": "thu"}, {"id": "place", "comment": "By the lake"}]}
    status, answered = answer(j, alice_phone, item, groups, server=name)
    j.equal((status, answered["item"]["terminal"]["answer"]), (200, expected), "she answers every group")
    mine = inbox_item(alice_phone, shared["message"]["item_id"], GROUPS)["item_id"]
    status, _ = req(j, alice_phone, "POST", f"/v2/items/{mine}/answer", {"request_revision": 1, **groups},
                    GROUPS, server=name)
    j.equal(status, 200, "and the shared one")

    status, read = req(j, to_alice, "GET", f"/v2/agent/messages/{item}", server=name)
    j.equal(read["message"]["terminal"]["outcome"], expected, "the agent reads every group's answer")
    j.equal(read["message"]["terminal"]["answer"], {"day": "thu", "place": "By the lake"}, "and the keyed raw answer")
    status, read = req(j, to_alice, "GET", f"/v2/agent/messages/{shared['message']['item_id']}", None, GROUPS,
                       server=name)
    j.equal(read["message"]["terminal"]["outcome"], expected,
            "and every group of her shared answer (the first answer settles a shared request)")

    # Clients on an older version see each item answered, without the groups outcome.
    status, older = j.device_request(to_alice, "GET", f"/v2/agent/messages/{item}", None, OLD, server=name)
    j.check(older["message"]["terminal"]["state"] == "answered" and "outcome" not in older["message"]["terminal"],
            "an agent on an older version sees it answered, without the groups outcome")
    j.equal(older["message"]["terminal"]["answer"], {"day": "thu", "place": "By the lake"},
            "with the same raw answer")
    status, older = j.device_request(to_alice, "GET", f"/v2/agent/messages/{shared['message']['item_id']}", None,
                                     {**GROUPS, **OLD}, server=name)
    j.check(older["message"]["terminal"]["state"] == "answered" and "outcome" not in older["message"]["terminal"],
            "and her shared answer without it")

    # Once alice's phone falls back to an older version, she holds grouped revisions back too.
    status, old_view = j.device_request(alice_phone, "GET", f"/v2/items/{item}", None, OLD, server=name)
    j.check(old_view["item"]["terminal"]["state"] == "answered" and "answer" not in old_view["item"]["terminal"],
            "a phone on an older version sees the item answered, without the groups outcome")
    refused_as_split(revise(to_alice, pending["message"]["item_id"], content(offsite()), GROUPS),
                     "a shared revision that makes a request grouped is refused once a recipient's phone is old")
    status, _ = revise(to_alice, pending["message"]["item_id"], content(split, j.unique("Retitled")), GROUPS)
    j.equal(status, 200, "a shared revision that is not grouped is not checked")
    status, me_old = j.device_request(alice_phone, "GET", "/v2/me", None, OLD, server=name)
    j.equal(me_old["features"].get("choice_groups"), True, "the feature is advertised in every version")


JOURNEYS = [Journey("AG-15 grouped choices: several questions in one request", ["answer", "send"], run),
            Journey("AG-15b grouped choices on a shared request", ["shared-groups", "answer"], run_shared),
            Journey("AG-15c grouped choices with an old and a new phone on one account", ["send", "answer"],
                    run_versions)]
