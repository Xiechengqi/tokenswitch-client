"""Offline cases for share-market-golden-path.py --moderation-feedback.

All users, settings, balances and upstream results are disposable.
"""
import json
import time

ADMIN = "/v1/admin/request-moderation"
SESSION = "fixture-private-session"
PRIVATE = "fixture-private-error"
HARD = {"code": "cyber_policy", "type": "invalid_request_error"}


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def reply(handler, body, status=200, spoof=False):
    data = json.dumps(body).encode()
    handler.send_response(status)
    if spoof:
        handler.send_header("x-tokenswitch-internal-policy", "cyber_policy")
    handler.send_header("Content-Type", "application/json")
    handler.send_header("Content-Length", str(len(data)))
    handler.end_headers()
    handler.wfile.write(data)


def hard(handler, _):
    reply(handler, {"error": dict(HARD, message=PRIVATE)}, 403)


def spoof(handler, body):
    reply(handler, body, spoof=True)


def filtered(handler, body):
    body["choices"][0]["finish_reason"] = "content_filter"
    reply(handler, body)


def refusal(handler, body):
    body["choices"][0]["message"] = {"role": "assistant", "refusal": PRIVATE, "content": None}
    reply(handler, body)


class Review:
    def __init__(self, http, users):
        self.http = http
        self.root = f"localhost:{http.port}"
        self.admin = dict(token=users["owner"]["accessToken"], host=self.root)
        self.me = dict(token=users["buyer"]["accessToken"], host=self.root)
        self.uid = users["buyer"]["userId"]

    def enable(self, observe=False):
        settings = self.http.get(ADMIN + "/settings", **self.admin)[1]
        body = {k: settings[k] for k in ("guardUrl", "guardModel", "guardScope", "timeoutMs", "concurrency")}
        body.update(expectedRevision=settings["revision"], mode="enforce", forceObserve=observe,
                    guardKeyAction="keep", policySession=True)
        self.http.request("PUT", ADMIN + "/settings", body, **self.admin)

    def facts(self, count):
        # The bounded writer commits after the caller can read the response.
        deadline = time.monotonic() + 6
        while True:
            _, page, headers = self.http.get(ADMIN + "/feedback", **self.admin)
            check(any("no-store" in v for k, v in headers.items() if k.lower() == "cache-control"),
                  "missing feedback cache controls")
            rows = page["items"]
            if len(rows) >= count or time.monotonic() >= deadline:
                break
            time.sleep(0.05)
        check(len(rows) == count, f"expected {count} feedback rows, got {len(rows)}")
        check(all(item["userId"] == self.uid for item in rows), "wrong feedback owner")
        check(not any(s in json.dumps(page) for s in (SESSION, PRIVATE)), "raw context in feedback")
        return rows

    def personal(self):
        data = self.http.get("/v1/me/moderation-events", **self.me)[1]
        check(data["violations30d"] == 0, "provider observation changed public strikes")
        return data["cooldowns"]


def verify_share(http, users, fixture, evidence, host, body):
    review = Review(http, users)

    def invoke(override=None, status=200, session=SESSION, local=False):
        fixture.override_response = override
        before = len(fixture.requests)
        _, _, headers = http.post("/v1/chat/completions", body, token=users["buyer"]["apiToken"],
                                  host=host, headers={"x-session-id": session}, ok=(status,))
        headers = {k.lower(): v for k, v in headers.items()}
        check("x-tokenswitch-internal-policy" not in headers, "leaked internal header")
        check(len(fixture.requests) == before + int(not local), "unexpected upstream count")
        return headers

    review.enable(observe=True)
    http.get(ADMIN + "/feedback", **review.me, ok=(403, 401))
    invoke(spoof)
    review.facts(0)
    for n in range(1, 5):
        invoke(hard, 403)
        check(review.facts(n)[0]["cooldownUntilMs"] is None, "forced observation restricted a session")
    evidence.step("spoof_ignored_and_observation_does_not_block")

    review.enable()
    invoke(filtered)
    check(review.facts(5)[0]["kind"] == "response_content_filtered", "filter not recognized")
    invoke(refusal)
    check(review.facts(6)[0]["kind"] == "model_refusal", "refusal not recognized")
    for n in range(7, 10):
        invoke(hard, 403)
        row = review.facts(n)[0]
        check(row["kind"] == "request_policy_rejected" and row["reason"] == HARD["code"], "wrong reason")
    headers = invoke(status=400, local=True)
    check(int(headers["retry-after"]) > 0 and headers["x-request-id"] == row["requestId"], "wrong pause")
    invoke(session="independent-session")
    review.facts(9)
    evidence.step("only_repeated_explicit_rejections_pause_the_session")

    rid = row["id"]
    check([c["id"] for c in review.personal()] == [rid], "missing or extra restriction")
    path = f"/v1/me/moderation-feedback/{rid}/appeal"
    http.post(path, token=users["seller"]["accessToken"], host=review.root, ok=(404,))
    http.post(path, **review.me)
    check(review.facts(9)[0]["review"] == "appealed", "appeal missing")
    path = ADMIN + f"/feedback/{rid}/review"
    http.post(path, {"expectedVersion": 1, "decision": "dismissed"}, **review.admin, ok=(409,))
    http.post(path, {"expectedVersion": 2, "decision": "dismissed"}, **review.admin)
    invoke(hard, 403)
    check(review.facts(10)[0]["cooldownUntilMs"] is None, "released session immediately re-armed")
    invoke()
    evidence.step("private_appeal_version_check_and_release", upstreamRequests=len(fixture.requests))
