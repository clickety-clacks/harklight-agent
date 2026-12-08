"""AG-08 Focus, Show and priority."""
from . import Journey


def run(j):
    agent, phone = j.agent(), j.device()
    sender = j.sender()

    normal = j.send(agent, "--reply", sender=sender)
    high = j.send(agent, "--reply", "--importance", "high", sender=sender)
    low = j.send(agent, "--reply", "--importance", "low", sender=sender)
    level = {name: j.item(phone, sent.item)["rank"]["level"] for name, sent in
             (("normal", normal), ("high", high), ("low", low))}
    j.equal(level, {"normal": "normal", "high": "high", "low": "low"}, "the importance estimate sets the level")

    alarm = j.send(agent, "--reply", "--importance", "alarm", sender=sender)
    j.equal(j.item(phone, alarm.item)["message"].get("alarm"), True, "alarm marks the message")
    agent.ok("revise", "--item-id", alarm.item, "--base-revision", "1", "--title", alarm.title, "--clear-alarm")
    j.check(not j.item(phone, alarm.item)["message"].get("alarm"), "--clear-alarm removes the marker")

    # Focus: what the person's device reports, the agent can read.
    status, _ = j.device_request(phone, "PUT", "/v2/devices/me/focus",
                                 {"screen": "message", "item_id": high.item, "ttl_s": 120})
    j.equal(status, 200, "the device reports focus")
    clients = agent.ok("focus")["clients"]
    mine = [c for c in clients if c.get("item_id") == high.item]
    j.equal([c["screen"] for c in mine], ["message"], "focus shows what the person is looking at")

    # Show asks that device to open a message.
    shown = agent.ok("show", "--item-id", normal.item, "--device-id", mine[0]["device_id"])
    j.equal(shown["kind"], "committed", "show is accepted for a focused device")
    status, report = j.device_request(phone, "PUT", "/v2/devices/me/focus",
                                      {"screen": "inbox", "ttl_s": 120})
    j.equal((report.get("show") or {}).get("item_id"), normal.item, "the device receives the Show")
    chat = agent.ok("show", "--item-id", normal.item, "--chat", "--device-id", mine[0]["device_id"])
    j.equal(chat["kind"], "committed", "show --chat is accepted")
    status, report = j.device_request(phone, "PUT", "/v2/devices/me/focus", {"screen": "inbox", "ttl_s": 120})
    j.equal((report.get("show") or {}).get("target"), "chat", "and targets the chat")

    unknown = agent.refused("advisory-ack", "--item-id", normal.item, "--advisory-id", "no-such-advisory")
    j.check(unknown.json["error"], "acknowledging an advisory that was never sent is refused")

    bounce(j)


def bounce(j):
    """A message left unopened past its level's interval comes back to the agent as an advisory.

    It runs on its own Server, because it changes that person's priority levels
    to intervals of about a second.
    """
    name = j.extra_server("bounce")
    agent, phone = j.agent("waiting", server=name), j.device("busy", server=name)
    status, got = j.device_request(phone, "GET", "/v2/settings", server=name)
    j.equal(status, 200, "the person reads their priority levels")
    settings, held = got["settings"], j.response_headers["etag"]
    levels = [{**level, "bounce_after_days": 1 / 86400} for level in settings["priority_levels"]]
    status, changed = j.device_request(phone, "PUT", "/v2/settings/priority-levels", {"levels": levels},
                                       headers={"if-match": held}, server=name)
    j.equal(status, 200, "the person shortens the intervals")

    sent = j.send(agent, "--reply")
    line, _ = j.listen_until(agent, lambda l: l["kind"] == "advisory" and l["data"]["item_id"] == sent.item,
                             "the advisory for the unopened message", "--session", sent.session)
    advisory = line["data"]["advisory"]
    j.check(advisory["advisory_type"] in ("unseen_interval_elapsed", "soft_bounce"),
            "the agent is told the message went unopened")
    first = agent.ok("advisory-ack", "--item-id", sent.item, "--advisory-id", advisory["advisory_id"])
    j.equal((first["kind"], first["response"]["delivered"], first["response"]["already_delivered"]),
            ("committed", True, False), "the agent acknowledges it")


JOURNEYS = [Journey("AG-08 focus, Show and priority", ["focus-priority"], run)]
