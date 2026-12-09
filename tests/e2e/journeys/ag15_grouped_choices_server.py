"""AG-15 Grouped choices: one request asking several questions, answered per group."""
import time
import uuid

from . import Journey, NotRun, DoesNotApply

SCHEMA = "attention-client.choice-groups/1"
OTHER = {"id": "harklight:other", "label": "Other", "kind": "text"}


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


def send(j, agent, answer_ui, title=None, session=None):
    body = {"sender": j.sender(), "session": session or str(uuid.uuid4()), "message": {"title": title or j.unique("Grouped"), "created_at": int(time.time() * 1000),
                                              "message_type": "request", "answer_ui": answer_ui}}
    return j.device_request(agent, "POST", "/v2/agent/messages", body)


def answer(j, phone, item, body):
    return j.device_request(phone, "POST", f"/v2/items/{item}/answer", {"request_revision": 1, **body})


def run(j):
    agent, phone = j.agent(), j.device()

    # The agent sends one request with two groups; Harklight gives each group its Other.
    session = str(uuid.uuid4())
    status, sent = send(j, agent, offsite(), session=session)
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
    shown = j.item(phone, item)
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
        status, refused = send(j, agent, bad)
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
        status, refused = answer(j, phone, item, body)
        j.equal((status, refused.get("error"), refused.get("field")), (400, "invalid_field", field),
                f"{what} is refused")
    j.check(not j.item(phone, item).get("terminal"), "and the request is still open")

    # One answer: a choice with a note in one group, the Other answer in the other.
    status, answered = answer(j, phone, item, {"groups": [
        {"id": "place", "comment": "The library meeting room"},
        {"id": "day", "choice": "tue", "comment": "Morning if possible"},
    ]})
    j.equal(status, 200, "the person answers every group at once")
    expected = {"kind": "groups", "groups": [
        {"id": "day", "answer": {"kind": "choice", "id": "tue", "label": "Tuesday", "note": "Morning if possible"}},
        {"id": "place", "answer": {"kind": "reply", "text": "The library meeting room"}},
    ]}
    j.equal(answered["item"]["terminal"]["answer"], expected, "the person's answer has one outcome per group, in order")
    j.equal(j.item(phone, item)["terminal"]["answer"], expected, "and reads back the same")

    # The agent hears one answer with every group's answer.
    line, _ = j.listen_until(agent, lambda l: l["kind"] == "message" and l["data"]["item_id"] == item and
                             l["data"].get("terminal"), "the grouped answer", "--session", session, "--ack2")
    terminal = line["data"]["terminal"]
    j.equal(terminal["outcome"], expected, "the agent's outcome has every group's answer and note")
    j.equal(terminal["answer"], {"day": "tue", "place": "The library meeting room"},
            "the raw answer is keyed by group: the choice's value or the Other text")
    status, read = j.device_request(agent, "GET", f"/v2/agent/messages/{item}")
    j.equal((status, read["message"]["terminal"]["outcome"]), (200, expected), "and reading the message agrees")

    status, again = answer(j, phone, item, {"groups": [{"id": "day", "choice": "thu"}, {"id": "place", "choice": "park"}]})
    j.equal((status, again.get("error")), (409, "already_answered"), "a second answer is refused as today")

    # A choice value can be any JSON value; an empty note is no note.
    status, sent = send(j, agent, offsite())
    second = sent["message"]["item_id"]
    status, answered = answer(j, phone, second, {"groups": [{"id": "day", "choice": "thu", "comment": ""},
                                                            {"id": "place", "choice": "park"}]})
    j.equal(answered["item"]["terminal"]["answer"]["groups"],
            [{"id": "day", "answer": {"kind": "choice", "id": "thu", "label": "Thursday"}},
             {"id": "place", "answer": {"kind": "choice", "id": "park", "label": "Park"}}],
            "choices without notes")
    status, read = j.device_request(agent, "GET", f"/v2/agent/messages/{second}")
    j.equal(read["message"]["terminal"]["answer"], {"day": "thu", "place": {"site": "park"}},
            "the agent gets each choice's own value")

    # A client that cannot show groups can still answer in writing, or with no comment.
    status, sent = send(j, agent, offsite())
    written = sent["message"]["item_id"]
    status, answered = answer(j, phone, written, {"comment": "Either works"})
    j.equal((status, answered["item"]["terminal"]["answer"]), (200, {"kind": "reply", "text": "Either works"}),
            "a written answer to the whole request reads as a reply")
    status, sent = send(j, agent, offsite())
    status, answered = answer(j, phone, sent["message"]["item_id"], {})
    j.equal((status, answered["item"]["terminal"]["answer"]), (200, {"kind": "no_comment"}), "and no comment as no comment")

    # One group is a valid grouped request; a written-only group stays an open question.
    status, sent = send(j, agent, screen(("why", "Why?", [{"id": "because", "label": "Because", "kind": "text"}]),
                                         ("ok", "OK?", [choice("yes", "Yes")])))
    j.equal(status, 200, "a group may be a written question")
    j.equal(sent["message"]["message"]["answer_ui"]["groups"][0]["actions"],
            [{"id": "because", "label": "Because", "kind": "text"}], "and it keeps its own label")
    status, answered = answer(j, phone, sent["message"]["item_id"], {"groups": [{"id": "why", "comment": "Reasons"},
                                                                               {"id": "ok", "choice": "yes"}]})
    j.equal(answered["item"]["terminal"]["answer"]["groups"][0], {"id": "why", "answer": {"kind": "reply", "text": "Reasons"}},
            "and is answered in writing")

    # The answer survives a restart.
    j.fixture("stop")
    j.fixture("start")
    j.equal(j.item(phone, item)["terminal"]["answer"], expected, "the grouped answer is kept across a restart")


def run_shared(j):
    """A grouped request to several people: each answers every group, and the sender reads each answer."""
    from .ag09_shared_groups import GROUPS, start, theirs
    name, agent, people, devices = start(j, "grouped")
    body = {"sender": j.sender(), "session": str(uuid.uuid4()),
            "recipients": {"kind": "people", "people": [people["alice"], people["bob"]]},
            "answer_policy": {"kind": "everyone"},
            "message": {"title": j.unique("Shared grouped"), "created_at": int(time.time() * 1000),
                        "message_type": "request", "answer_ui": offsite()}}
    status, sent = j.device_request(agent, "POST", "/v2/agent/messages", body, GROUPS, server=name)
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
        status, got = j.device_request(devices[who], "POST", f"/v2/items/{mine}/answer",
                                       {"request_revision": 1, "groups": groups}, GROUPS, server=name)
        j.equal(status, 200, f"{who} answers every group")
    status, read = j.device_request(agent, "GET", f"/v2/agent/messages/{item}", None, GROUPS, server=name)
    by_person = {a["person_id"]: a["terminal"] for a in read["message"]["shared"]["answers"]}
    alice, bob = by_person[people["alice"]], by_person[people["bob"]]
    j.equal(alice["outcome"]["groups"],
            [{"id": "day", "answer": {"kind": "choice", "id": "tue", "label": "Tuesday", "note": "Early"}},
             {"id": "place", "answer": {"kind": "choice", "id": "office", "label": "Office"}}],
            "the sender reads alice's answer per group, with her note")
    j.equal(alice["answer"], {"day": "tue", "place": {"site": "office"}}, "beside her raw keyed answer")
    j.equal(bob["outcome"]["groups"][1], {"id": "place", "answer": {"kind": "reply", "text": "Anywhere sunny"}},
            "and bob's Other answer as a reply")


JOURNEYS = [Journey("AG-15 grouped choices: several questions in one request", ["answer", "send"], run),
            Journey("AG-15b grouped choices on a shared request", ["shared-groups", "answer"], run_shared)]
