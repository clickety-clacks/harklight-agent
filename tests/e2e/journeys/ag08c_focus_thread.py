"""AG-08c shows the thread that contains a message from the CLI and local MCP."""
import uuid

from . import Journey
from .ag10_mcp import Session


THREAD_SHOW_VERSION = "2026-12-23"


def run(j):
    bare = j.client()
    for args in (("--url", "https://example.com/"), ("--chat",)):
        conflict = bare.refused("show", "--item-id", "item", "--thread", *args)
        j.check("cannot be used with" in conflict.err,
                f"the CLI rejects --thread with {args[0]} before connecting")

    agent, phone = j.agent(), j.device()
    sender = j.sender()
    # A thread the agent names: the Server shows a thread it assigned only
    # once a second message joins it (checked at the end).
    sent = j.send(agent, "--reply", "--thread", str(uuid.uuid4()), sender=sender)
    status, me = j.device_request(phone, "GET", "/v2/me")
    j.equal(status, 200, "the device can read the Server's API versions")
    if me.get("api", {}).get("newest", "") < THREAD_SHOW_VERSION:
        refused = agent.refused("show", "--item-id", sent.item, "--thread")
        j.equal(refused.json["kind"], "refused", "an earlier Server refuses the thread show")
        return

    old = {"Harklight-Api-Version": "2026-12-13"}
    new = {"Harklight-Api-Version": THREAD_SHOW_VERSION}
    focus = {"screen": "inbox", "ttl_s": 120}
    status, _ = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, new)
    j.equal(status, 200, "the device reports focus")
    device = next(client for client in agent.ok("focus")["clients"]
                  if client["device_name"] == f"e2e {phone.identity_name}")

    shown = agent.ok("show", "--item-id", sent.item, "--thread", "--device-id", device["device_id"])
    j.equal(shown["kind"], "committed", "show --thread is accepted")
    status, report = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, new)
    j.equal(((report.get("show") or {}).get("target"), (report.get("show") or {}).get("item_id")),
            ("thread", sent.item), "a current client receives the thread show for the item")

    agent.ok("show", "--item-id", sent.item, "--thread", "--device-id", device["device_id"])
    status, report = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, old)
    j.equal(((report.get("show") or {}).get("target"), (report.get("show") or {}).get("item_id")),
            ("message", sent.item), "an older client receives the same show as the message")

    mcp = Session(j, agent, "show-thread")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    tools = mcp.request("tools/list")["result"]["tools"]
    show = next(tool for tool in tools if tool["name"] == "show")
    j.equal(show["inputSchema"]["properties"]["thread"]["type"], "boolean",
            "local MCP advertises the thread input")
    mcp.ok("show", item_id=sent.item, thread=True, device_id=device["device_id"])
    status, report = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, new)
    j.equal((report.get("show") or {}).get("target"), "thread", "the MCP show targets the thread")

    lone = j.send(agent, "--reply", sender=sender)
    if lone.message.get("thread"):
        agent.ok("show", "--item-id", lone.item, "--thread", "--device-id", device["device_id"])
        status, report = j.device_request(phone, "PUT", "/v2/devices/me/focus", focus, new)
        j.equal(((report.get("show") or {}).get("target"), (report.get("show") or {}).get("item_id")),
                ("message", lone.item), "a thread show for a message alone in its assigned thread shows the message")


JOURNEYS = [Journey("AG-08c Focus thread shows", ["focus-priority", "mcp"], run)]
