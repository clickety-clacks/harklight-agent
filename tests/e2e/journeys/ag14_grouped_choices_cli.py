"""AG-14 Grouped questions: several questions in one request, one answer per group."""
import json

from . import Journey
from .ag10_mcp import Session


GROUPS = [
    {"id": "day", "question": "Which day?", "choices": ["Tuesday", "Thursday"]},
    {"id": "place", "question": "Where?",
     "choices": [{"id": "office", "label": "Office"}, {"id": "park", "label": "Park"}]},
]
SPLIT = "grouped_choices_unsupported"
GROUPED_VERSION = "2026-12-11"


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

    # The Server refuses a grouped send while any app device or browser the
    # person used recently declared an API version before grouped questions.
    # Other journeys' apps share the main Server's person, so this runs on its
    # own Server, where the only person device is this one. A device counts once
    # it reads the person feed, declaring its version.
    server = j.extra_server("grouped")
    agent, phone = j.agent(server=server), j.device(server=server)

    def phone_declares(version):
        status, _ = j.device_request(phone, "GET", "/v2/changes",
                                     headers={"Harklight-Api-Version": version}, server=server)
        j.equal(status, 200, f"the person's app reads its feed declaring {version}")

    phone_declares("2026-12-09")
    refused = agent.exits(5, "send", "--session", "new", "--sender-id", j.sender(), "--type", "request",
                          "--title", j.unique("Grouped"), "--choice-groups-json", groups)
    j.equal((refused.json["error"], refused.json["field"], refused.json["reason"]),
            ("unsupported", "answer_ui", SPLIT), "a device that cannot show groups gets the send refused")
    j.check("own request message" in refused.err, "the refusal tells the agent to split its questions")
    mcp = Session(j, j.agent(name="mcp-agent", server=server), "mcp")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    text = mcp.error("send", title=j.unique("Grouped MCP"), type="request", choice_groups=GROUPS)
    j.check(SPLIT in text, "MCP send reports the same refusal")

    # Once the app declares the grouped version, the send goes through. The agent
    # declares it too, so it hears the answer in the grouped form, and the phone's
    # later reads keep declaring it.
    phone_declares(GROUPED_VERSION)
    agent = agent.with_env(HARKLIGHT_API_VERSION=GROUPED_VERSION)
    phone = phone.with_env(HARKLIGHT_API_VERSION=GROUPED_VERSION)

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
                   {"id": "place", "comment": "The library"}]},
        headers={"Harklight-Api-Version": GROUPED_VERSION}, server=server)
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
    read_back = agent.ok("message-get", "--item-id", sent.item)["message"]
    j.equal(read_back["terminal"]["outcome"]["kind"], "groups", "message-get shows the grouped answer")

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
    got = j.item(phone, value["message"]["item_id"])["message"]["answer_ui"]
    j.equal([g["id"] for g in got["groups"]], ["day", "place"], "MCP send delivers the grouped questions")


JOURNEYS = [Journey("AG-14 grouped questions through the CLI and MCP", ["send", "answer", "mcp"], run)]
