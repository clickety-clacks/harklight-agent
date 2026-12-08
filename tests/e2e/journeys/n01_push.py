"""N-01 A push reaches the phone's address.

The Server sends through its push relay setting to a sink that stands in for the
relay and Apple. What Apple's payload looks like is the relay's part and is not
covered here.
"""
import json

from harness import wait_until
from push_sink import Sink

from . import Journey



def run(j):
    j.stands_in.append("apns")
    sink = Sink()
    j.proxies.append(sink)  # closed with the journey
    cases = ["blocker", "ringing", "quiet", "urgent", "chatting", "settled", "removed", "marker"]
    name = j.extra_server("push", "--env", f"ATTENTION_SERVER_PUSH_RELAY_URL={sink.url}", people=",".join(cases))

    # A newly registered phone is at once pushed whatever its person already has,
    # and later pushes are gathered for some minutes. So each case is a person of
    # its own, and what its phone hears first is what the case caused.
    class Case:
        def __init__(self, label):
            self.agent = j.agent(f"{label}-agent", server=name, person=label)
            self.phone = j.device(f"{label}-phone", server=name, person=label)
            self.token = f"{cases.index(label) + 1:064x}"

        def register(self):
            status, _ = j.device_request(self.phone, "PUT", "/v2/devices/me/push",
                                         {"token": self.token, "environment": "sandbox", "revision": 1}, server=name)
            j.equal(status, 200, "a phone registers its push address")

        def heard(self, count, what):
            pushes = wait_until(lambda: sink.to(self.token)[:count] if len(sink.to(self.token)) >= count else None, what)
            j.log(f"{what}: {json.dumps(pushes)}")
            return [(p["environment"], p["kind"], p.get("sound"), p.get("interruption_level"), p.get("badge"))
                    for p in pushes]

    def ringing(badge):
        return ("sandbox", "alert", "default", None, badge)

    case = {label: Case(label) for label in cases}
    titles = []

    def send(label, *args, kind="request"):
        sent = j.send(case[label].agent, *args, kind=kind)
        titles.append(sent.title)
        return sent

    case["ringing"].register()
    send("ringing", "--reply")
    j.equal(case["ringing"].heard(1, "the push for a request"), [ringing(1)],
            "a request rings the registered address, with the count of what is waiting")

    case["quiet"].register()
    send("quiet", kind="fyi")
    j.equal(case["quiet"].heard(1, "the push for an ordinary FYI"), [("sandbox", "alert", None, "passive", 1)],
            "an ordinary FYI arrives without a sound")

    case["urgent"].register()
    send("urgent", "--importance", "high", kind="fyi")
    j.equal(case["urgent"].heard(1, "the push for an important FYI"), [ringing(1)], "an important FYI rings")

    # The Server sends one push at a time. Holding one keeps it still while the
    # next two cases are set up, so each is pushed from a settled state.
    case["blocker"].register()
    release = sink.hold(case["blocker"].token)
    send("blocker", "--reply")
    case["blocker"].heard(1, "the push that is held")
    case["chatting"].register()
    chatted = send("chatting", "--reply")
    case["chatting"].agent.ok("reply", "--item-id", chatted.item, "--body", "are you there")
    answered = send("settled", "--reply")
    case["settled"].register()
    case["settled"].phone.ok("answer", "--item-id", answered.item, "--request-revision", "1", "--comment", "yes")
    release.set()
    j.equal(case["chatting"].heard(2, "the pushes for a request and then the agent's chat"), [ringing(1), ringing(1)],
            "the agent's chat rings, after the request it belongs to")
    j.equal(case["settled"].heard(1, "the push after a request is answered"),
            [("sandbox", "background", None, None, 0)], "answering elsewhere updates the count without ringing")

    everything = json.dumps(sink.pushes)
    j.check(not any(text in everything for text in [*titles, "are you there"]), "no push carries a title or message text")

    # A removed address hears nothing more: a later push to another phone arrives first.
    case["removed"].register()
    status, _ = j.device_request(case["removed"].phone, "DELETE", "/v2/devices/me/push", server=name)
    j.equal(status, 200, "a phone removes its push address")
    send("removed", "--reply")
    case["marker"].register()
    send("marker", "--reply")
    case["marker"].heard(1, "a later push to another phone")
    j.equal(sink.to(case["removed"].token), [], "nothing is sent to a removed address")


JOURNEYS = [Journey("N-01 a push reaches the phone's address", ["push"], run)]
