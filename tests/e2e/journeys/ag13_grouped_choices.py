"""AG-13 Grouped questions: several questions in one request, one answer per group."""
import json

from . import Journey
from .ag10_mcp import Session


GROUPS = [
    {"id": "day", "question": "Which day?", "choices": ["Tuesday", "Thursday"]},
    {"id": "place", "question": "Where?",
     "choices": [{"id": "office", "label": "Office"}, {"id": "park", "label": "Park"}]},
]
SPLIT = "grouped_choices_unsupported"


def run(j):
    agent, phone = j.agent(), j.device()
    groups = j.path("groups.json", json.dumps(GROUPS).encode())
    supported = agent.ok("capabilities")["features"].get("choice_groups") is True

    if not supported:
        # A Server without grouped questions would store them without checking the
        # person's devices, so the Agent refuses and says to split the questions.
        refused = agent.exits(5, "send", "--session", "new", "--sender-id", j.sender(), "--type", "request",
                                "--title", j.unique("Grouped"), "--choice-groups-json", groups)
        j.equal((refused.json["error"], refused.json["field"], refused.json["reason"]),
                ("unsupported", "answer_ui", SPLIT), "a grouped send to an older Server is refused")
        j.check("own request message" in refused.err, "the refusal tells the agent to split its questions")
        mcp = Session(j, j.agent(name="mcp-agent"), "mcp")
        mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                   "clientInfo": {"name": "e2e", "version": "1"}})
        text = mcp.error("send", title=j.unique("Grouped MCP"), type="request", choice_groups=GROUPS)
        j.check(SPLIT in text, "MCP send reports the same refusal")
        return

    # One request with two groups; Harklight adds Other to each.
    sent = j.send(agent, "--choice-groups-json", groups)
    ui = j.item(phone, sent.item)["message"]["answer_ui"]
    j.equal(ui["schema"], "attention-client.choice-groups/1", "the person receives the grouped screen")
    j.equal([g["question"] for g in ui["groups"]], ["Which day?", "Where?"], "each group keeps its question")
    j.equal([[a["label"] for a in g["actions"]] for g in ui["groups"]],
            [["Tuesday", "Thursday", "Other"], ["Office", "Park", "Other"]], "and Other is added to each group")

    # The person answers every group: a choice with a note, and an Other answer.
    status, _ = j.device_request(phone, "POST", f"/v2/items/{sent.item}/answer", {
        "request_revision": 1,
        "groups": [{"id": "day", "choice": "choice-1", "comment": "Morning"},
                   {"id": "place", "comment": "The library"}]})
    j.equal(status, 200, "the person submits one answer covering every group")

    def answered(line):
        return line["kind"] == "message" and line["data"]["item_id"] == sent.item and \
            line["data"]["terminal"]["state"] == "answered"

    line, _ = j.listen_until(agent, answered, "the grouped answer", "--session", sent.session, "--ack2")
    terminal = line["data"]["terminal"]
    j.equal(terminal["outcome"]["kind"], "groups", "the agent hears one grouped answer")
    j.equal([(g["id"], g["answer"]) for g in terminal["outcome"]["groups"]],
            [("day", {"kind": "choice", "id": "choice-1", "label": "Tuesday", "note": "Morning"}),
             ("place", {"kind": "reply", "text": "The library"})],
            "with one answer per group, in group order")
    j.equal(terminal["answer"], {"day": "Tuesday", "place": "The library"}, "and the raw answer keyed by group")
    status_out = agent.ok("status", "--item-id", sent.item)
    j.equal(status_out["terminal"]["outcome"]["kind"], "groups", "status shows the grouped answer")

    # A revision keeps the groups unless it replaces them.
    agent.ok("revise", "--item-id", (second := j.send(agent, "--choice-groups-json", groups)).item,
             "--base-revision", "1", "--title", second.title + " v2")
    j.equal(j.item(phone, second.item)["message"]["answer_ui"]["schema"], "attention-client.choice-groups/1",
            "revising the title keeps the grouped questions")

    # The same through MCP.
    mcp = Session(j, agent, "mcp")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    value = mcp.ok("send", title=j.unique("Grouped MCP"), type="request", choice_groups=GROUPS)
    got = j.item(phone, value["item_id"])["message"]["answer_ui"]
    j.equal([g["id"] for g in got["groups"]], ["day", "place"], "MCP send delivers the grouped questions")


JOURNEYS = [Journey("AG-13 grouped questions through the CLI and MCP", ["send", "answer", "mcp"], run)]
