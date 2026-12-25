#!/usr/bin/env python3
"""Daily quota end to end: a real Router and Client, the real SSH tunnel, a
synthetic supplier and a moving clock. Disposable data only, no real money.

  LD_PRELOAD_FAKETIME=/path/libfaketimeMT.so.1 \\
    python3 -B daily_quota_scenario.py --router-bin R --client-bin C

Both processes are restarted at a later time to pass midnight or a month.
`--part whole` runs the shorter story of a Share rented out as a whole instead.
Both parts can run at the same time.
"""
import argparse
import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

spec = importlib.util.spec_from_file_location("golden", Path(__file__).with_name("share-market-golden-path.py"))
golden = importlib.util.module_from_spec(spec)
spec.loader.exec_module(golden)

MODEL = "gpt-6.3-astra"
OWN = "seller-house-model"
SHARE = "dailyshare"
TWIN = "twinshare"
UNITS = 8_640_000
DAY = 86_400


class Upstream(BaseHTTPRequestHandler):
    """Answers with as many output tokens as the prompt asks for."""
    hold = threading.Event()
    waiting = threading.Semaphore(0)
    exhausted = False

    def log_message(self, *_):
        pass

    def reply(self, body, status=200):
        raw = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        self.reply({"object": "list", "data": [{"id": m, "object": "model"} for m in (MODEL, OWN)]})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if Upstream.exhausted:
            self.reply({"error": {"type": "usage_limit_reached", "message": "The usage limit has been reached"}}, 429)
            return
        said = json.dumps(body.get("input"))
        out = int(said.split("spend=")[1].split()[0].strip('"\\}]')) if "spend=" in said else 10
        if "wait" in said:
            self.waiting.release()
            self.hold.wait(30)
        self.reply({"id": "resp_" + uuid.uuid4().hex, "object": "response", "status": "completed", "model": body.get("model"),
                    "output": [{"type": "message", "id": "msg", "role": "assistant", "status": "completed",
                                "content": [{"type": "output_text", "text": "ok", "annotations": []}]}],
                    "usage": {"input_tokens": 1000, "input_tokens_details": {"cached_tokens": 0},
                              "output_tokens": out, "total_tokens": 1000 + out}})


class World:
    def __init__(self, args):
        self.args = args
        self.tmp = Path(tempfile.mkdtemp(prefix="daily-quota-"))
        self.ports = {}
        stack = golden.ExitStack()
        sockets = []
        for name in ("api", "ssh", "client", "nowhere"):
            sock, self.ports[name] = golden.reserve_port(stack)
            sockets.append(sock)
        for sock in sockets[:3]:
            sock.close()
        self.upstream = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        threading.Thread(target=self.upstream.serve_forever, daemon=True).start()
        self.host = f"localhost:{self.ports['api']}"
        self.db = self.tmp / "router-data/tokenswitch-router.db"
        self.router_http = golden.Http(self.ports["api"])
        self.client_http = golden.Http(self.ports["client"])
        self.router = self.client = None
        # Ten in the morning UTC tomorrow, so no step crosses midnight by itself.
        self.offset = (int(time.time()) // DAY + 1) * DAY + 10 * 3600 - int(time.time())
        for name in ("home/.tokenswitch-router", "router-data", "client-home"):
            (self.tmp / name).mkdir(mode=0o700, parents=True)
        self.passed = []

    def now(self):
        return time.time() + self.offset

    def today(self):
        return int(self.now()) // DAY

    def env(self, home):
        proxy = f"http://127.0.0.1:{self.ports['nowhere']}"
        return {"PATH": "/usr/bin:/bin", "HOME": str(self.tmp / home), "RUST_LOG": "info", "HTTPS_PROXY": proxy,
                "https_proxy": proxy, "LD_PRELOAD": self.args.faketime, "FAKETIME": f"+{self.offset}s",
                "FAKETIME_DONT_FAKE_MONOTONIC": "1", "FAKETIME_NO_CACHE": "1"}

    def start_router(self):
        env = self.env("home")
        settings = {
            "TUNNEL_DOMAIN": self.host, "SSH_PUBLIC_ADDR": f"127.0.0.1:{self.ports['ssh']}",
            "API_ADDR": f"127.0.0.1:{self.ports['api']}", "SSH_ADDR": f"127.0.0.1:{self.ports['ssh']}",
            "USE_LOCALHOST": "true", "DATA_DIR": str(self.tmp / "router-data"), "DB_PATH": str(self.db),
            "RESEND_API_KEY": "re_loopback_fixture", "OWNER_EMAIL": "owner@example.test",
            "ADMIN_EMAILS": "owner@example.test", "CLIENT_EMAIL_NOTIFICATIONS_ENABLED": "false", "DEV_AUTH_BYPASS": "false"}
        settings = {f"TOKENSWITCH_ROUTER_{k}": v for k, v in settings.items()}
        file = self.tmp / "home/.tokenswitch-router/.env"
        file.write_text("".join(f"{k}={v}\n" for k, v in settings.items()))
        file.chmod(0o600)
        self.router = golden.Proc([str(self.args.router_bin)], {**env, **settings}, self.tmp, self.tmp / "router.log")
        golden.wait_http(self.router_http, "/v1/healthz", self.router, host=self.host)

    def start_client(self):
        self.client = golden.Proc([str(self.args.client_bin), "--host", "127.0.0.1", "--port", str(self.ports["client"])],
                                  self.env("client-home"), self.tmp, self.tmp / "client.log")
        golden.wait_http(self.client_http, "/ready", self.client)

    def stop(self, *names):
        for name in names or ("client", "router"):
            proc = getattr(self, name)
            if proc:
                proc.stop()
                setattr(self, name, None)

    def travel(self, seconds):
        self.stop()
        self.offset += seconds
        self.start_router()
        self.start_client()

    def sql(self, query, args=()):
        return golden.sql_rows(self.db, query, args)

    def api(self, who, method, path, body=None, ok=(200,)):
        status, answer, _ = self.router_http.request(method, path, body, token=self.users[who]["accessToken"], host=self.host,
                                                     headers={"Origin": f"http://{self.host}"}, ok=ok, timeout=30)
        return answer if ok == (200,) else (status, answer)

    def call(self, who, prompt, model=MODEL):
        """One request through the public Share address, as (status, body)."""
        status, answer, _ = self.router_http.post("/v1/responses", {"model": model, "input": prompt, "stream": False},
                                                  token=self.users[who]["apiToken"], host=f"{self.subdomain}.{self.host}",
                                                  timeout=60, ok=range(200, 600))
        return status, answer

    def wait(self, label, read, limit=120):
        end = time.monotonic() + limit
        last = None
        while time.monotonic() < end:
            try:
                last = read()
                if last:
                    return last
            except (RuntimeError, OSError, IndexError, KeyError, TypeError) as error:
                last = error
            time.sleep(0.5)
        raise RuntimeError(f"timeout: {label}: {str(last)[:1500]}")

    def step(self, name, **facts):
        self.passed.append({"step": name, **facts})
        print(f"[passed] {name} {json.dumps(facts, ensure_ascii=False) if facts else ''}", flush=True)

    def balance(self, who):
        row = self.sql("SELECT posted_units,held_units FROM market_wallet_accounts WHERE user_id=?", (self.users[who]["userId"],))
        return (row[0]["posted_units"], row[0]["held_units"]) if row else (0, 0)

    def ledger(self):
        """No money appears, disappears or sits where nobody expects it."""
        assert not self.sql("SELECT id FROM share_daily_mismatches"), "a lot does not match the ledger"
        wrong = self.sql("SELECT journal_id FROM market_journal_postings GROUP BY journal_id,asset_code HAVING SUM(signed_units)<>0")
        assert not wrong, wrong

    def check(self, value, label):
        if not value:
            raise RuntimeError(f"check failed: {label}")


def add_provider(w, token, id):
    """Every provider uses the same key, so they are one account."""
    w.client_http.post("/api/providers", {
        "app": "codex", "profileId": "codex.custom_http",
        "customBinding": {"upstreamProtocol": "open_ai_responses", "authScheme": "bearer"},
        "provider": {"id": id, "name": "Synthetic supplier", "settingsConfig": {
            "env": {"OPENAI_BASE_URL": f"http://127.0.0.1:{w.upstream.server_port}/v1", "OPENAI_MODEL": MODEL},
            "modelMapping": {"mode": "passthrough"}}},
        "credentialPatches": {"/settingsConfig/apiKey": {"action": "replace", "value": "synthetic"}}}, token=token, ok=(200, 201))


def install(w):
    w.start_router()
    w.users = golden.seed_router_users(w.db, "seller@example.test", "buyer@example.test", include_owner=True)
    with golden.connect_db(w.db) as c:
        golden.seed_wallet(c, w.users["buyer"]["userId"], 20_000, "daily-funding")
        for table in ("user_sessions",):
            c.execute(f"UPDATE {table} SET access_expires_at='2099-01-01T00:00:00Z',refresh_expires_at='2099-01-01T00:00:00Z'")
        c.commit()
    subprocess.run([str(w.args.client_bin), "init", "--router-url", f"http://{w.host}", "--owner-email", "seller@example.test",
                    "--client-subdomain", "dailynode", "--no-password", "--force"], env=w.env("client-home"), cwd=w.tmp,
                   check=True, timeout=90, stdout=(w.tmp / "init.log").open("wb"), stderr=subprocess.STDOUT)
    file = w.tmp / "client-home/.tokenswitch-client/server.json"
    data = json.loads(file.read_text())
    data.setdefault("auth", {})["apiTokenHash"] = golden.API_TOKEN_HASH
    file.write_text(json.dumps(data))
    w.installation = data["router"]["identity"]["installationId"]
    with golden.connect_db(w.db) as c:
        now = golden.rfc3339_now()
        c.execute("UPDATE installations SET owner_email='seller@example.test',owner_verified_at=?,client_activated_at=? WHERE id=?",
                  (now, now, w.installation))
        c.execute("DELETE FROM client_owner_claims WHERE installation_id=? AND state='pending'", (w.installation,))
        c.commit()
    w.start_client()
    token = w.client_http.post("/api/auth/login", {"method": "api_token", "apiToken": golden.API_TOKEN_SECRET})[1]["token"]
    add_provider(w, token, "daily-provider")
    w.client_http.post("/api/shares", {
        "id": SHARE, "app": "codex", "providerId": "daily-provider", "providerType": "codex", "displayName": "Daily Share",
        "status": "active", "enabled": True, "autoStart": True, "tunnelSubdomain": SHARE, "parallelLimit": 9}, token=token, ok=(200, 201))
    w.client_http.post(f"/api/shares/{SHARE}/tunnel/start", {}, token=token, ok=(200, 201, 202, 409))
    w.subdomain = w.wait("Share on the Router", lambda: w.sql("SELECT subdomain FROM shares WHERE share_id=?", (SHARE,)))[0]["subdomain"]
    w.step("installed")


def open_sales(w):
    policy = w.api("owner", "GET", "/v1/admin/share-daily")["policy"]
    w.check(not policy["salesEnabled"], "sales start switched off")
    w.check(w.api("buyer", "GET", "/v1/share-daily/catalog?daily=30")["items"] == [], "nothing is offered before")
    fields = ("version", "minDailyUsd", "maxBuyers", "maxParallel", "outageMinutes", "outageFailures", "trialUsdMicros", "trialHours")
    w.api("owner", "PUT", "/v1/admin/share-daily/policy",
          {**{k: policy[k] for k in fields}, "salesEnabled": True, "outageMinutes": 1})


def sell(w):
    open_sales(w)

    def candidate():
        items = w.api("seller", "GET", "/v1/share-daily/me/candidates")["items"]
        if items and items[0]["blockedReason"] is None:
            return items[0]
        raise RuntimeError(items)
    w.wait("a Share that can be sold", candidate, 240)
    terms = {"totalDailyUsd": 60, "minDailyUsd": 15, "rateMilli": 50, "trialEnabled": True}
    offer = w.api("seller", "POST", "/v1/share-daily/me/offers", {"shareId": SHARE, "terms": terms})
    w.offer = offer["id"]

    def listed():
        items = w.api("buyer", "GET", "/v1/share-daily/catalog?daily=30")["items"]
        if len(items) == 1 and items[0]["blockedReason"] is None:
            return items[0]
        raise RuntimeError(items)
    w.wait("the first health check of the Share", listed, 400)
    w.step("offered", total=60, rate="0.05")


def subscription(w):
    return w.api("buyer", "GET", f"/v1/share-daily/me/subscriptions/{w.sub}")


def policy_on_client(w):
    grants = json.loads(w.sql("SELECT user_grants_json FROM shares WHERE share_id=?", (SHARE,))[0]["user_grants_json"])
    grant = grants.get("buyer@example.test")
    return grant["policy"] if grant and grant["active"] else None


def trial(w):
    s = w.api("buyer", "POST", "/v1/share-daily/trials", {"offerId": w.offer})
    w.sub = s["id"]
    w.wait("the trial", lambda: subscription(w)["status"] == "active")
    w.check(w.balance("buyer") == (200 * UNITS, 0), "a trial is free")
    w.check(policy_on_client(w)["valueQuota"]["limitUsdMicros"] == "1000000", "one dollar")
    status, answer = w.wait("the first call", lambda: (lambda r: r if r[0] == 200 else (_ for _ in ()).throw(RuntimeError(r)))(w.call("buyer", "hello")))
    w.step("trial", firstCall=status)


def purchase(w):
    quote = w.api("buyer", "POST", "/v1/share-daily/quotes", {"offerId": w.offer, "dailyUsd": 30, "start": "now"})
    w.check(int(quote["amountUnits"]) == 45 * UNITS, quote)
    order = {"quoteId": quote["id"], "requestKey": str(uuid.uuid4())}
    s = w.api("buyer", "POST", "/v1/share-daily/subscriptions", order)
    again = w.api("buyer", "POST", "/v1/share-daily/subscriptions", order)
    w.check(again["id"] == s["id"], "one order, one subscription")
    w.sub = s["id"]
    w.wait("the purchase", lambda: subscription(w)["status"] == "active")
    w.wait("the grant", lambda: policy_on_client(w)["valueQuota"]["limitUsdMicros"] == "30000000")
    policy = policy_on_client(w)
    w.check(policy["dailyQuota"] and policy["tokenPeriod"] == "day" and policy["parallelLimit"] == 5, policy)
    w.check(w.balance("buyer") == (155 * UNITS, 0), w.balance("buyer"))
    w.ledger()
    w.step("purchased", paid="$45", daily="$30", concurrency=policy["parallelLimit"], tariff=policy["valueQuota"]["tariffPolicyId"])


def concurrency(w, allowed):
    Upstream.hold.clear()
    with concurrent.futures.ThreadPoolExecutor(allowed + 1) as pool:
        running = [pool.submit(w.call, "buyer", "wait") for _ in range(allowed)]
        for _ in range(allowed):
            w.check(Upstream.waiting.acquire(timeout=20), f"{allowed} requests run at once")
        status, answer = w.call("buyer", "one more")
        Upstream.hold.set()
        w.check(status in (429, 403, 409, 503), (status, answer))
        done = [task.result()[0] for task in running]
    w.check(done == [200] * allowed, done)
    w.step("concurrency", allowed=allowed, oneMore=status)


def own_price(w):
    status, answer = w.call("buyer", "hello", OWN)
    w.check(status == 400, (status, answer))
    prices = w.router_http.get(f"/v1/shares/{SHARE}/model-prices", token=w.users["seller"]["accessToken"], host=w.host, ok=range(200, 600))
    w.step("model without a platform price", status=status, listing=prices[0])


def expand(w):
    quote = w.api("buyer", "POST", f"/v1/share-daily/me/subscriptions/{w.sub}/expansion-quotes", {"toDailyUsd": 60})
    w.api("buyer", "POST", f"/v1/share-daily/me/subscriptions/{w.sub}/expansions", {"quoteId": quote["id"], "requestKey": str(uuid.uuid4())})
    w.wait("the expansion", lambda: policy_on_client(w)["valueQuota"]["limitUsdMicros"] == "60000000")
    s = w.wait("the new quota", lambda: (lambda s: s if s["currentDailyUsd"] == 60 else None)(subscription(w)))
    w.check(w.balance("buyer") == (155 * UNITS - int(quote["amountUnits"]), 0), "the expansion was paid")
    w.ledger()
    w.step("expanded", paid=int(quote["amountUnits"]) / UNITS, concurrency=policy_on_client(w)["parallelLimit"], revision=s["revision"])


def usage(w, day):
    rows = w.sql("SELECT used_picos,final FROM share_daily_usage WHERE subscription_id=? AND day=?", (w.sub, day))
    return (int(rows[0]["used_picos"]) / 1e12, rows[0]["final"]) if rows else (0, 0)


def spend(w):
    status, answer = w.call("buyer", "spend=200000 fast")
    w.check(status == 200, (status, answer))
    used = w.wait("usage on the Router", lambda: usage(w, w.today())[0] if usage(w, w.today())[0] > 1 else None)
    for _ in range(80):
        status, answer = w.call("buyer", "spend=400000 fast")
        if status != 200:
            break
    w.check(status in (403, 429), (status, answer))
    for _ in range(5):
        w.check(w.call("buyer", "hello")[0] == status, "still refused")
    total = w.wait("all usage", lambda: (lambda u: u if u > 50 else None)(usage(w, w.today())[0]))
    w.step("spent until refused", first=round(used, 4), total=round(total, 4), refusal=status)
    return total


def settle(w, spent):
    day = w.today()
    seller = w.balance("seller")
    w.travel(14 * 3600 + 1800)  # half past midnight
    w.check(w.today() == day + 1, "the next day")
    final = w.wait("yesterday's signed statement", lambda: usage(w, day) if usage(w, day)[1] else None, 240)
    w.check(abs(final[0] - spent) < 1e-6, (final, spent))
    status, answer = w.wait("a fresh quota", lambda: (lambda r: r if r[0] == 200 else None)(w.call("buyer", "hello")), 120)
    rows = w.wait("the settlement", lambda: w.sql("SELECT * FROM share_daily_settlements WHERE subscription_id=? AND day=?", (w.sub, day)), 240)
    w.check(sum(r["refund_units"] for r in rows) == 0, rows)
    w.check(w.balance("seller") == seller, "seven days in escrow")
    w.ledger()
    w.step("settled a used day", signed=round(final[0], 4), fee=sum(r["fee_units"] for r in rows) / UNITS,
           downSeconds=rows[0]["down_seconds"], source=rows[0]["usage_source"])


def running_outage(w):
    rows = w.sql("SELECT * FROM share_daily_outages WHERE share_id=? AND ended_ms IS NULL", (SHARE,))
    return rows[0] if rows else None


def exhausted(w):
    """The supplier's account runs dry, which nobody reports to the Router."""
    w.check(running_outage(w) is None, "a buyer who used everything up is no outage")
    Upstream.exhausted = True

    def failing():
        status, answer = w.call("buyer", "hello")
        w.check(status != 200, answer)
        time.sleep(5)
        return running_outage(w)
    row = w.wait("failed requests to count", failing, 240)
    w.check(row["reason"] == "requests_failing", row)
    Upstream.exhausted = False
    w.wait("requests to work again", lambda: w.call("buyer", "hello")[0] == 200, 300)
    w.wait("the end of it", lambda: running_outage(w) is None, 120)
    w.step("supplier quota exhausted", reason=row["reason"])


def outage(w):
    w.stop("client")
    row = w.wait("the outage", lambda: w.sql("SELECT * FROM share_daily_outages WHERE share_id=? AND ended_ms IS NULL", (SHARE,)), 600)[0]
    w.start_client()
    w.wait("the recovery", lambda: not w.sql("SELECT 1 FROM share_daily_outages WHERE share_id=? AND ended_ms IS NULL", (SHARE,)), 600)
    ended = w.sql("SELECT * FROM share_daily_outages WHERE share_id=? AND started_ms=?", (SHARE, row["started_ms"]))[0]
    w.step("outage seen and over", reason=row["reason"], seconds=(ended["ended_ms"] - ended["started_ms"]) // 1000)


def leave(w):
    """Everything is off for three days: a refund per day, then the way out."""
    before = w.balance("buyer")[0]
    w.travel(3 * DAY)
    rows = w.wait("the lost days", lambda: (lambda r: r if len({x["day"] for x in r}) >= 3 else None)(
        w.sql("SELECT day,fee_units,refund_units,usage_source FROM share_daily_settlements WHERE subscription_id=? AND refund_units>0", (w.sub,))), 240)
    full = [r for r in rows if r["refund_units"] == r["fee_units"]]
    w.check(len({r["day"] for r in full}) >= 2, rows)
    refunded = w.balance("buyer")[0] - before
    w.check(refunded == sum(r["refund_units"] for r in rows), (refunded, rows))
    s = w.api("buyer", "POST", f"/v1/share-daily/me/subscriptions/{w.sub}/exit", {})
    w.wait("access to be gone", lambda: subscription(w)["status"] == "ended")
    w.check(policy_on_client(w) is None, "no grant is left")
    status, answer = w.call("buyer", "hello")
    w.check(status in (401, 403), (status, answer))
    w.ledger()
    w.step("left after the outage", refundedDays=refunded / UNITS, atExit=(w.balance("buyer")[0] - before - refunded) / UNITS,
           state=s["status"], callAfterwards=status)


def payout(w):
    w.travel(9 * DAY)
    w.wait("the payout", lambda: not w.sql("SELECT 1 FROM share_daily_settlements WHERE payout IN ('pending','disputed')"), 240)
    total = w.sql("SELECT SUM(fee_units) fee,SUM(refund_units) refund,SUM(commission_units) commission FROM share_daily_settlements")[0]
    w.check(w.balance("seller")[0] == total["fee"] - total["refund"] - total["commission"], (w.balance("seller"), total))
    gone = 200 * UNITS - w.balance("buyer")[0]
    w.check(gone == total["fee"] - total["refund"], (gone, total))
    w.ledger()
    w.step("seller paid", seller=w.balance("seller")[0] / UNITS, commission=total["commission"] / UNITS, buyerPaid=gone / UNITS)


def rent_out(w):
    """All of it to one renter; a second Share, free for all, runs on the same account."""
    token = w.client_http.post("/api/auth/login", {"method": "api_token", "apiToken": golden.API_TOKEN_SECRET})[1]["token"]
    add_provider(w, token, "twin-provider")
    w.client_http.post("/api/shares", {
        "id": TWIN, "app": "codex", "providerId": "twin-provider", "providerType": "codex", "displayName": "Twin Share",
        "status": "active", "enabled": True, "autoStart": True, "tunnelSubdomain": TWIN,
        "parallelLimit": 2, "freeAccess": True}, token=token, ok=(200, 201))
    w.client_http.post(f"/api/shares/{TWIN}/tunnel/start", {}, token=token, ok=(200, 201, 202, 409))
    open_sales(w)

    def candidate():
        items = {i["shareId"]: i for i in w.api("seller", "GET", "/v1/share-daily/me/candidates")["items"]}
        if items[SHARE]["wholeBlockedReason"] is None and TWIN in items:
            return items
        raise RuntimeError(items)
    w.wait("a Share that can be rented out", candidate, 240)
    twin = w.wait("the other Share", lambda: w.sql("SELECT subdomain FROM shares WHERE share_id=?", (TWIN,)))[0]["subdomain"]
    w.subdomain, w.twin = twin, w.subdomain
    w.wait("free access", lambda: w.call("owner", "hello")[0] == 200)
    w.subdomain, w.twin = w.twin, w.subdomain
    terms = {"totalDailyUsd": 10, "minDailyUsd": 10, "rateMilli": 150, "trialEnabled": False, "whole": True}
    w.offer = w.api("seller", "POST", "/v1/share-daily/me/offers", {"shareId": SHARE, "terms": terms})["id"]

    def listed():
        item = w.api("buyer", "GET", "/v1/share-daily/catalog?daily=30")["items"][0]
        if item["blockedReason"] is None:
            return item
        raise RuntimeError(item)
    item = w.wait("the first health check of the Share", listed, 400)
    w.check(item["whole"] and item["maxParallel"] == 9, item)
    quote = w.api("buyer", "POST", "/v1/share-daily/quotes", {"offerId": w.offer, "dailyUsd": 10, "start": "now"})
    w.check(int(quote["amountUnits"]) == 45 * UNITS, quote)
    w.sub = w.api("buyer", "POST", "/v1/share-daily/subscriptions", {"quoteId": quote["id"], "requestKey": str(uuid.uuid4())})["id"]
    w.wait("the rental", lambda: subscription(w)["status"] == "active")
    policy = w.wait("the grant", lambda: policy_on_client(w))
    w.check(not policy.get("valueQuota") and policy.get("parallelLimit") is None, policy)
    w.check(w.balance("buyer") == (155 * UNITS, 0), w.balance("buyer"))
    w.ledger()
    w.step("rented out as a whole", paid="$45")


def only_the_renter(w):
    w.wait("the first call", lambda: w.call("buyer", "hello")[0] == 200)
    concurrency(w, 9)
    w.subdomain, w.twin = w.twin, w.subdomain
    status, answer = w.call("owner", "hello")
    w.check(status == 403 and "share_rented_whole" in json.dumps(answer), (status, answer))
    w.subdomain, w.twin = w.twin, w.subdomain
    w.check(w.api("seller", "POST", "/v1/share-daily/me/offers", {"shareId": TWIN, "terms": {
        "totalDailyUsd": 60, "minDailyUsd": 15, "rateMilli": 50, "trialEnabled": False}}, ok=(409,))[0] == 409, "not for sale either")
    w.step("the account serves nobody else", refusal=status)


def self_use(w):
    """The seller's requests go through, are counted, and are told to both."""
    def today():
        return (subscription(w)["account"] or {}).get("today")
    w.check(w.call("buyer", "spend=100000 mine")[0] == 200, "the renter works")
    w.check(w.call("seller", "spend=60000 check")[0] == 200, "the seller may check")
    first = w.wait("the first report", lambda: (lambda t: t if t and int(t["selfPicos"]) > 1e11 else None)(today()), 420)
    w.check(int(first["renterPicos"]) > int(first["selfPicos"]), first)
    w.check(not subscription(w)["exit"]["allowed"], "checking is no reason to leave")
    for _ in range(12):
        w.check(w.call("seller", "spend=400000 work")[0] == 200, "nothing is blocked")
    leave = w.wait("the private use", lambda: (lambda s: s if s["exit"]["allowed"] else None)(subscription(w)), 420)
    w.check(leave["exit"]["reason"] == "private_use" and leave["account"]["violations"], leave["exit"])
    before = w.balance("buyer")[0]
    w.api("buyer", "POST", f"/v1/share-daily/me/subscriptions/{w.sub}/exit", {})
    w.wait("access to be gone", lambda: subscription(w)["status"] == "ended")
    back = w.balance("buyer")[0] - before
    w.check(back == 45 * UNITS // 30 * 29, back)
    w.check(w.call("buyer", "hello")[0] in (401, 403), "no access afterwards")
    w.ledger()
    w.step("left over private use", firstReport=int(first["selfPicos"]) / 1e12, counted=int(today()["selfPicos"]) / 1e12, refund=back / UNITS)


PARTS = {"quota": (install, sell, trial, purchase, own_price, lambda w: concurrency(w, 5), expand, lambda w: settle(w, spend(w)),
                   exhausted, outage, leave, payout),
         "whole": (install, rent_out, only_the_renter, self_use)}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--router-bin", type=Path, required=True)
    parser.add_argument("--client-bin", type=Path, required=True)
    parser.add_argument("--faketime", default=os.environ.get("LD_PRELOAD_FAKETIME"), help="libfaketimeMT.so.1")
    parser.add_argument("--part", choices=PARTS, default="quota")
    parser.add_argument("--keep", action="store_true", help="leave the data and logs behind")
    args = parser.parse_args()
    if not args.faketime or not Path(args.faketime).is_file():
        parser.error("libfaketime is needed to pass midnight")
    args.faketime = str(Path(args.faketime).resolve())
    args.router_bin, args.client_bin = args.router_bin.resolve(), args.client_bin.resolve()
    w = World(args)
    failed = True
    try:
        for part in PARTS[args.part]:
            part(w)
        failed = False
    finally:
        w.stop()
        print(json.dumps({"passed": not failed, "steps": len(w.passed), "data": str(w.tmp)}))
        if not failed and not args.keep:
            import shutil
            shutil.rmtree(w.tmp)
    return 0


if __name__ == "__main__":
    sys.exit(main())
