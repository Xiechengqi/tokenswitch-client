"""Offline cases for share-market-golden-path.py --moderation-feedback.

Use --token-market to exercise two independent Responses pools and wallet
holds. All users, settings, balances and upstream results are disposable.
"""
import json
import sqlite3
import time
import uuid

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


def late_failure(handler, doc):
    check(doc["stream"], "expected a streaming request")
    handler.send_response(200)
    handler.send_header("Content-Type", "text/event-stream")
    handler.send_header("Connection", "close")
    handler.end_headers()
    for event in [
        {"type": "response.created", "response": {"id": "resp_fixture", "status": "in_progress"}},
        {"type": "response.output_text.delta", "delta": "fixture-ok", "output_index": 0, "content_index": 0},
        {"type": "response.failed", "response": {"status": "failed", "error": HARD}},
    ]:
        handler.wfile.write(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode())
        handler.wfile.flush()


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


def verify_market(http, db, users, fixture, evidence, client_http, client_token,
                  key, normal, supply, edit, settled):
    from token_market_scenario import add_second_pool, wait_for

    review = Review(http, users)
    host = "token." + review.root
    secondary, domain = add_second_pool(client_http, client_token, db, fixture)
    wait_for(lambda: http.post("/v1/responses", normal, host=domain + "." + review.root,
                               token=users["seller"]["apiToken"], ok=(200, 404, 503))[0],
             lambda status: status == 200, "second Share tunnel")
    second = wait_for(lambda: next((r for r in supply() if r["shareId"] == secondary), {}),
                      lambda r: r.get("reason") == "eligible", "second eligible Share")
    edit(second, use_defaults=True)
    wait_for(lambda: http.get("/v1/token-market/models", host=review.root)[1]["models"][0]["available"],
             lambda available: available == 2, "independent capacity pools")
    review.enable()
    evidence.step("two_eligible_pools")

    def reject(n, local=False, stream=False):
        fixture.override_response = late_failure if stream else hard
        headers = {"Idempotency-Key": str(uuid.uuid4()), "session_id": "stream-session" if stream else SESSION}
        before = len(fixture.requests)
        turn = dict(normal, stream=stream)
        _, body, h = http.post("/v1/responses", turn, host=host, token=key, headers=headers,
                               ok=(200 if stream else 400,))
        h = {k.lower(): v for k, v in h.items()}
        check("x-tokenswitch-internal-policy" not in h and PRIVATE not in json.dumps(body), "detail leaked")
        oid = h["x-tokenswitch-order-id"]
        if local:
            check("session_cooldown" in json.dumps(body) and int(h["retry-after"]) > 0, "missing local block")
        if stream:
            check("response.failed" in body["raw"] and "fixture-ok" in body["raw"], "expected late failure")
        result = settled(oid)
        check(result["paidUnits"] == "0" and result["reason"] == "invalid_request", "unexpected settlement")
        if not local:
            row = review.facts(n)[0]
            check(row["requestId"] == oid and row["ingress"] == "market" and row["reason"] == HARD["code"],
                  "market feedback correlation failed")
            if not stream:
                replay = http.post("/v1/responses", turn, host=host, token=key, headers=headers, ok=(202,))[1]
                check(replay["orderId"] == oid, "replayed order diverged")
        check(len(fixture.requests) == before + int(not local), "unexpected fallback or suppression")
        with sqlite3.connect(db) as c:
            holds = c.execute("SELECT count(*),sum(remaining_units) FROM market_wallet_holds WHERE source_id=?",
                              (oid,)).fetchone()
            check(holds == (1, 0), "wallet hold leaked or duplicated")
            attempts = c.execute("SELECT count(*) FROM token_market_attempts WHERE order_id=?", (oid,)).fetchone()
            check(attempts == (1,), "unexpected secondary pool")
            check(not c.execute("SELECT 1 FROM token_market_circuits WHERE failures>0 OR suspects>0 OR until_ms>0")
                  .fetchone(), "policy affected circuit health")
        check(sum(s["reason"] == "ready" for s in supply()) == 2, "lost a supplier")

    for n in range(1, 4):
        reject(n)
    reject(3, local=True)
    review.facts(3)
    evidence.step("no_replay_no_charge_no_leaked_holds")
    reject(4, stream=True)
    review.personal()
    fixture.override_response = None
    check(http.post("/v1/responses", normal, host=host, token=key)[1]["status"] == "completed",
          "normal order failed")
    evidence.step("late_failure_after_output_and_independent_order")
