"""Real HTTP/SSH, synthetic users, wallet, tariff rules and Responses supplier.
Run via share-market-golden-path.py --token-market. Never points to production.
"""
import base64
import hashlib
from http.client import HTTPConnection
import json
import os
import socket
import ssl
import secrets
import sqlite3
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODEL = "gpt-6.3-astra"


class ResponsesFixture:
    def __init__(self):
        self.requests = []
        self.override_response = None
        self.tls = None
        self.before_decline = None
        certs = os.environ.get("TOKENSWITCH_TEST_LOOPBACK_TLS")
        if certs:
            if {name for _, name in socket.if_nameindex()} != {"lo"} or socket.gethostbyname("openrouter.ai") != "127.0.0.1":
                raise RuntimeError("multiple suppliers require an isolated loopback network")
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(certs + "/server.crt", certs + "/server.key")
            self.tls = ThreadingHTTPServer(("127.0.0.1", 443), self.handler())
            self.tls.socket = ctx.wrap_socket(self.tls.socket, server_side=True)
        self.wait = threading.Event()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), self.handler())
        self.port = self.server.server_port
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def handler(self):
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                if self.path.split("?", 1)[0] not in ("/v1/models", "/api/v1/models", "/api/models"):
                    self.send_error(404)
                    return
                payload = json.dumps({"object": "list", "data": [{"id": MODEL, "object": "model"}]}).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def do_POST(self):
                doc = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                if self.path not in ("/v1/responses", "/api/v1/responses", "/api/responses"):
                    self.send_error(404)
                    return
                fixture.requests.append((doc, dict(self.headers)))
                if fixture.override_response is not None:
                    fixture.override_response(self, doc)
                    return
                if self.server is fixture.tls and "price-decline" in json.dumps(doc):
                    if fixture.before_decline:
                        fixture.before_decline()
                    payload = b'{"error":{"code":"rejected_before_execution"}}'
                    self.send_response(409)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                denied = ("retry-fixture" in json.dumps(doc)
                          and self.headers.get("Authorization") == "Bearer local-retry")
                if denied or "invalid-fixture" in json.dumps(doc):
                    code = "model_access_denied" if denied else "context_length_exceeded"
                    payload = json.dumps({"error": {"code": code, "message": "private fixture detail"}}).encode()
                    self.send_response(403 if denied else 400)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)
                    return
                response = {
                    "id": "resp_" + uuid.uuid4().hex,
                    "object": "response", "status": "completed", "model": MODEL,
                    "output": [{"type": "message", "role": "assistant",
                                "content": [{"type": "output_text", "text": "fixture-ok"}]}],
                    "usage": {"input_tokens": 10000, "input_tokens_details": {"cached_tokens": 8000},
                              "output_tokens": 1000, "total_tokens": 11000},
                }
                stream = doc.get("stream")
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
                self.send_header("Connection", "close")
                if not stream:
                    payload = json.dumps(response).encode()
                    self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                if not stream:
                    self.wfile.write(payload)
                    return

                def emit(kind, **values):
                    data = json.dumps({"type": kind, **values})
                    self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())
                    self.wfile.flush()

                try:
                    emit("response.created", response={**response, "status": "in_progress", "output": [], "usage": None})
                    emit("response.output_text.delta", delta="fixture-ok", output_index=0, content_index=0)
                    if "wait-fixture" in json.dumps(doc):
                        fixture.wait.wait(15)
                        emit("response.output_text.delta", delta="-tail", output_index=0, content_index=0)
                    if "fail-fixture" in json.dumps(doc):
                        emit("response.failed", response={"status": "failed"})
                        return
                    if "truncate-fixture" in json.dumps(doc):
                        emit("response.incomplete", response={**response, "status": "incomplete",
                             "incomplete_details": {"reason": "max_output_tokens"}})
                        return
                    emit("response.completed", response=response)
                    if "linger-fixture" in json.dumps(doc):
                        # Some suppliers keep the stream open after the final event.
                        time.sleep(9)
                except (BrokenPipeError, ConnectionResetError):
                    pass

        return Handler

    def start(self):
        self.thread.start()
        if self.tls:
            threading.Thread(target=self.tls.serve_forever, daemon=True).start()

    def stop(self):
        self.wait.set()
        self.server.shutdown()
        self.server.server_close()
        if self.tls:
            self.tls.shutdown()
            self.tls.server_close()


def wait_for(read, predicate, label, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = read()
        if predicate(result):
            return result
        time.sleep(0.2)
    raise RuntimeError("Timed out waiting for " + label)


def check(ok, label):
    if not ok:
        raise RuntimeError(label)


def add_second_pool(client_http, client_token, db, fixture):
    secondary = "retry-share"
    binding = dict(app="codex", profileId="codex.custom_http",
                   customBinding={"upstreamProtocol": "open_ai_responses", "authScheme": "bearer"},
                   provider=dict(id="retry-provider", name="Second loopback provider", settingsConfig={
                       "env": {"OPENAI_BASE_URL": f"http://127.0.0.1:{fixture.port}/v1", "OPENAI_MODEL": MODEL},
                       "modelMapping": {"mode": "single", "upstreamModel": MODEL},
                   }),
                   credentialPatches={"/settingsConfig/apiKey": {"action": "replace", "value": "local-retry"}})
    _, provider, _ = client_http.post("/api/providers", binding, token=client_token, ok=(200, 201))
    stored = provider.get("stored", provider)
    pid = stored.get("id") or stored.get("provider", {}).get("id") or "retry-provider"
    client_http.post("/api/shares", dict(id=secondary, app="codex", providerId=pid, providerType="codex",
                     displayName="Retry Share", status="active", enabled=True, autoStart=True,
                     tunnelSubdomain="retryshare", parallelLimit=2), token=client_token, ok=(200, 201))
    client_http.post("/api/shares/"+secondary+"/tunnel/start", {}, token=client_token, ok=(200, 201, 202, 409))
    with sqlite3.connect(db) as c:
        domain = wait_for(lambda: c.execute("SELECT subdomain FROM shares WHERE share_id=?", (secondary,)).fetchone(),
                          bool, "second Share")[0]
    return secondary, domain


class FixtureOwner:
    """Disposable account. Real device signature and password confirmation on Owner operations."""

    def __init__(self):
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
        self.key = Ed25519PrivateKey.generate()
        self.password = secrets.token_urlsafe(32)

    def register(self, conn, user, device, now):
        import ctypes
        import ctypes.util
        from cryptography.hazmat.primitives import serialization

        # Bind the fixture's real password and device during initial user
        # creation. No session, challenge, proof or receipt is pre-approved.
        library = ctypes.util.find_library("argon2")
        check(library, "recovery fixture needs libargon2")
        encode = ctypes.CDLL(library).argon2id_hash_encoded
        encode.argtypes = [ctypes.c_uint32] * 3 + [ctypes.c_void_p, ctypes.c_size_t] * 2 + [
            ctypes.c_size_t, ctypes.c_char_p, ctypes.c_size_t]
        encoded = ctypes.create_string_buffer(256)
        salt = secrets.token_bytes(16)
        password = self.password.encode()
        check(encode(3, 65536, 1, password, len(password), salt, len(salt), 32, encoded, len(encoded)) == 0,
              "fixture password initialization failed")
        conn.execute("INSERT INTO user_password_credentials(user_id,password_hash,updated_at) VALUES(?,?,?)",
                     (user, encoded.value.decode(), now))
        self.device = device
        public = self.key.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
        return base64.b64encode(public).decode()

    def decide(self, http, owner, command, expected=200, path="/v1/admin/token-market/actions"):
        origin = "http://" + owner["host"]

        def submit(target, payload, status, challenge=None):
            method = "PUT" if target.endswith("/settings") else "POST"
            timestamp, nonce = str(int(time.time()*1000)), str(uuid.uuid4())
            raw = json.dumps(payload, separators=(",", ":")).encode()
            canonical = "\n".join(("market-finance-v1", origin, self.device,
                                   hashlib.sha256(owner["token"].encode()).hexdigest(), method, target,
                                   hashlib.sha256(raw).hexdigest(), "", timestamp, nonce))
            headers = {"Origin": origin, "x-router-device": self.device, "x-router-request-time": timestamp,
                       "x-router-request-nonce": nonce,
                       "x-router-request-signature": base64.b64encode(self.key.sign(canonical.encode())).decode()}
            if challenge:
                headers["x-router-stepup"] = challenge
            return http.request(method, target, payload, **owner, headers=headers, timeout=35, ok=(status,))[1]

        challenge = submit(path, command, 428)["details"]["challengeId"]
        answer = submit("/v1/market-wallet/security/confirm",
                        {"challengeId": challenge, "password": self.password}, 200)
        check(answer["stepupId"] == challenge, "financial confirmation mismatch")
        return submit(path, command, expected, challenge)


def verify(http, db, users, share, fixture, evidence, client_http, client_token, *, moderation_only=False, soak_seconds=0,
           recover=None, finance=None, legacy=False, shadow=False, legacy_router=False):
    root = f"localhost:{http.port}"
    host = "token." + root
    seller = dict(host=root, token=users["seller"]["accessToken"], headers={"Origin": "http://" + root})
    buyer = dict(host=root, token=users["buyer"]["accessToken"], headers={"Origin": "http://" + root})
    path = "/v1/token-market/me/supply"
    sid = share["share_id"]
    key = "tm_live_" + secrets.token_hex(32)
    uid = users["buyer"]["userId"]
    with sqlite3.connect(db) as c:
        c.execute("UPDATE token_market_settings SET enabled=1")
        c.execute("INSERT INTO token_market_products VALUES(?,?,1,?,1)", (MODEL, MODEL, '{"codex":null}'))
        c.execute("INSERT INTO token_market_suppliers VALUES('codex',100000)")
        c.execute("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms) "
                  "VALUES('fixture',?,?,'test',?,1,?)",
                  (uid, hashlib.sha256(key.encode()).hexdigest(), key[-6:], int(time.time()*1000)))
    evidence.step("market_fixture_bootstrap", boundary="test tariff, product and dedicated Key")
    normal = {"model": MODEL, "input": "fixture", "stream": False}
    stream = dict(normal, stream=True)

    def supply():
        return http.get(path, **seller)[1]["items"]

    def edit(row, remove=False, use_defaults=False, schedule=None):
        body = dict(configRevision=row["configRevision"], grantRevision=row["grantRevision"],
                    operationId=str(uuid.uuid4()))
        if not remove and not use_defaults:
            body["policy"] = dict(parallelLimit=1, tokenPeriod="lifetime", expiresAt=row["defaultExpiresAt"])
        if schedule:
            body["scheduleEdit"] = schedule
        method = "DELETE" if remove else "PUT"
        return body, http.request(method, path + "/" + row["shareId"], body, **seller)[1]

    def order(oid):
        return http.get("/v1/orders/" + oid, host=host, token=key)[1]

    def settled_by(token, oid):
        return wait_for(lambda: http.get("/v1/orders/" + oid, host=host, token=token)[1],
                        lambda x: x["status"] not in ("active", "awaiting_usage"), "settlement")

    def settled(oid):
        return wait_for(lambda: order(oid), lambda x: x["status"] not in ("active", "awaiting_usage"), "settlement")

    http.get("/v1/models", host=host, token=users["buyer"]["apiToken"], ok=(401,))
    http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
    check(not http.get(path, **buyer)[1]["items"], "non-owner supply leak")
    http.get("/v1/admin/token-market/orders", **buyer, ok=(403,))
    wait_for(lambda: http.post("/v1/responses", normal, host=share["subdomain"]+"."+root,
                               token=users["seller"]["apiToken"], ok=(200, 404, 503))[0],
             lambda status: status == 200, "ordinary Share tunnel")
    if legacy:
        wait_for(supply, lambda rows: any(r.get("reason") == "upgrade_required" for r in rows),
                 "legacy client excluded from market")
        before = len(fixture.requests)
        http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
        check(len(fixture.requests) == before, "legacy client executed a market request")
        evidence.step("legacy_share_ordinary_only")
        return
    owner = dict(host=root, token=users["owner"]["accessToken"])
    admin = "/v1/admin/token-market/"
    strict = http.get(path, **seller)[1].get("admissionVersion") == 1
    supplier = "router_verified" if strict else "codex"
    if strict:
        http.get(admin+"admissions", **buyer, ok=(403,))
        check(http.get(admin+"admissions", **owner)[1]["total"] == 0, "unconsented Share in review")

    def verify_source(share_id, first=False):
        if not strict:
            return
        wait_for(supply, lambda rows: any(r["shareId"]==share_id and r.get("authorized") and
                 r.get("reason") in ("verification_required", "verification_revoked") for r in rows), "manual review pending")
        detail = http.get(admin+"admissions/"+share_id, **owner)[1]
        check(detail["identity"] and detail["profile"] == "codex.custom_http" and not detail["verification"],
              "invalid pending custom source")
        saved = http.get(admin+"settings", **owner)[1]
        decisions = [dict(shareId=share_id, expectedVersion=detail["version"], identity=detail["identity"],
                          models=[MODEL], explanation="Isolated test source", privateNote="owner-private-note",
                          expiresMs=detail["serverNowMs"]+86400000)]
        cfg = dict(operationId=str(uuid.uuid4()), enabled=True, revision=saved["revision"], rightsConfirmed=True,
                   suppliers={supplier: 100000}, products=[dict(model=MODEL,priceKey=MODEL,enabled=True,
                   sources={supplier: None})], verifications=decisions)
        if first:
            http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
            check(http.get(admin+"admissions", **owner)[1]["counts"]["pending"]==1, "custom source not pending")
            http.post(admin+"preview", dict(cfg, verifications=[dict(decisions[0],models=["wrong"])]),**owner,ok=(409,))
            http.post(admin+"preview", dict(cfg, verifications=[dict(decisions[0],explanation="sk-blocked")]),**owner,ok=(400,))
        proposed = http.post(admin+"preview", cfg, **owner)[1]["items"][0]
        cfg["priceStamp"] = proposed["priceStamp"]
        if first:
            check(proposed["impact"]["added"] == 1 and proposed["impact"]["pools"] == 1,
                  "only the reviewed binding should be added")
            finance.decide(http, owner, dict(cfg, priceStamp="stale"), 409, path=admin+"settings")
            pending = http.get(admin+"admissions/"+share_id, **owner)[1]
            check(not pending["history"] and pending["revision"] == saved["revision"],
                  "stale price accepted or partial verification persisted")
        receipt = finance.decide(http,owner,cfg,path=admin+"settings")
        if first and not recover and not shadow and not moderation_only and not soak_seconds:
            check(receipt == finance.decide(http,owner,cfg,path=admin+"settings"),"idempotent approval receipt")
            finance.decide(http,owner,dict(cfg,enabled=False),409,path=admin+"settings")
            reviewed=http.get(admin+"admissions/"+share_id,**owner)[1]
            check(len(reviewed["history"])==1,"duplicate approval")
            revoke=dict(operationId=str(uuid.uuid4()),shareId=share_id,expectedVersion=reviewed["version"])
            finance.decide(http,owner,revoke,path=admin+"verifications/revoke")
            current=http.get(admin+"admissions/"+share_id,**owner)[1]
            check(not current["verification"] and current["identity"]==detail["identity"], "revocation changed consent")
            http.post("/v1/responses", normal, host=host, token=key,ok=(503,))
            http.post(admin+"preview",cfg,**owner,ok=(409,))
            evidence.step("approval_replay_revocation_and_stale_source_rejection")
            return verify_source(share_id)
        check("owner-private-note" not in json.dumps(supply()),"private review evidence leaked")
        check(http.get(admin+"admissions/"+share_id,**owner)[1]["verification"]["models"]==[MODEL],"verification scope")
        evidence.step("verified_one_bound_source")

    initial_reason="verification_required" if strict else "eligible"
    row = wait_for(supply, lambda x: x and x[0]["reason"] == initial_reason, "eligible Share")[0]
    feed = http.get(path, **seller)[1]
    scheduled = feed.get("scheduleVersion") == 1
    schedule = None
    if scheduled:
        schedule_path = path+"/"+sid+"/schedule"
        now_ms = feed["serverNowMs"]
        check(feed["schedules"][sid]["scheduleRevision"] == 0, "unexpected existing schedule")
        future = dict(mode="once", timeZone="Asia/Shanghai", startMs=now_ms+600_000, endMs=now_ms+1_200_000)
        schedule = dict(expectedScheduleRevision=0, plan=future)
        preview = schedule_path+"/preview"
        http.post(preview, dict(plan=future), **buyer, ok=(403,))
        view = http.post(preview, dict(plan=future, expiresAt=future["startMs"]+1000), **seller)[1]
        check(not view["open"] and view["windows"][0]["clipped"], "expiry not reflected in preview")
        view = http.post(preview, dict(plan=future, shareExpiresAtMs=future["startMs"]), **seller)[1]
        check(not view["windows"], "joint Share expiry ignored by calendar preview")
        bad = dict(mode="weekly", timeZone="UTC", rules=[
            dict(days=[7], startMinute=1320, endMinute=480),
            dict(days=[1], startMinute=420, endMinute=500)])
        http.post(preview, dict(plan=bad), **seller, ok=(400,))
        request = dict(operationId=str(uuid.uuid4()), configRevision=row["configRevision"],
                       grantRevision=row["grantRevision"], scheduleEdit=schedule)
        http.request("PUT",path+"/"+sid,dict(request,policy=dict(tokenPeriod="lifetime",expiresAt=now_ms+60_000)),**seller,ok=(400,))
        check(supply()[0]["reason"] == initial_reason, "invalid first schedule granted supply")
    payload, applied = edit(row, schedule=schedule)
    verify_source(sid, first=True)
    if scheduled:
        waiting = wait_for(supply, lambda x: x and x[0]["reason"] == "schedule_waiting", "first scheduled grant")[0]
        check(waiting["authorized"], "outside-hours listing disappeared")
        public = http.get("/v1/token-market/models", host=root)[1]
        check(public["models"][0]["available"] == public["models"][0]["busy"] == 0 and
              "Asia/Shanghai" not in json.dumps(public), "outside-hours public supply")
        check(sid not in http.get(path, **buyer)[1]["schedules"], "private schedule leaked")
        before = len(fixture.requests)
        http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
        with sqlite3.connect(db) as c:
            check(c.execute("SELECT count(*) FROM token_market_orders").fetchone()[0] == 0,
                  "outside-hours request created a paid order")
        check(len(fixture.requests)==before, "outside-hours request reached the upstream")
        http.post("/v1/responses", normal, host=share["subdomain"]+"."+root, token=users["seller"]["apiToken"])
        now_ms=http.get(path, **seller)[1]["serverNowMs"]
        opened=dict(future, startMs=now_ms-1000, endMs=now_ms+1_800_000)
        change = dict(operationId=str(uuid.uuid4()),configRevision=waiting["configRevision"],
                      grantRevision=waiting["grantRevision"],scheduleEdit=dict(expectedScheduleRevision=1,plan=opened))
        http.request("PUT",schedule_path,change,**buyer,ok=(403,))
        receipt = http.request("PUT",schedule_path,change,**seller)[1]
        check(receipt["scheduleRevision"]==2 and http.request("PUT",schedule_path,change,**seller)[1]==receipt,
              "schedule change replay")
        http.request("PUT",schedule_path,dict(change,operationId=str(uuid.uuid4())),**seller,ok=(409,))
        http.request("PUT",schedule_path,dict(change,scheduleEdit=schedule),**seller,ok=(409,))
        http.request("PUT",path+"/"+sid,dict(payload,scheduleEdit=dict(schedule,plan=opened)),**seller,ok=(409,))
        cross_type = {k: v for k,v in change.items() if k != "scheduleEdit"}
        http.request("DELETE", path+"/"+sid, cross_type, **seller, ok=(409,))
        http.request("PUT", path+"/"+sid, dict(cross_type, policy=payload["policy"]), **seller, ok=(409,))
        check(supply()[0]["configRevision"]==waiting["configRevision"], "hours changed grant policy")
        evidence.step("private_schedule_grant_preview_closed_open_replay")
    ready = wait_for(supply, lambda x: x and x[0]["reason"] == "ready", "market grant")[0]
    repeat = http.request("PUT", path + "/" + sid, payload, **seller)[1]
    check(repeat["operationId"] == applied["operationId"], "supply operation replay")
    http.request("PUT", path + "/" + sid, dict(payload, operationId=str(uuid.uuid4())), **seller, ok=(409,))
    http.request("DELETE", path + "/" + sid, {k:v for k,v in payload.items() if k not in ("policy","scheduleEdit")}, **buyer, ok=(403,))
    check(http.get("/v1/token-market/models", host=root)[1]["models"][0]["available"] == 1, "stock projection")
    preview = client_http.post("/web-api/invoke/get_token_market_preview", {"shareId": sid}, token=client_token)[1]
    check(preview.get("email") == "token@localhost" and (legacy_router or preview.get("models") == [MODEL]),
          "bound Client market preview or role "+str(preview.get("admissionReason")))
    if scheduled and "scheduleUrl" in preview:
        check(preview["scheduleUrl"].endswith("/token-market/?view=selling&share="+sid),
              "Client selling hours link did not target the requested Share")
    check(legacy_router or preview.get("prices") == [{"model": MODEL, "supplier": supplier, "priced": True,
                                      "coefficientPpm": 100000}], "seller price preview")
    evidence.step("eligibility_and_grant_replay")
    if legacy_router:
        before = len(fixture.requests)
        headers = {"Idempotency-Key": str(uuid.uuid4())}
        _, _, result = http.post("/v1/responses", normal, host=host, token=key, headers=headers)
        oid = {k.lower(): v for k, v in result.items()}["x-tokenswitch-order-id"]
        check(settled(oid)["paidUnits"] == "51148", "incorrect charge on legacy Router")
        http.post("/v1/responses", normal, host=host, token=key, headers=headers, ok=(202,))
        check(len(fixture.requests) == before+1, "legacy Router replayed generation")
        with sqlite3.connect(db.as_uri()+"?mode=ro", uri=True) as c:
            check(c.execute("SELECT max(version) FROM schema_migrations").fetchone()[0] < 184,
                  "legacy Router check must not use a new Router")
            check(c.execute("SELECT count(*) FROM token_market_verified_orders").fetchone()[0] == 1,
                  "legacy ledger mismatch")
        evidence.step("old_router_new_client_one_verified_sale", upstreamCalls=1, paidUnits=51148)
        return
    if shadow:
        count = 12
        before = len(fixture.requests)
        paid = 0
        for i in range(count):
            _, _, headers = http.post("/v1/responses", normal if i % 2 else stream, host=host, token=key)
            oid = {k.lower(): v for k, v in headers.items()}["x-tokenswitch-order-id"]
            paid += int(settled(oid)["paidUnits"])
            check(paid == (i+1)*511488//10, "unexpected shadow transaction")
        with sqlite3.connect(db.as_uri()+"?mode=ro", uri=True) as c:
            def summary():
                return c.execute("SELECT count(*), sum(CAST(json_extract(decision_json,'$.shadowDueUnits') AS INT)),"
                                 "sum(CAST(json_extract(decision_json,'$.deltaUnits') AS INT)<>0) "
                                 "FROM token_market_contracts WHERE version=1 AND due_ms IS NULL "
                                 "AND json_extract(decision_json,'$.shadow')=1").fetchone()
            decisions, projected, differences = wait_for(summary, lambda x: x[0] == count, "shadow comparison")
            check((paid, 0) == (projected, differences), "unexplained difference in shadow billing")
            check(c.execute("SELECT count(*) FROM token_market_audit WHERE action='settle'").fetchone()[0] == count,
                  "shadow charged twice")
            check(c.execute("SELECT count(*) FROM token_market_verified_orders").fetchone()[0] == count,
                  "shadow journal count")
        check(len(fixture.requests) == before+count, "shadow executed twice")
        evidence.step("shadow_pricing_agrees", decisions=decisions, totalPaidUnits=paid,
                      projectedUnits=projected, differences=differences)
        return
    if recover:
        owner = dict(host=root, token=users["owner"]["accessToken"])
        headers = {"Idempotency-Key": str(uuid.uuid4())}
        before = len(fixture.requests)
        _, _, response_headers = http.post("/v1/responses", normal, host=host, token=key, headers=headers)
        oid = {k.lower(): v for k, v in response_headers.items()}["x-tokenswitch-order-id"]
        check(order(oid)["status"] == "awaiting_usage", "crash checkpoint missed")
        recover("router_crash")
        check(settled(oid)["paidUnits"] == "51148", "lost or changed payment on recovery")
        replay = http.post("/v1/responses", normal, host=host, token=key, headers=headers, ok=(202,))[1]
        check(replay["orderId"] == oid and len(fixture.requests) == before + 1, "execution repeated on recovery")
        evidence.step("post_delivery_crash_reconciled_once", upstreamCalls=1, paidUnits=51148)
        claim = "/v1/token-market/me/orders/" + oid + "/dispute"
        for note in ("original", "retry"):
            result = http.post(claim, {"reason": note}, **buyer)[1]
            check(result["claim"]["reason"] == "original", "claim overwritten")
        audit = "/v1/admin/token-market/orders?review=true&reviewKind="
        for kind in ("all", "claim", "frozen", "blocked", "finance", "evidence", "resolved"):
            result = http.get(audit + kind, **owner)[1]
            check(result["review"]["count"] == 1 and len(result["items"]) == int(kind in ("all", "claim")),
                  "owner review queue mismatch")
            if result["items"]:
                check("disputed" in result["items"][0]["allowedActions"], "owner action missing")
        seller_view = http.get("/v1/token-market/me/earnings", **seller)[1]["items"][0]
        check(not ({"buyer", "keyId", "claim", "reviewHistory"} & seller_view.keys()), "buyer identity leak")
        evidence.step("owner_review_queue_and_party_redaction")

        def decision(action, state):
            return {"subject": oid, "action": action, "operationId": str(uuid.uuid4()),
                    "expectedRevision": state["revision"], "reason": "fixture decision"}

        case = http.get(audit + "claim", **owner)[1]["items"][0]
        freeze = decision("disputed", case)
        http.post("/v1/admin/token-market/actions", freeze, **owner, headers={"Origin": "http://" + root}, ok=(403,))
        frozen = finance.decide(http, owner, freeze)["current"]
        check(frozen["payout"] == "disputed" and len(frozen["holdSummary"]) == 1, "claim not frozen")
        stale = finance.decide(http, owner, decision("refunded", case), 409)
        check(stale["code"] == "token_review_changed", "stale decision accepted")
        held = finance.decide(http, owner, decision("risk_hold", frozen))["current"]
        dismissed = finance.decide(http, owner, decision("dismiss_claim", held))["current"]
        check(dismissed["closeReason"] == "dismissed" and dismissed["payout"] == "disputed"
              and [h["kind"] for h in dismissed["holdSummary"]] == ["risk"], "unrelated risk hold lost")
        refund = decision("refunded", dismissed)
        result = finance.decide(http, owner, refund)
        check(result["current"]["payout"] == "refunded" and result["current"]["closeReason"] == "dismissed",
              "refund changed the original ruling")
        check(finance.decide(http, owner, refund)["replayed"], "lost refund receipt")
        with sqlite3.connect(db) as c:
            count, refunded = c.execute(
                "SELECT count(*),-sum(p.signed_units) FROM market_journal_transactions j "
                "JOIN market_journal_postings p ON p.journal_id=j.id WHERE j.source_kind='token_order' "
                "AND j.source_id=? AND j.action='refund' AND p.account_kind='wallet_available' AND p.subject_id=?",
                (oid, uid)).fetchone()
            check((count, refunded) == (1, 51148), "duplicate or incomplete refund")
            check(c.execute("SELECT sum(gross) FROM token_market_daily WHERE audience='key'").fetchone()[0] == 0,
                  "refund failed to restore key spending")
            check(not c.execute("SELECT 1 FROM token_market_review_queue").fetchone(), "refund still queued")
            for a, b in (("token_market_daily", "token_market_daily_rebuilt"),
                         ("token_market_daily_rebuilt", "token_market_daily")):
                check(not c.execute(f"SELECT * FROM {a} EXCEPT SELECT * FROM {b}").fetchone(), "refund daily drift")
        evidence.step("signed_freeze_dismiss_refund_and_replay", refundedUnits=refunded, refunds=count)
        recover("client_offline")
        if scheduled:
            shorten = dict(change, operationId=str(uuid.uuid4()),
                           scheduleEdit=dict(expectedScheduleRevision=2, plan=future))
            http.request("PUT", schedule_path, shorten, **seller)
            check(supply()[0]["reason"] == "schedule_waiting", "offline calendar update failed")
            _, pending = edit(ready, schedule=dict(expectedScheduleRevision=3, plan={"mode": "always"}))
            info = http.get(path, **seller)[1]["schedules"][sid]
            check(pending["status"]=="pending" and not info["open"] and info["problem"]=="syncing",
                  "unconfirmed edit opened the market")
            http.request("PUT", schedule_path, dict(shorten,operationId=str(uuid.uuid4())), **seller, ok=(409,))
        command, stopped = edit(ready, remove=True)
        check(not stopped["acceptingNewOrders"], "withdrawal not committed")
        recover("router_crash")
        retry = http.request("DELETE", path + "/" + sid, command, **seller)[1]
        check(retry["controlRevision"] == stopped["controlRevision"], "withdrawal duplicated")
        recover("client_online")
        if scheduled:
            def applied_late():
                return http.get(path, **seller)[1]
            after = wait_for(applied_late, lambda x: x["schedules"][sid].get("problem")=="schedule_unconfirmed"
                             and any(r.get("syncState") in ("changed", "removed") for r in x["items"]),
                             "late confirmation after withdrawal", timeout=110)
            info = after["schedules"][sid]
            check(not info["open"] and info.get("previousPlan")==future, "late ACK widened the calendar")
            current = next(r for r in after["items"] if r["shareId"]==sid)
            if current.get("syncState")=="changed":
                check(current["stopped"], "stale ACK resumed supply")
                edit(current, remove=True)
            evidence.step("offline_hours_and_late_grant_cannot_override_withdrawal")
        wait_for(supply, lambda rows: any(r.get("syncState") == "removed" and not r.get("authorized")
                                         for r in rows), "offline removal after restart", timeout=110)
        http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
        check(len(fixture.requests) == before + 1, "withdrawal permitted an execution")
        with sqlite3.connect(db) as c:
            check(c.execute("SELECT count(*) FROM token_market_verified_orders").fetchone()[0] == 1,
                  "recovery journal count")
            check(c.execute("SELECT count(*) FROM token_market_claims").fetchone()[0] == 1,
                  "recovery claim count")
            check(c.execute("SELECT count(*) FROM market_wallet_accounts WHERE held_units<>0").fetchone()[0] == 0,
                  "recovery left a buyer hold")
        evidence.step("offline_withdrawal_survives_router_and_client_restart")
        return
    if soak_seconds:
        return soak(http, db, fixture, evidence, host, key, stream, soak_seconds)
    if moderation_only:
        import moderation_feedback
        return moderation_feedback.verify_market(http, db, users, fixture, evidence, client_http, client_token,
                                                key, normal, supply, edit, settled)

    headers = {"Idempotency-Key": str(uuid.uuid4()), "session_id": "fixture-original-session"}
    cancelled={"Idempotency-Key":str(uuid.uuid4())}
    before=len(fixture.requests)
    for action in ["cancel","lookup","cancel"]:
        status=http.post("/v1/intents/"+action,host=host,token=key,headers=cancelled)[1]
        check(status["status"]=="stopped","pre-admission stop was lost")
    http.post("/v1/responses",normal,host=host,token=key,headers=cancelled,ok=(409,))
    check(len(fixture.requests)==before,"cancelled request reached a supplier")
    evidence.step("pre_cancel_and_intent_lookup")
    before = len(fixture.requests)
    _, response, response_headers = http.post("/v1/responses", normal, host=host, token=key, headers=headers)
    check(response["status"] == "completed", "nonstream completion")
    oid = {k.lower(): v for k, v in response_headers.items()}["x-tokenswitch-order-id"]
    check(http.post("/v1/intents/lookup",host=host,token=key,headers=headers)[1]["orderId"]==oid,"lost intent")
    check(settled(oid)["paidUnits"] == "51148", "cache classification or exact charge")
    replay = http.post("/v1/responses", normal, host=host, token=key, headers=headers, ok=(202,))[1]
    check(replay["orderId"] == oid and before+1 == len(fixture.requests), "no duplicate upstream call")
    http.post("/v1/responses", stream, host=host, token=key, headers=headers, ok=(409,))
    http.post("/v1/responses", dict(normal, previous_response_id=response["id"]), host=host, token=key, ok=(400,))
    check(all(s not in json.dumps(fixture.requests[-1]) for s in (headers["session_id"], key, users["buyer"]["email"], uid)), "buyer metadata sent to supplier")
    first_scope = fixture.requests[-1][0].get("prompt_cache_key")
    if scheduled:
        with sqlite3.connect(db) as c:
            version, start, end, permit, deadline, order_end = c.execute(
                "SELECT schedule_revision,window_start_ms,window_end_ms,permit_ms,permit_deadline_ms,a.order_deadline_ms "
                "FROM token_market_attempts a JOIN token_market_orders o ON a.order_id=o.id WHERE o.id=?", (oid,)).fetchone()
            check(version==2 and start==opened["startMs"] and start<=permit<end and deadline==min(end,order_end),
                  "execution outside schedule or incorrect signed deadline")
        evidence.step("schedule_permit_evidence")
    evidence.step("dedicated_key_text_usage_replay_isolation")
    if scheduled:
        def hours(revision, plan):
            request = dict(change, operationId=str(uuid.uuid4()),
                           scheduleEdit=dict(expectedScheduleRevision=revision, plan=plan))
            return http.request("PUT",schedule_path,request,**seller)[1]
        end = http.get(path, **seller)[1]["serverNowMs"]+4000
        hours(2,dict(opened,endMs=end))
        fixture.wait.clear()
        conn = HTTPConnection("127.0.0.1", http.port, timeout=20)
        conn.request("POST", "/v1/responses", json.dumps(dict(stream, input="wait-fixture")),
                     {"Host": host, "Authorization": "Bearer "+key, "Content-Type": "application/json"})
        response = conn.getresponse()
        ref = response.getheader("x-tokenswitch-order-id")
        check(response.status==200 and response.read(1), "open stream before deadline")
        wait_for(supply, lambda rows: rows[0]["reason"]=="schedule_ended", "one-off end", timeout=8)
        check(http.get(path,**seller)[1]["schedules"][sid]["inFlight"]==1, "stream lost at deadline")
        check(http.get("/v1/token-market/models",host=root)[1]["models"][0]["busy"]==0,"outside-hours busy pool")
        http.post("/v1/responses",normal,host=host,token=key,ok=(503,))
        fixture.wait.set()
        check(b"response.completed" in response.read(), "cross-boundary stream interrupted")
        conn.close()
        hours(3,opened)
        evidence.step("one_off_closes_admission_without_interrupting_stream")
    else:
        _, frames, response_headers = http.post("/v1/responses", stream, host=host, token=key)
        check("response.completed" in frames["raw"], "SSE completion")
        ref = {k.lower(): v for k, v in response_headers.items()}["x-tokenswitch-order-id"]
    previous = settled(ref)
    check(previous["paidUnits"] == "51149", "SSE tariff and carry")
    evidence.step("streaming_delivery")

    for stop in (True, False):
        fixture.wait.clear()
        conn = HTTPConnection("127.0.0.1", http.port, timeout=20)
        conn.request("POST", "/v1/responses", json.dumps(dict(stream, input="wait-fixture")),
                     {"Host": host, "Authorization": "Bearer "+key, "Content-Type": "application/json"})
        r = conn.getresponse()
        check(r.status == 200, "stream open")
        stopped = r.getheader("x-tokenswitch-order-id")
        check(r.read(1), "first frame")
        http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
        if stop:
            http.post("/v1/token-market/me/orders/"+stopped+"/cancel", **seller, ok=(404,))
            http.post("/v1/orders/"+stopped+"/cancel", host=host, token=key)
            r.read()
        r.close()
        conn.close()
        if not stop:
            # The Router must see the closed socket before the supplier says more.
            time.sleep(1)
            fixture.wait.set()
        result = settled(stopped)
        fixture.wait.set()
        if stop:
            with sqlite3.connect(db) as c:
                info=json.loads(c.execute("SELECT stop_json FROM token_market_contracts WHERE order_id=?",(stopped,)).fetchone()[0])
            check(info["basis"]=="stop_reference" and info["reference"]==ref and
                  int(result["paidUnits"])==min(info["estimate"],int(previous["paidUnits"]),864000),
                  "wrong stop basis or charge")
        else:
            check(result["paidUnits"]=="0","passive disconnect charged")
        time.sleep(0.6)
    evidence.step("explicit_stop_vs_disconnect_and_concurrency")
    earnings = http.get("/v1/token-market/me/earnings", **seller)[1]
    check(len(earnings["items"]) == 4 and uid not in json.dumps(earnings), "seller history leaks buyer or lost orders")
    spending = http.get("/v1/token-market/me/orders", **buyer)[1]
    check(spending["wallet"]["heldUnits"] == "0", "unreleased wallet hold")
    check(any(o.get("referenceId") == ref for o in spending["items"]), "missing reference")
    check(not http.get("/v1/token-market/me/orders", **seller)[1]["items"], "cross-user read")
    with sqlite3.connect(db) as c:
        check(c.execute("SELECT count(*) FROM token_market_verified_orders").fetchone()[0] == 4, "unverified postings")
    evidence.step("independent_wallet_and_seller_ledgers")

    other_key = "tm_live_" + secrets.token_hex(32)
    with sqlite3.connect(db) as c:
        c.execute("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms) "
                  "VALUES('secondary',?,?,'test',?,1,?)",
                  (users["seller"]["userId"], hashlib.sha256(other_key.encode()).hexdigest(),
                   other_key[-6:], int(time.time()*1000)))
    http.get("/v1/orders/" + oid, host=host, token=other_key, ok=(404,))
    _, response2, h2 = http.post("/v1/responses", normal, host=host, token=other_key, headers=headers)
    other_id = {k.lower(): v for k, v in h2.items()}["x-tokenswitch-order-id"]
    second_scope = fixture.requests[-1][0].get("prompt_cache_key")
    check(oid != other_id and response2["status"] == "completed" and first_scope and second_scope
          and first_scope != second_scope, "buyers sharing a session must have different upstream scopes")
    http.get("/v1/orders/" + other_id, host=host, token=key, ok=(404,))
    check(not http.post("/v1/orders/"+oid+"/cancel", host=host, token=key)[1]["accepted"],
          "cancel accepted after completion")
    with sqlite3.connect(db) as c:
        c.execute("UPDATE token_market_keys SET revoked_ms=? WHERE id='secondary'", (int(time.time()*1000),))
    http.get("/v1/models", host=host, token=other_key, ok=(401,))
    evidence.step("second_buyer_session_and_key_revocation")

    # A managed key: its models, limit and orders are its own. Managing keys
    # needs a device-signed browser request, so configure the row directly.
    keys, kid, managed = "/v1/token-market/me/keys", "managed", "tm_live_" + secrets.token_hex(32)
    http.request("DELETE", keys + "/fixture", None, **buyer, ok=(403,))
    with sqlite3.connect(db) as c:
        c.execute("INSERT INTO token_market_keys(id,buyer,key_hash,label,suffix,auth_version,created_ms,scope_json,"
                  "limit_units,limit_period) VALUES(?,?,?,'managed',?,1,?,?,864000,'day')",
                  (kid, uid, hashlib.sha256(managed.encode()).hexdigest(), managed[-6:], int(time.time()*1000),
                   json.dumps({"codex": ["other"]})))

    def configure(change, *values):
        with sqlite3.connect(db) as c:
            c.execute("UPDATE token_market_keys SET " + change + " WHERE id='managed'", values)

    def refusal(status):
        return http.post("/v1/responses", normal, host=host, token=managed, ok=(status,))[1]["code"]

    listed = lambda: next(k for k in http.get(keys, **buyer)[1]["items"] if k["id"] == kid)
    check(http.get("/v1/models", host=host, token=managed)[1]["data"] == [], "models outside the key are hidden")
    check(refusal(403) == "token_market_model_not_allowed", "model scope")
    configure("scope_json=?", json.dumps({"openrouter": None}))
    check(refusal(403) == "token_market_model_not_allowed", "supplier scope")
    if strict:
        configure("scope_json=?", json.dumps({"codex":[MODEL]}))
        check(refusal(403) == "token_market_model_not_allowed", "standard key could purchase verified source")
    configure("scope_json=?", json.dumps({supplier: [MODEL]}))
    # The base URL works with and without /v1.
    for models in ("/v1/models", "/models"):
        check([m["id"] for m in http.get(models, host=host, token=managed)[1]["data"]] == [MODEL], "managed key models")
    http.get("/v1/orders/" + oid, host=host, token=managed, ok=(404,))
    # The same Idempotency-Key under another key is another request.
    _, _, h = http.post("/responses", normal, host=host, token=managed, headers=headers)
    spent = settled_by(managed, {k.lower(): v for k, v in h.items()}["x-tokenswitch-order-id"])
    check(listed()["spentUnits"] == spent["paidUnits"] != "0" and listed()["state"] == "exhausted", "key spending")
    check(refusal(402) == "token_market_key_limit", "spending limit")
    configure("limit_units=NULL")
    http.post("/v1/responses", normal, host=host, token=managed)
    managed_scope = fixture.requests[-1][0]["prompt_cache_key"]
    http.post("/v1/responses", normal, host=host, token=key)
    check(managed_scope != fixture.requests[-1][0]["prompt_cache_key"],
          "two keys without session IDs must have independent upstream scopes")
    configure("paused=1")
    check(refusal(403) == "token_market_key_paused", "paused key")
    configure("paused=0,expires_ms=1")
    check(refusal(403) == "token_market_key_expired" and listed()["state"] == "expired", "expired key")
    own = http.get("/v1/token-market/me/orders?key=" + kid, **buyer)[1]["items"]
    check(len(own) == 2 and all(o["keyLabel"] == "managed" for o in own), "orders of one key")
    evidence.step("managed_key_models_limit_pause_expiry")

    tools = [{"type": "function", "name": "exec_command", "parameters": {"type": "object"}},
             {"type": "web_search"}]
    _, _, h = http.post("/v1/responses", dict(normal, input="tools-fixture", tools=tools,
                        include=["reasoning.encrypted_content"]), host=host, token=key)
    h = {k.lower(): v for k, v in h.items()}
    check(h.get("x-tokenswitch-removed-tools") == "web_search", "removed tool was not reported")
    check([t["type"] for t in fixture.requests[-1][0].get("tools", [])] == ["function"],
          "only the buyer's own tools may reach a supplier")
    settled(h["x-tokenswitch-order-id"])
    evidence.step("buyer_tools_forwarded_hosted_tools_removed")

    for name, reason in (("truncate-fixture", "truncated"), ("linger-fixture", "completed")):
        _, frames, h = http.post("/v1/responses", dict(stream, input=name), host=host, token=key)
        result = settled({k.lower(): v for k, v in h.items()}["x-tokenswitch-order-id"])
        check(result["status"] == "success" and result["reason"] == reason and int(result["paidUnits"]) > 0,
              name + " was not charged for actual usage")
        check("fixture-ok" in frames["raw"], name + " lost its answer")
    evidence.step("output_limit_and_unclosed_stream_are_charged")

    dispute = "/v1/token-market/me/orders/" + ref + "/dispute"
    http.post(dispute, {"reason": "fixture"}, **seller, ok=(404,))
    http.post(dispute, {"reason": "fixture"}, **buyer)
    claimed = next(o for o in http.get("/v1/token-market/me/orders", **buyer)[1]["items"] if o["id"] == ref)
    check(claimed["claim"]["reason"] == "fixture" and claimed["payout"] == "pending",
          "a dispute must be recorded without freezing the payout")
    evidence.step("buyer_dispute_recorded_without_freeze")

    _, rejection, headers = http.post("/v1/responses", dict(normal, input="invalid-fixture"),
                                       host=host, token=key, ok=(400,))
    rejected = {k.lower(): v for k, v in headers.items()}["x-tokenswitch-order-id"]
    result = settled(rejected)
    check(result["paidUnits"] == "0" and result["reason"] == "invalid_request",
          "input rejection did not result in a traceable free order")
    check("private fixture detail" not in json.dumps(rejection), "upstream error details leaked")
    check(supply()[0]["reason"] == "ready", "buyer error tripped a supply circuit")
    evidence.step("free_rejection_has_private_receipt_and_no_penalty")

    # A new independent pool has no turns yet. It will be selected first.
    # Refusal before generation can switch pools within the same order.
    secondary, domain = add_second_pool(client_http, client_token, db, fixture)
    wait_for(lambda: http.post("/v1/responses", normal, host=domain+"."+root,
                               token=users["seller"]["apiToken"], ok=(200, 404, 503))[0],
             lambda status: status == 200, "second Share tunnel")

    def extra():
        return next((r for r in supply() if r["shareId"] == secondary), {})

    second = wait_for(extra, lambda r: r.get("reason") == initial_reason, "second eligible Share")
    edit(second, use_defaults=True, schedule=schedule)
    verify_source(secondary)
    if scheduled:
        closed = wait_for(extra, lambda r: r.get("reason")=="schedule_waiting", "second pool closed")
        product = http.get("/v1/token-market/models", host=root)[1]["models"][0]
        check(product["available"]==1 and product["busy"]==0, "closed pool changed independent supply")
        minute = http.get(path, **seller)[1]["serverNowMs"]//60000 % 1440
        weekly = dict(mode="weekly", timeZone="UTC", rules=[
            dict(days=list(range(1,8)), startMinute=(minute-30)%1440, endMinute=(minute+90)%1440)])
        http.request("PUT", path+"/"+secondary+"/schedule", dict(
            operationId=str(uuid.uuid4()), configRevision=closed["configRevision"], grantRevision=closed["grantRevision"],
            scheduleEdit=dict(expectedScheduleRevision=1, plan=weekly)), **seller)
        evidence.step("independent_pool_outside_hours_and_weekly_reopening")
    wait_for(extra, lambda r: r.get("reason") == "ready", "second grant")
    wait_for(lambda: http.get("/v1/token-market/models", host=root)[1]["models"][0]["available"],
             lambda available: available == 2, "independent capacity pools")
    _, _, h = http.post("/v1/responses", dict(normal, input="retry-fixture"), host=host, token=key,ok=(503,))
    retried = {k.lower(): v for k, v in h.items()}["x-tokenswitch-order-id"]
    check(settled(retried)["paidUnits"]=="0","ambiguous denial charged")
    with sqlite3.connect(db) as c:
        attempts = c.execute("SELECT share_id,result FROM token_market_attempts WHERE order_id=? ORDER BY position",
                             (retried,)).fetchall()
        check(attempts == [(secondary, "model_denied")], "wrong failover sequence")
        check(c.execute("SELECT count(*) FROM market_wallet_holds WHERE source_id=?", (retried,)).fetchone()[0] == 1,
              "failover duplicated hold")
    check(sum("retry-fixture" in json.dumps(x[0]) for x in fixture.requests) == 1, "unexpected generation replay")
    edit(extra(), remove=True)
    wait_for(extra, lambda r: not r.get("authorized") and r.get("reason") != "syncing", "second revocation")
    evidence.step("untrusted_denial_does_not_replay")

    if fixture.tls:
        # A real second provider type, handled by the loopback TLS fixture.
        with sqlite3.connect(db) as c:
            c.execute("INSERT INTO token_market_suppliers VALUES('openrouter',50000)")
            c.execute("UPDATE token_market_suppliers SET coefficient_ppm=300000 WHERE provider_type=?", (supplier,))
            c.execute("UPDATE token_market_products SET sources_json=?",
                      (json.dumps({supplier: None, "openrouter": None}),))
        configure("expires_ms=NULL,scope_json=NULL,limit_units=1296000")
        large = dict(normal, input="price-decline " + "a"*400000)
        before = len(fixture.requests)
        _, refused, response_headers = http.post("/responses", large, host=host, token=managed, ok=(402,))
        check(refused["code"] == "token_market_key_limit" and len(fixture.requests) == before and
              "x-tokenswitch-order-id" not in {k.lower() for k in response_headers},
              "a sold-out cheap source let an expensive order through")
        session = {"session_id": "return-to-cheap"}
        http.post("/responses", normal, host=host, token=key, headers=session)
        special = dict(app="codex", profileId="codex.openrouter", provider=dict(
            id="tls-provider", name="Isolated TLS supplier", settingsConfig={
                "modelMapping": {"mode": "single", "upstreamModel": MODEL},
            }), credentialPatches={"/settingsConfig/apiKey": {"action": "replace", "value": "local-tls"}})
        _, created, _ = client_http.post("/api/providers", special, token=client_token, ok=(200, 201))
        stored = created.get("stored", created)
        pid = stored.get("id") or stored.get("provider", {}).get("id") or "tls-provider"
        tls_id = "tls-share"
        client_http.post("/api/shares", dict(id=tls_id, app="codex", providerId=pid,
                         providerType="openrouter", displayName="Loopback TLS Share", status="active",
                         enabled=True, autoStart=True, tunnelSubdomain="tlsshare", parallelLimit=2),
                         token=client_token, ok=(200, 201))
        client_http.post("/api/shares/"+tls_id+"/tunnel/start", {}, token=client_token, ok=(200, 201, 202, 409))
        with sqlite3.connect(db) as c:
            tls_domain = wait_for(lambda: c.execute("SELECT subdomain FROM shares WHERE share_id=?", (tls_id,)).fetchone(),
                                  bool, "TLS Share")[0]
        wait_for(lambda: http.post("/v1/responses", normal, host=tls_domain+"."+root,
                                   token=users["seller"]["apiToken"], ok=(200, 404, 503))[0],
                 lambda status: status == 200, "TLS Share tunnel")

        def tls_share():
            return next((r for r in supply() if r["shareId"] == tls_id), {})

        candidate = wait_for(tls_share, lambda r: r.get("reason") == "eligible", "TLS supply")
        if strict:
            with sqlite3.connect(db) as c:
                c.execute("UPDATE token_market_products SET sources_json=?", (json.dumps({supplier:None}),))
            edit(candidate)
            waiting = wait_for(tls_share,lambda r:r.get("reason")=="market_waiting","authorized before publication")
            current = http.get(admin+"settings",**owner)[1]
            cfg = dict(operationId=str(uuid.uuid4()),enabled=True,rightsConfirmed=True,revision=current["revision"],
                       suppliers=current["suppliers"],products=[dict(current["products"][0],sources={supplier:None,"openrouter":None})])
            cfg["priceStamp"]=http.post(admin+"preview",cfg,**owner)[1]["items"][0]["priceStamp"]
            finance.decide(http,owner,cfg,path=admin+"settings")
            check(tls_share()["grantRevision"] == waiting["grantRevision"],"publication mutated consent")
            evidence.step("standard_supplier_published_after_grant")
        else:
            edit(candidate,use_defaults=True)
        wait_for(tls_share, lambda r: r.get("reason") == "ready", "TLS grant")

        def priced_order(body, secret, status, selected, expected, request_headers=None):
            _, _, h = http.post("/responses", body, host=host, token=secret, ok=(status,), headers=request_headers)
            oid = {k.lower(): v for k, v in h.items()}["x-tokenswitch-order-id"]
            result = settled_by(secret, oid)
            check(int(result["paidUnits"]) in expected, "wrong supplier charge")
            with sqlite3.connect(db) as c:
                attempts = c.execute("SELECT share_id FROM token_market_attempts WHERE order_id=? ORDER BY position",
                                     (oid,)).fetchall()
                check([x[0] for x in attempts] == selected, "unexpected cross-supplier dispatch sequence")
                check(c.execute("SELECT count(*),sum(remaining_units) FROM market_wallet_holds WHERE source_id=?",
                                (oid,)).fetchone() == (1, 0), "hold leaked or duplicated on failover")

        priced_order(normal, key, 200, [tls_id], (25574, 25575), session)
        evidence.step("lowest_live_price_supersedes_session_affinity")
        priced_order(large, managed, 503, [tls_id], (0,))
        check(listed()["heldUnits"] == "0", "refused replacement held key quota")
        evidence.step("expensive_admission_and_replacement_refused_without_charge")
        priced_order(dict(normal, input="price-decline"), key, 503, [tls_id], (0,))
        evidence.step("no_cross_supplier_replay_for_untrusted_body")
        # A successful turn clears the supplier's run of ambiguous 409s.
        priced_order(normal, key, 200, [tls_id], (25574, 25575))
        fixture.before_decline = lambda: configure("paused=1")
        try:
            priced_order(dict(normal, input="price-decline"), managed, 503, [tls_id], (0,))
            check(listed()["state"] == "paused", "key edit during the request was lost")
        finally:
            fixture.before_decline = None
        evidence.step("pausing_a_key_fences_the_next_attempt")
        only_tls = json.dumps({"openrouter": None})
        configure("paused=0,scope_json=?,limit_units=NULL", only_tls)
        # An edit can neither expand the original request nor let an old,
        # wider permission survive a restriction imposed during the request.
        for new_scope in (None, only_tls):
            priced_order(normal, key, 200, [tls_id], (25574, 25575))
            fixture.before_decline = lambda: configure("scope_json=?", new_scope)
            try:
                priced_order(dict(normal, input="price-decline"), managed, 503, [tls_id], (0,))
                check(listed()["scope"] == (json.loads(new_scope) if new_scope else None),
                      "key scope was not updated during failover")
            finally:
                fixture.before_decline = None
        evidence.step("cross_supplier_retry_cannot_expand_key_scope")

        # The Owner can suspend a buyer while the first supplier is answering.
        def pause_buyer():
            with sqlite3.connect(db) as c:
                c.execute("INSERT INTO token_market_blocks VALUES('buyer',?,'fixture')", (uid,))

        priced_order(normal, key, 200, [tls_id], (25574, 25575))
        fixture.before_decline = pause_buyer
        try:
            priced_order(dict(normal, input="price-decline"), key, 503, [tls_id], (0,))
        finally:
            fixture.before_decline = None
            with sqlite3.connect(db) as c:
                c.execute("DELETE FROM token_market_blocks WHERE kind='buyer' AND subject=?", (uid,))
        evidence.step("buyer_suspension_blocks_replacement_dispatch")
        edit(tls_share(), remove=True)
        wait_for(tls_share, lambda r: not r.get("authorized") and r.get("reason") != "syncing", "TLS grant removal")
        with sqlite3.connect(db) as c:
            c.execute("UPDATE token_market_suppliers SET coefficient_ppm=100000 WHERE provider_type=?", (supplier,))
            c.execute("UPDATE token_market_products SET sources_json=?", (json.dumps({supplier: None}),))


    n = len(fixture.requests)
    _, failed, h = http.post("/v1/responses", dict(stream, input="fail-fixture"), host=host, token=key)
    fid = {k.lower(): v for k, v in h.items()}["x-tokenswitch-order-id"]
    check("response.failed" in failed["raw"] and settled(fid)["paidUnits"] == "0", "failed output was charged")
    cooling = wait_for(lambda: next((r for r in supply() if r["shareId"] == sid), {}),
                       lambda r: r.get("reason") == "cooldown", "market cooldown")
    check(cooling["cooldownUntil"] > int(time.time()*1000), "missing market cooldown")
    http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
    check(len(fixture.requests) == n+1, "a visible failure was replayed or bypassed cooldown")
    evidence.step("failed_after_output_free_no_replay")

    operation,stop_result=edit(ready,remove=True)
    check(stop_result["status"]=="stopped" and not stop_result["acceptingNewOrders"],"stop not durable")
    check(http.request("DELETE",path+"/"+sid,operation,**seller)[1]["controlRevision"]==stop_result["controlRevision"],"stop replay")
    def current_grant():
        return next((r for r in supply() if r["shareId"] == sid), {})

    def removed(r):
        return r.get("syncState") == "removed" and not r.get("authorized")

    retired = wait_for(current_grant, removed, "revocation and durable cleanup")
    http.post("/v1/responses", normal, host=host, token=key, ok=(503,))
    evidence.step("revocation_fences_new_orders")
    edit(retired, use_defaults=True)
    fresh = wait_for(current_grant, lambda r: r.get("authorized") and not r.get("stopped")
                     and r.get("syncState") is None, "new consent after removal")
    http.request("DELETE", path + "/" + sid, operation, **seller, ok=(409,))
    check(current_grant()["authorized"], "old removal affected newer consent")
    if strict:
        check(not fresh.get("verification"),"old consent revived a verification")
        verify_source(sid)
    if scheduled:
        prior=http.get(path, **seller)[1]["schedules"][sid]
        check(prior["scheduleRevision"] == 4 and prior["plan"] == opened, "withdrawal/reset cleared selling hours")
        # Router Share editor. Its calendar goes in the Router envelope,
        # never in the policy forwarded to the Client.
        future = dict(future, startMs=int(time.time()*1000)+600_000, endMs=int(time.time()*1000)+1_200_000)
        body = dict(baseConfigRevision=fresh["configRevision"], operationId=str(uuid.uuid4()),
                    patch={"userGrantEdits": {"token@localhost": {
                        "expectedRevision": fresh["grantRevision"], "policy": payload["policy"]}}},
                    scheduleEdit=dict(expectedScheduleRevision=4, plan=future))
        http.request("PUT",schedule_path+"/grant",body,**buyer,ok=(403,))
        shortened = dict(body["patch"], expiresAt=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time()+60)))
        http.request("PUT",schedule_path+"/grant",dict(body,patch=shortened),**seller,ok=(400,))
        http.request("PUT",schedule_path+"/grant",body,**seller)
        fresh = wait_for(current_grant, lambda r:r.get("reason")=="schedule_waiting", "Share editor grant")
        replay = http.request("PUT",schedule_path+"/grant",body,**seller)[1]
        check(replay["edit"]["id"]==body["operationId"], "Share editor grant replay")
        check(http.get(path, **seller)[1]["schedules"][sid]["scheduleRevision"]==5, "grant revision replay")
        evidence.step("share_editor_grant_and_schedule_atomic_replay")
    edit(fresh, remove=True)
    retired = wait_for(current_grant, removed, "cleanup after re-enrollment")
    if scheduled:
        old = dict(operationId=str(uuid.uuid4()), configRevision=retired["configRevision"],
                   grantRevision=retired["grantRevision"],
                   policy=dict(payload["policy"], expiresAt=future["startMs"]-1))
        http.request("PUT", path+"/"+sid, old, **seller, ok=(400,))
        http.request("PUT",schedule_path+"/grant",body,**seller)
        check(removed(current_grant()), "old grant or short renewal lifted the stop")
        check(http.get(path, **seller)[1]["schedules"][sid]["plan"]==future, "lost retained preference")
    evidence.step("fresh_consent_survives_stale_removal")
    check(not http.get("/v1/token-market/me/earnings?summaryOnly=true", **seller)[1]["items"],
          "summary unexpectedly contains order details")
    account = http.get("/v1/market-provider-finance/me", **seller)[1]["summary"]
    with sqlite3.connect(db) as c:
        for source, target in (("token_market_daily", "token_market_daily_rebuilt"),
                               ("token_market_daily_rebuilt", "token_market_daily")):
            check(c.execute(f"SELECT * FROM {source} EXCEPT SELECT * FROM {target}").fetchone() is None,
                  "incremental totals differ from order history")
        gross, fee = c.execute("SELECT sum(paid_units),sum(fee_units) FROM token_market_orders").fetchone()
        check(int(account["netEarnedUnits"]) == gross-fee == int(account["pendingUnits"]),
              "provider income does not match market settlement")
        check(c.execute("SELECT count(*) FROM token_market_orders WHERE id NOT IN "
                        "(SELECT id FROM token_market_verified_orders)").fetchone()[0] == 0,
              "missing wallet journal evidence")
    evidence.step("account_income_and_all_daily_projections_reconciled")


def soak(http, db, fixture, evidence, host, key, request, seconds):
    """One isolated buyer and seller. No wall-clock adjustment or external traffic."""
    def percentiles(values):
        ordered = sorted(values)
        return {f"p{p}": round(ordered[((len(ordered)*p + 99)//100)-1], 2) for p in (50, 95, 99, 100)}

    ids = set()
    for name, duration, rpm in [("steady", seconds, 45), ("burst", 60, 90)]:
        start = time.monotonic()
        times = []
        for i in range((duration*rpm + 59)//60):
            time.sleep(max(0, start + i*60/rpm - time.monotonic()))
            run = str(uuid.uuid4())
            doc = dict(request, input=f"soak-{run}")
            conn = HTTPConnection("127.0.0.1", http.port, timeout=15)
            t0 = time.monotonic()
            try:
                conn.request("POST", "/v1/responses", json.dumps(doc, separators=(",", ":")), {
                    "Host": host, "Authorization": "Bearer " + key,
                    "Content-Type": "application/json", "Idempotency-Key": run,
                })
                response = conn.getresponse()
                check(response.status == 200, f"{name}: HTTP {response.status} at request {i}")
                first = response.read(1)
                times.append((time.monotonic()-t0)*1000)
                check(b"response.completed" in first+response.read(), "missing completion")
                oid = response.getheader("x-tokenswitch-order-id")
                check(oid and oid not in ids, "order identity collision")
                ids.add(oid)
            finally:
                conn.close()
            if i % 20 == 0:
                previous = http.post("/v1/responses", doc, host=host, token=key,
                                     headers={"Idempotency-Key": run}, ok=(202,))[1]
                check(previous["orderId"] == oid, "ambiguous idempotent replay")
            if (i+1) % (rpm*5) == 0:
                print(f"[progress] {name}: {i+1} orders", flush=True)
        time.sleep(max(0, start + duration - time.monotonic()))
        evidence.step("load_"+name, requests=len(times), durationSec=round(time.monotonic()-start, 2),
                      requestsPerMinute=rpm, firstByteMs=percentiles(times))

    with sqlite3.connect("file:" + str(db) + "?mode=ro", uri=True) as c:
        def pending():
            return c.execute("SELECT count(*) FROM token_market_orders o LEFT JOIN token_market_reviews r "
                             "ON r.order_id=o.id WHERE o.settlement_seq IS NULL OR r.valid IS NOT 1").fetchone()[0]

        end = time.monotonic()
        wait_for(pending, lambda n: n == 0, "settlement and verification", timeout=40)
        drain = round((time.monotonic()-end)*1000)
        rows = c.execute("SELECT o.id,o.paid_units,o.due_units,o.settled_ms-t.delivered_ms,o.status,o.payout "
                         "FROM token_market_orders o JOIN token_market_contracts t ON o.id=t.order_id "
                         "JOIN token_market_verified_orders v ON v.id=o.id ORDER BY o.settlement_seq").fetchall()
        check(ids == {r[0] for r in rows}, "settlement evidence missing")
        check(len(ids) == sum('soak-' in json.dumps(doc) for doc, _ in fixture.requests), "upstream replay")
        for i, (_, paid, due, elapsed, status, payout) in enumerate(rows):
            # $0.00592 at 8,640,000 units/USD, independent of the Router's arithmetic.
            expected = (i+1)*511488//10 - i*511488//10
            check((paid, due, status, payout) == (expected, expected, "success", "pending"),
                  f"unexpected settlement at position {i}")
            check(elapsed >= 2000, "settlement earlier than fast cutoff")
        check(not c.execute("SELECT 1 FROM token_market_review_queue").fetchone(), "unresolved case")
        check(not c.execute("SELECT 1 FROM market_finance_reconciliation_cases WHERE status='open'").fetchone(),
              "reconciliation failure")
        for a,b in (("token_market_daily", "token_market_daily_rebuilt"),
                    ("token_market_daily_rebuilt", "token_market_daily")):
            check(not c.execute(f"SELECT 1 FROM (SELECT * FROM {a} EXCEPT SELECT * FROM {b})").fetchone(),
                  "daily projection drift")
        evidence.step("load_reconciled", orders=len(rows), drainMs=drain,
                      totalPaidUnits=sum(r[1] for r in rows),
                      settlementMs=percentiles([r[3] for r in rows]))
