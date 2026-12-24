#!/usr/bin/env python3
"""Deterministic Share Market golden-path evidence harness.

Runs a real Router and Client as separate processes, connects them through the
real SSH reverse tunnel, uses a loopback OpenAI-compatible provider fixture,
and records machine-readable evidence. Wallet funding is a direct SQL fixture
inside the disposable Router database and is explicitly marked contract-only;
no payment-rail verification is claimed.
"""
import argparse
import base64
from contextlib import ExitStack
import hashlib
import http.client
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

API_TOKEN_SECRET = "isolatedfixture"
# Argon2id encoding of API_TOKEN_SECRET using the Client's default parameters.
# This is a loopback-only fixture credential, not a production secret.
API_TOKEN_HASH = "$argon2id$v=19$m=19456,t=2,p=1$bG9vcGJhY2stYmVuY2gwMQ$RYx+55fSBP4F7II15ahV1YRdjenn2JfkboCTgkTv/5I"
MONEY_UNITS_PER_MINOR = 86_400
REPO_ROOT = Path(__file__).resolve().parents[2]
# TOKENSWITCH_ROUTER_ROOT points at a Router checkout whose directory has
# another name; otherwise look for a sibling tokenswitch-router checkout.
ROUTER_ROOT_CANDIDATES = [
    *([Path(os.environ["TOKENSWITCH_ROUTER_ROOT"])] if os.environ.get("TOKENSWITCH_ROUTER_ROOT") else []),
    REPO_ROOT.parent / "tokenswitch-router",
]
ROUTER_BIN_CANDIDATES = [root / "target" / "debug" / "tokenswitch-router" for root in ROUTER_ROOT_CANDIDATES]
DEFAULT_ROUTER_BIN = next((path for path in ROUTER_BIN_CANDIDATES if path.exists()), ROUTER_BIN_CANDIDATES[0])
DEFAULT_CLIENT_BIN = REPO_ROOT / "target" / "debug" / "tokenswitch-client"

TOKEN_SCOPES = [
    "share:read", "share:write", "share:invoke",
    "market:access:read", "market:access:write", "market:billing:settlement",
]


def reserve_port(stack):
    # Parallel scenarios spend time seeding the database before launching
    # Client. Keep its port bound until launch so another fixture cannot use
    # it for Router and answer Client's readiness probe.
    sock = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_STREAM))
    sock.bind(("127.0.0.1", 0))
    return sock, sock.getsockname()[1]


def sha256_b64(value):
    return base64.b64encode(hashlib.sha256(value.encode()).digest()).decode()


def file_sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def executable_evidence(path):
    resolved = Path(path).resolve()
    stat = resolved.stat()
    return {
        "path": str(resolved),
        "sha256": file_sha256(resolved),
        "sizeBytes": stat.st_size,
        "mtimeUtc": time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(stat.st_mtime)),
    }


def rfc3339_now():
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())


def rfc3339_future(seconds):
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime(time.time() + seconds))


class HarnessTerminated(Exception):
    pass


def raise_harness_terminated(signum, _frame):
    raise HarnessTerminated(f"received signal {signum}")


class Evidence:
    def __init__(self, path, token_market=False, moderation=False):
        self.path = Path(path)
        self.token_market = token_market
        self.moderation = moderation
        self.started_at = rfc3339_now()
        self.steps = []
        self.artifacts = {}
        self.classification = {
            "processTopology": "live_two_process_ssh_reverse_tunnel",
            "provider": "contract_only_loopback_fixture",
            "paymentFunding": "contract_only_direct_database_seed",
            "timeControl": "wall_clock" if token_market else "direct_database_fixture_time_adjustment",
        }

    def step(self, name, status="passed", **details):
        item = {"name": name, "status": status, "at": rfc3339_now()}
        item.update(details)
        self.steps.append(item)
        print(f"[{status}] {name}", flush=True)

    def artifact(self, key, value):
        self.artifacts[key] = value

    def write(self, outcome, error=None):
        doc = {
            "schema": ("tokenswitch.token-market-golden-path.v1" if self.token_market
                       else "tokenswitch.share-market-golden-path.v1"),
            "startedAt": self.started_at,
            "finishedAt": rfc3339_now(),
            "outcome": outcome,
            "classification": self.classification,
            "steps": self.steps,
            "artifacts": self.artifacts,
        }
        if self.moderation:
            doc["schema"] = "tokenswitch.moderation-feedback.v1"
            doc["classification"]["ingress"] = "token" if self.token_market else "share"
            doc["classification"]["timeControl"] = "wall_clock"
        if error:
            doc["error"] = str(error)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(doc, indent=2, sort_keys=True) + "\n")


class Http:
    def __init__(self, port, host="127.0.0.1"):
        self.port = port
        self.host = host

    def request(self, method, path, body=None, token=None, host=None, headers=None, timeout=15, ok=(200,)):
        conn = http.client.HTTPConnection(self.host, self.port, timeout=timeout)
        hdrs = {"Content-Type": "application/json"}
        if host:
            hdrs["Host"] = host
        if token:
            hdrs["Authorization"] = "Bearer " + token
        if headers:
            hdrs.update(headers)
        raw = None if body is None else json.dumps(body, separators=(",", ":"))
        try:
            conn.request(method, path, raw, hdrs)
            response = conn.getresponse()
            data = response.read()
            text = data.decode("utf-8", "replace")
            try:
                parsed = json.loads(text) if text else None
            except json.JSONDecodeError:
                parsed = {"raw": text}
            if response.status not in ok:
                raise RuntimeError(f"{method} {path} -> HTTP {response.status}: {text[:1000]}")
            return response.status, parsed, dict(response.getheaders())
        finally:
            conn.close()

    def get(self, path, **kw):
        return self.request("GET", path, **kw)

    def post(self, path, body=None, **kw):
        return self.request("POST", path, body if body is not None else {}, **kw)


class MockUpstream:
    def __init__(self):
        self.requests = []
        self.override_response = None
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), self.handler())
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def handler(self):
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                return

            def do_POST(self):
                length = int(self.headers.get("content-length", "0"))
                raw = self.rfile.read(length)
                outer.requests.append({
                    "path": self.path,
                    "authorizationPresent": bool(self.headers.get("authorization")),
                    "body": json.loads(raw.decode() or "{}"),
                })
                if self.path not in ("/v1/chat/completions", "/chat/completions"):
                    self.send_error(404)
                    return
                payload = {
                    "id": "chatcmpl-golden-fixture",
                    "object": "chat.completion",
                    "created": int(time.time()),
                    "model": "golden-fixture-model",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "golden-path-ok"},
                        "finish_reason": "stop",
                    }],
                    "usage": {"prompt_tokens": 17, "completion_tokens": 5, "total_tokens": 22},
                }
                if outer.override_response is not None:
                    outer.override_response(self, payload)
                    return
                data = json.dumps(payload).encode()
                self.send_response(200)
                self.send_header("content-type", "application/json")
                self.send_header("content-length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        return Handler

    def start(self):
        self.thread.start()

    def stop(self):
        self.server.shutdown()
        self.server.server_close()


class Proc:
    def __init__(self, argv, env, cwd, log):
        log.parent.mkdir(parents=True, exist_ok=True)
        self.log_path = log
        self.log_file = log.open("ab")
        self.proc = subprocess.Popen(argv, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                                     stdout=self.log_file, stderr=subprocess.STDOUT,
                                     start_new_session=True)

    def poll(self):
        return self.proc.poll()

    def stop(self):
        if self.proc.poll() is None:
            try:
                os.killpg(self.proc.pid, signal.SIGTERM)
                self.proc.wait(timeout=8)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                try:
                    os.killpg(self.proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                self.proc.wait(timeout=8)
        self.log_file.close()


def wait_http(http, path, proc, host=None, timeout=60):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        if proc and proc.poll() is not None:
            raise RuntimeError(f"process exited during startup: {proc.log_path}")
        try:
            status, body, _ = http.get(path, host=host, ok=(200, 204, 401, 403, 404))
            if status in (200, 204, 401, 403, 404):
                return status, body
        except Exception as exc:
            last = exc
        time.sleep(0.15)
    raise RuntimeError(f"timeout waiting for {path}: {last}")


def connect_db(path):
    conn = sqlite3.connect(path)
    # Router migrations use SQLite's unixepoch(); some Python builds link an
    # older SQLite. Supply the same scalar function for fixture-only SQL.
    conn.create_function("unixepoch", 0, lambda: int(time.time()))
    return conn


def table_columns(conn, table):
    return [row[1] for row in conn.execute(f"PRAGMA table_info({table})")]


def insert_dynamic(conn, table, values):
    cols = table_columns(conn, table)
    use = {k: v for k, v in values.items() if k in cols}
    missing = [k for k in values if k not in cols]
    if missing:
        print(f"note: {table} does not have columns {missing}")
    names = list(use)
    conn.execute(
        f"INSERT INTO {table} ({','.join(names)}) VALUES ({','.join('?' for _ in names)})",
        [use[name] for name in names],
    )


def seed_router_users(db_path, seller_email, buyer_email, include_owner=False, finance=None):
    now = rfc3339_now()
    result = {}
    with connect_db(db_path) as conn:
        accounts = [("seller", seller_email), ("buyer", buyer_email)]
        if include_owner:
            accounts.append(("owner", "owner@example.test"))
        for label, email in accounts:
            user_id = str(uuid.uuid5(uuid.NAMESPACE_URL, f"golden-user:{email}"))
            access = f"gpa_{label}_{secrets.token_urlsafe(24)}"
            refresh = f"gpr_{label}_{secrets.token_urlsafe(30)}"
            api_token = f"ccrt_golden_{label}_{secrets.token_urlsafe(24)}"
            insert_dynamic(conn, "users", {
                "id": user_id,
                "email_normalized": email,
                "status": "active",
                "public_stats_enabled": 1,
                "created_at": now,
                "last_login_at": now,
                "email_verified_at": now,
                "auth_version": 1,
            })
            device = str(uuid.uuid5(uuid.NAMESPACE_URL, f"golden-device:{email}"))
            public_key = base64.b64encode(hashlib.sha256(device.encode()).digest()).decode()
            if label == "owner" and finance is not None:
                public_key = finance.register(conn, user_id, device, now)
            insert_dynamic(conn, "auth_devices", {
                "id": device,
                "public_key": public_key,
                "kind": "service",
                "platform": "golden-path-fixture",
                "app_version": "0",
                "status": "active",
                "created_at": now,
                "last_seen_at": now,
            })
            insert_dynamic(conn, "user_sessions", {
                "id": str(uuid.uuid4()),
                "user_id": user_id,
                "auth_source_kind": "auth_device",
                "auth_source_id": device,
                "access_token_hash": sha256_b64(access),
                "refresh_token_hash": sha256_b64(refresh),
                "access_expires_at": rfc3339_future(6 * 3600),
                "refresh_expires_at": rfc3339_future(30 * 24 * 3600),
                "revoked_at": None,
                "rotated_at": None,
                "created_at": now,
                "last_used_at": now,
                "auth_version": 1,
                "auth_method": "password",
                "authenticated_at": now,
                "email_authenticated_at": now,
                "login_event_id": str(uuid.uuid4()),
            })
            insert_dynamic(conn, "user_api_tokens", {
                "id": str(uuid.uuid4()),
                "user_id": user_id,
                "name": "default",
                "token_hash": sha256_b64(api_token),
                "token_prefix": api_token[:14],
                "token_plaintext": api_token,
                "scopes_json": json.dumps(TOKEN_SCOPES),
                "created_at": now,
                "last_used_at": None,
                "reset_at": None,
                "revoked_at": None,
            })
            result[label] = {"userId": user_id, "email": email, "accessToken": access, "apiToken": api_token}
        conn.commit()
    return result


def seed_wallet(conn, user_id, amount_minor, order_id):
    """Insert a balanced fixture top-up directly. This is funding setup, not payment proof."""
    now = rfc3339_now()
    units = amount_minor * MONEY_UNITS_PER_MINOR
    journal = "golden-topup-journal-" + user_id[:8] + "-" + hashlib.sha256(order_id.encode()).hexdigest()[:12]
    conn.execute(
        "INSERT INTO market_wallet_accounts (user_id,asset_code,posted_units,held_units,version,created_at,updated_at) "
        "VALUES (?1,'USD',?2,0,1,?3,?3) "
        "ON CONFLICT(user_id,asset_code) DO UPDATE SET posted_units=posted_units+?2,version=version+1,updated_at=?3",
        (user_id, units, now),
    )
    insert_dynamic(conn, "market_journal_transactions", {
        "id": journal, "source_kind": "golden_fixture_topup", "source_id": order_id,
        "action": "credit", "asset_code": "USD", "fingerprint": order_id, "created_at": now,
    })
    for suffix, kind, subject, signed in (
        ("clearing", "owner_clearing", "owner", units),
        ("wallet", "wallet_available", user_id, -units),
    ):
        insert_dynamic(conn, "market_journal_postings", {
            "id": f"{journal}-{suffix}", "journal_id": journal, "account_kind": kind,
            "subject_id": subject, "asset_code": "USD", "signed_units": signed, "created_at": now,
        })
    insert_dynamic(conn, "market_journal_seals", {
        "journal_id": journal, "posting_count": 2, "sealed_at": now,
    })


def debit_wallet_fixture(conn, user_id, amount_units, order_id):
    """Balanced fixture withdrawal used only to create an empty buyer wallet."""
    if amount_units <= 0:
        raise RuntimeError("fixture withdrawal amount must be positive")
    now = rfc3339_now()
    journal = "golden-debit-journal-" + user_id[:8] + "-" + order_id.rsplit("-", 1)[-1]
    insert_dynamic(conn, "market_journal_transactions", {
        "id": journal, "source_kind": "golden_fixture_withdrawal", "source_id": order_id,
        "action": "debit", "asset_code": "USD", "fingerprint": order_id, "created_at": now,
    })
    for suffix, kind, subject, signed in (
        ("wallet", "wallet_available", user_id, amount_units),
        ("clearing", "owner_clearing", "owner", -amount_units),
    ):
        insert_dynamic(conn, "market_journal_postings", {
            "id": f"{journal}-{suffix}", "journal_id": journal, "account_kind": kind,
            "subject_id": subject, "asset_code": "USD", "signed_units": signed, "created_at": now,
        })
    insert_dynamic(conn, "market_journal_seals", {
        "journal_id": journal, "posting_count": 2, "sealed_at": now,
    })
    changed = conn.execute(
        "UPDATE market_wallet_accounts SET posted_units=posted_units-?2,version=version+1,updated_at=?3 "
        "WHERE user_id=?1 AND asset_code='USD' AND posted_units-held_units>=?2",
        (user_id, amount_units, now),
    ).rowcount
    if changed != 1:
        raise RuntimeError("fixture withdrawal could not debit buyer wallet")


def release_hold_fixture(conn, hold_id, amount_units, order_id):
    """Journal-coherent fixture release of reserved-but-unserved budget.

    This mirrors the ledger shape of release_hold_tx. It is used only to compress
    hours of metered budget consumption into a deterministic harness step; it
    never fabricates delivery or Provider income.
    """
    if amount_units <= 0:
        return 0
    row = conn.execute(
        "SELECT user_id,remaining_units,status FROM market_wallet_holds WHERE id=?",
        (hold_id,),
    ).fetchone()
    if not row:
        raise RuntimeError("fixture release hold is missing")
    user_id, remaining, status = row
    if status != "active" or amount_units >= int(remaining):
        raise RuntimeError(f"fixture release would invalidate the active hold: {row} amount={amount_units}")
    now = rfc3339_now()
    journal = "golden-release-journal-" + hashlib.sha256(order_id.encode()).hexdigest()[:16]
    insert_dynamic(conn, "market_journal_transactions", {
        "id": journal, "source_kind": "golden_fixture_budget_release", "source_id": order_id,
        "action": "release", "asset_code": "USD", "fingerprint": order_id, "created_at": now,
    })
    for suffix, kind, subject, signed in (
        ("held", "wallet_held", user_id, amount_units),
        ("wallet", "wallet_available", user_id, -amount_units),
    ):
        insert_dynamic(conn, "market_journal_postings", {
            "id": f"{journal}-{suffix}", "journal_id": journal, "account_kind": kind,
            "subject_id": subject, "asset_code": "USD", "signed_units": signed, "created_at": now,
        })
    insert_dynamic(conn, "market_journal_seals", {
        "journal_id": journal, "posting_count": 2, "sealed_at": now,
    })
    changed = conn.execute(
        "UPDATE market_wallet_holds SET remaining_units=remaining_units-?2,updated_at=?3 "
        "WHERE id=?1 AND status='active' AND remaining_units>?2",
        (hold_id, amount_units, now),
    ).rowcount
    if changed != 1:
        raise RuntimeError("fixture release could not reduce reserved budget")
    changed = conn.execute(
        "UPDATE market_wallet_accounts SET held_units=held_units-?2,version=version+1,updated_at=?3 "
        "WHERE user_id=?1 AND asset_code='USD' AND held_units>=?2",
        (user_id, amount_units, now),
    ).rowcount
    if changed != 1:
        raise RuntimeError("fixture release could not unfreeze buyer wallet")
    return amount_units


def sql_rows(db_path, query, args=()):
    with connect_db(db_path) as conn:
        conn.row_factory = sqlite3.Row
        return [dict(row) for row in conn.execute(query, args)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--router-bin", type=Path, default=DEFAULT_ROUTER_BIN)
    parser.add_argument("--client-bin", type=Path, default=DEFAULT_CLIENT_BIN)
    parser.add_argument("--evidence", type=Path)
    parser.add_argument("--keep", action="store_true")
    parser.add_argument("--moderation-feedback", action="store_true",
                        help="Run the isolated policy scenario on the selected market and write separate evidence")
    parser.add_argument("--token-market", action="store_true",
                        help="Run the metered Responses scenario instead of the seat rental scenario")
    parser.add_argument("--token-market-soak-seconds", type=int, default=0,
                        help="Exercise the disposable Token Market stack at 45 requests/min, then twice that for a minute")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--token-market-api", choices=["messages", "chat", "gemini", "chat-bridge", "responses-bridge"],
                       help="Test a buyer API or either direction of Client Chat/Responses adaptation with synthetic payments")
    modes.add_argument("--token-market-shadow", action="store_true",
                       help="Require old and new charges to agree on a repeatable stream and document sample")
    modes.add_argument("--token-market-recovery", action="store_true",
                       help="Crash only the disposable Router and verify recovery, then withdraw offline")
    modes.add_argument("--token-market-legacy-client", action="store_true",
                       help="Require ordinary Share success and exclusion of a pre-v16 client")
    args = parser.parse_args()
    if (args.token_market_api or args.token_market_shadow or args.token_market_recovery
            or args.token_market_legacy_client) and (
            not args.token_market or args.moderation_feedback or args.token_market_soak_seconds):
        parser.error("Shadow, recovery and legacy checks require --token-market alone")
    if args.token_market_soak_seconds and (not args.token_market or args.moderation_feedback
                                          or not 10 <= args.token_market_soak_seconds <= 7200):
        parser.error("Token Market soak requires --token-market alone and a duration of 10..7200 seconds")
    signal.signal(signal.SIGTERM, raise_harness_terminated)
    signal.signal(signal.SIGINT, raise_harness_terminated)
    if args.evidence is None:
        kind = "token" if args.token_market else "share"
        scenario = "moderation-feedback" if args.moderation_feedback else "market-golden-path"
        args.evidence = Path(f"/tmp/{kind}-{scenario}-evidence.json")
    evidence = Evidence(args.evidence, args.token_market, args.moderation_feedback)
    if args.moderation_feedback:
        import moderation_feedback
        evidence.artifact("moderation", executable_evidence(Path(moderation_feedback.__file__)))
    procs = []
    reservations = ExitStack()
    if args.token_market:
        import token_market_scenario as market
        evidence.artifact("scenario", executable_evidence(Path(market.__file__)))
        upstream = market.ResponsesFixture()
    else:
        upstream = MockUpstream()
    tmp = Path(tempfile.mkdtemp(prefix="share-market-golden-"))
    try:
        if not args.router_bin.exists() or not args.client_bin.exists():
            raise RuntimeError("router or client binary missing")
        evidence.artifact("executables", {
            "harness": executable_evidence(Path(__file__).resolve()),
            "router": executable_evidence(args.router_bin),
            "client": executable_evidence(args.client_bin),
        })
        upstream.start()
        evidence.artifact("mockUpstreamPort", upstream.port)
        api_socket, api_port = reserve_port(reservations)
        ssh_socket, ssh_port = reserve_port(reservations)
        client_socket, client_port = reserve_port(reservations)
        _, egress_blackhole_port = reserve_port(reservations)
        home = tmp / "home"
        router_root = tmp / "router-data"
        client_home = tmp / "client-home"
        for path in (home, router_root, client_home):
            path.mkdir(mode=0o700, parents=True, exist_ok=True)
        db = router_root / "tokenswitch-router.db"
        router_conf_dir = home / ".tokenswitch-router"
        router_conf_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        router_env_file = router_conf_dir / ".env"
        router_env_file.write_text("".join(f"TOKENSWITCH_ROUTER_{k}={v}\n" for k, v in {
            "TUNNEL_DOMAIN": f"localhost:{api_port}",
            "SSH_PUBLIC_ADDR": f"127.0.0.1:{ssh_port}",
            "API_ADDR": f"127.0.0.1:{api_port}",
            "SSH_ADDR": f"127.0.0.1:{ssh_port}",
            "USE_LOCALHOST": "true",
            "DATA_DIR": router_root,
            "DB_PATH": db,
            "RESEND_API_KEY": "re_loopback_fixture",
            "OWNER_EMAIL": "owner@example.test",
            "ADMIN_EMAILS": "owner@example.test",
            "CLIENT_EMAIL_NOTIFICATIONS_ENABLED": "false",
            "DEV_AUTH_BYPASS": "false",
        }.items()))
        os.chmod(router_env_file, 0o600)
        env_router = dict(os.environ)
        env_router.update({
            "HOME": str(home), "RUST_LOG": "info",
            "TOKENSWITCH_ROUTER_TUNNEL_DOMAIN": f"localhost:{api_port}",
            "TOKENSWITCH_ROUTER_SSH_PUBLIC_ADDR": f"127.0.0.1:{ssh_port}",
            "TOKENSWITCH_ROUTER_API_ADDR": f"127.0.0.1:{api_port}",
            "TOKENSWITCH_ROUTER_SSH_ADDR": f"127.0.0.1:{ssh_port}",
            "TOKENSWITCH_ROUTER_USE_LOCALHOST": "true",
            "TOKENSWITCH_ROUTER_DATA_DIR": str(router_root),
            "TOKENSWITCH_ROUTER_DB_PATH": str(db),
            "TOKENSWITCH_ROUTER_RESEND_API_KEY": "re_loopback_fixture",
            "TOKENSWITCH_ROUTER_OWNER_EMAIL": "owner@example.test",
            "TOKENSWITCH_ROUTER_ADMIN_EMAILS": "owner@example.test",
            "TOKENSWITCH_ROUTER_CLIENT_EMAIL_NOTIFICATIONS_ENABLED": "false",
            "TOKENSWITCH_ROUTER_DEV_AUTH_BYPASS": "false",
            # The harness must be offline-deterministic. Startup requires a
            # syntactically valid Resend key, but all HTTPS egress from Router
            # is sent to a reserved, non-listening port so the fixture cannot call
            # the real email provider.
            "HTTPS_PROXY": f"http://127.0.0.1:{egress_blackhole_port}",
            "https_proxy": f"http://127.0.0.1:{egress_blackhole_port}",
        })
        if args.token_market:
            env_router["TOKENSWITCH_MARKET_EVIDENCE"] = "shadow" if args.token_market_shadow else "strict"
        api_socket.close()
        ssh_socket.close()
        router = Proc([str(args.router_bin)], env_router, tmp, tmp / "router.log")
        procs.append(router)
        router_http = Http(api_port)
        wait_http(router_http, "/v1/healthz", router, host=f"localhost:{api_port}")
        evidence.step("router_started", apiPort=api_port, sshPort=ssh_port, clientPort=client_port,
                      externalEgress="blocked_by_loopback_proxy_fixture")

        seller_email = "seller@example.test"
        buyer_email = "buyer@example.test"
        finance = market.FixtureOwner() if args.token_market else None
        users = seed_router_users(db, seller_email, buyer_email,
                                  include_owner=args.moderation_feedback or args.token_market, finance=finance)
        with connect_db(db) as conn:
            seed_wallet(conn, users["buyer"]["userId"], 5000 if args.token_market_soak_seconds else 150,
                        "golden-buyer-funding")
            if args.token_market:
                seed_wallet(conn, users["seller"]["userId"], 20, "secondary-buyer-funding")
            now = rfc3339_now()
            seller_user = users["seller"]["userId"]
            provider_profile = "mp_golden_seller"
            insert_dynamic(conn, "market_provider_profiles", {
                "id": provider_profile, "user_id": seller_user, "canonical_email": seller_email,
                "display_name": "Golden Seller", "claim_state": "claimed", "status": "active",
                "created_at": now, "updated_at": now, "claimed_at": now,
            })
            for kind, value in (("user_id", seller_user), ("email", seller_email)):
                insert_dynamic(conn, "market_provider_aliases", {
                    "market_provider_id": provider_profile, "alias_kind": kind,
                    "alias_value": value, "created_at": now,
                })
            conn.commit()
        evidence.step("router_fixture_users_and_funding_seeded", funding="contract_only_direct_database_seed", providerIdentity="contract_only_direct_database_seed")
        evidence.artifact("users", {k: {"email": v["email"], "userId": v["userId"]} for k, v in users.items()})

        client_env = dict(os.environ)
        client_env.update({"HOME": str(client_home), "RUST_LOG": "info"})
        if args.token_market or args.moderation_feedback:
            client_env.update({"HTTPS_PROXY": env_router["HTTPS_PROXY"], "https_proxy": env_router["https_proxy"]})
        init_log = (tmp / "client-init.log").open("ab")
        init_cmd = [str(args.client_bin), "init", "--router-url", f"http://localhost:{api_port}",
                    "--owner-email", seller_email, "--client-subdomain", "goldennode",
                    "--no-password", "--force"]
        init = subprocess.run(init_cmd, env=client_env, cwd=tmp, stdout=init_log, stderr=subprocess.STDOUT, timeout=90)
        init_log.close()
        if init.returncode:
            raise RuntimeError(f"client init failed; see {tmp/'client-init.log'}")
        server_json = client_home / ".tokenswitch-client" / "server.json"
        data = json.loads(server_json.read_text())
        data.setdefault("auth", {})["apiTokenHash"] = API_TOKEN_HASH
        server_json.write_text(json.dumps(data))
        installation_id = data["router"]["identity"]["installationId"]
        evidence.step("client_registered_with_router", installationId=installation_id)

        # A fixture-only bootstrap normally performs owner activation through Router
        # signed email flows. For this isolated run, finalize the pending owner claim
        # directly in the disposable Router DB; the tunnel and market paths remain real.
        with connect_db(db) as conn:
            now = rfc3339_now()
            conn.execute("UPDATE installations SET owner_email=?, owner_verified_at=?, client_activated_at=? WHERE id=?",
                         (seller_email, now, now, installation_id))
            conn.execute("DELETE FROM client_owner_claims WHERE installation_id=? AND state='pending'", (installation_id,))
            conn.commit()
        evidence.step("client_owner_activation_fixture_applied", boundary="activation_only;not_payment_or_market_logic")

        client_socket.close()
        client = Proc([str(args.client_bin), "--host", "127.0.0.1", "--port", str(client_port)], client_env, tmp, tmp / "client.log")
        procs.append(client)
        client_http = Http(client_port)
        wait_http(client_http, "/ready", client)
        status, login, _ = client_http.post("/api/auth/login", {"method": "api_token", "apiToken": API_TOKEN_SECRET})
        client_token = login["token"]
        evidence.step("client_started_and_api_token_login")

        # Configure a deterministic custom HTTP provider fixture.
        endpoint = f"http://127.0.0.1:{upstream.port}/v1"
        provider_body = {
            "app": "codex",
            "profileId": "codex.custom_http",
            "customBinding": {"upstreamProtocol": "open_ai_chat", "authScheme": "bearer"},
            "provider": {
                "id": "golden-provider",
                "name": "Golden loopback provider",
                "settingsConfig": {
                    "env": {"OPENAI_BASE_URL": endpoint, "OPENAI_MODEL": "golden-fixture-model"},
                    "modelMapping": {"mode": "single", "upstreamModel": "golden-fixture-model"},
                },
            },
            "credentialPatches": {"/settingsConfig/apiKey": {"action": "replace", "value": "loopback-provider-key"}},
        }
        if args.token_market:
            provider_body["customBinding"]["upstreamProtocol"] = "open_ai_responses"
            settings = provider_body["provider"]["settingsConfig"]
            settings["env"]["OPENAI_MODEL"] = settings["modelMapping"]["upstreamModel"] = market.MODEL
            if args.token_market_api:
                upstream.configure(provider_body, args.token_market_api)
        status, provider, _ = client_http.post("/api/providers", provider_body, token=client_token, ok=(200, 201))
        stored = provider.get("stored", provider)
        provider_id = stored.get("id") or stored.get("provider", {}).get("id") or "golden-provider"
        evidence.step("provider_configured", providerId=provider_id, provider="contract_only_loopback_fixture")

        share_id = "golden-share"
        share_body = {
            "id": share_id, "app": "codex", "providerId": provider_id, "providerType": "codex",
            "displayName": "Golden Share", "status": "active", "enabled": True,
            "autoStart": True, "tunnelSubdomain": "goldenshare",
            "parallelLimit": 2,
        }
        if args.token_market_api:
            share_body.update(app=provider_body["app"], providerType=provider_body["app"])
        status, share, _ = client_http.post("/api/shares", share_body, token=client_token, ok=(200, 201))
        evidence.step("share_created", shareId=share_id)
        status, tunnel, _ = client_http.post(f"/api/shares/{share_id}/tunnel/start", {}, token=client_token, ok=(200, 201, 202, 409))
        evidence.step("share_tunnel_start_requested", response=tunnel)

        # Wait until Router has an active route and the synced Share is visible.
        deadline = time.monotonic() + 60
        share_row = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, "SELECT share_id,installation_id,subdomain,owner_email,enabled_codex FROM shares WHERE share_id=?", (share_id,))
            if rows:
                share_row = rows[0]
                break
            time.sleep(0.25)
        if not share_row:
            raise RuntimeError("share did not sync to Router; inspect client/router logs")
        evidence.step("share_synced_to_router", row=share_row)

        seller_access = users["seller"]["accessToken"]
        buyer_access = users["buyer"]["accessToken"]
        if args.token_market:
            def recover(step):
                nonlocal router, client
                if step == "client_offline":
                    client.stop()
                elif step == "client_online":
                    client = Proc([str(args.client_bin), "--host", "127.0.0.1", "--port", str(client_port)],
                                  client_env, tmp, tmp / "client.log")
                    procs.append(client)
                    wait_http(client_http, "/ready", client)
                elif step == "router_crash":
                    # Exact child handle, fresh temporary data directory. Never
                    # look up a PID by command name or touch a system service.
                    router.proc.kill()
                    router.proc.wait(timeout=8)
                    router.stop()
                    router = Proc([str(args.router_bin)], env_router, tmp, tmp / "router.log")
                    procs.append(router)
                    wait_http(router_http, "/v1/healthz", router, host=f"localhost:{api_port}")
                else:
                    raise ValueError("invalid recovery step")

            market.verify(router_http, db, users, share_row, upstream, evidence, client_http, client_token,
                          moderation_only=args.moderation_feedback, soak_seconds=args.token_market_soak_seconds,
                          recover=recover if args.token_market_recovery else None, finance=finance,
                          legacy=args.token_market_legacy_client, shadow=args.token_market_shadow)
            evidence.write("passed")
            return 0
        listing_body = {"shareId": share_id, "seats": [
            {
                "parallelLimit": 1, "tokenLimit": 100000, "tokenPeriod": "lifetime",
                "cyclePriceMinor": 100, "currency": "USD", "trialHours": 0,
                "earlyTermination": "allowed", "terminationRateBps": None,
            },
            {
                "parallelLimit": 1, "tokenLimit": 100000, "tokenPeriod": "lifetime",
                "dailyRateMinor": 100, "currency": "USD", "trialHours": 0,
                "earlyTermination": "allowed", "terminationRateBps": None,
            },
        ]}
        deadline = time.monotonic() + 75
        listing = None
        publish_attempts = 0
        while time.monotonic() < deadline:
            publish_attempts += 1
            status, candidate, _ = router_http.post("/v1/share-market/listings", listing_body, token=seller_access,
                                                    host=f"localhost:{api_port}", ok=(200, 201, 409))
            if status in (200, 201):
                listing = candidate
                break
            if candidate.get("code") != "share_market_runtime_sync_required":
                raise RuntimeError(f"listing creation failed: HTTP {status} {candidate}")
            time.sleep(1)
        if listing is None:
            raise RuntimeError("Share route did not become online before publishing timeout")
        listing_id = listing["listingId"]
        evidence.step("share_market_listing_created", listingId=listing_id, publishAttempts=publish_attempts)
        rows = sql_rows(db, "SELECT id,status,offer_revision,cycle_price_minor,daily_rate_minor FROM share_market_seats WHERE listing_id=? ORDER BY position", (listing_id,))
        monthly_rows = [row for row in rows if row.get("cycle_price_minor") == 100]
        metered_rows = [row for row in rows if row.get("daily_rate_minor") == 100]
        if not monthly_rows or not metered_rows:
            raise RuntimeError(f"listing did not create monthly and metered seats: {rows}")
        seat = monthly_rows[0]
        metered_seat = metered_rows[0]
        evidence.step("share_market_seat_created", seat=seat, meteredSeat=metered_seat)

        # Paid inventory is whitelist-gated. Exercise the real buyer request
        # and seller approval control-plane workflow before quoting.
        status, access_request, _ = router_http.post(
            "/v1/market-access/requests", {"targetKind": "share_seat", "targetId": seat["id"]},
            token=buyer_access, host=f"localhost:{api_port}", ok=(200, 201),
        )
        access_id = access_request["id"]
        access_revision = access_request["revision"]
        evidence.step("market_access_requested", requestId=access_id)
        status, approved, _ = router_http.post(
            f"/v1/market-access/requests/{access_id}/approve", {"expectedRevision": access_revision},
            token=seller_access, host=f"localhost:{api_port}", ok=(200, 201),
        )
        evidence.step("market_access_approved", requestId=access_id)

        status, quote, _ = router_http.post(f"/v1/share-market/seats/{seat['id']}/quote", {}, token=buyer_access,
                                            host=f"localhost:{api_port}", ok=(200, 201))
        evidence.step("rent_quote_created", quoteId=quote.get("quoteId") or quote.get("id"))
        quote_id = quote.get("quoteId") or quote.get("id")
        rent_body = {"quoteId": quote_id, "idempotencyKey": "golden-rent-" + secrets.token_hex(8),
                     "autoRenew": False, "afterTrial": "continue"}
        status, rent, _ = router_http.post(f"/v1/share-market/seats/{seat['id']}/rent", rent_body, token=buyer_access,
                                           host=f"localhost:{api_port}", ok=(200, 201, 202))
        subscription_id = rent["subscriptionId"]
        evidence.step("rent_committed", subscriptionId=subscription_id, state=rent.get("state"))

        # Wait for managed grant ACK and active subscription.
        deadline = time.monotonic() + 90
        sub = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, "SELECT id,status,activated_at FROM share_market_subscriptions WHERE id=?", (subscription_id,))
            if rows and rows[0]["status"] in ("active_free", "active_postpaid", "active_prepaid"):
                sub = rows[0]
                break
            time.sleep(0.5)
        if not sub:
            rows = sql_rows(db, "SELECT * FROM share_market_subscriptions WHERE id=?", (subscription_id,))
            raise RuntimeError(f"subscription did not activate: {rows}")
        evidence.step("managed_grant_applied_and_subscription_active", subscription=sub)

        # Invoke through the public Share route using the buyer's Router API token.
        invoke_host = f"{share_row['subdomain']}.localhost:{api_port}"
        invoke_body = {"model": "golden-fixture-model", "messages": [{"role": "user", "content": "say ok"}], "stream": False}
        status, invocation, _ = router_http.post("/v1/chat/completions", invoke_body,
                                                 token=users["buyer"]["apiToken"], host=invoke_host, timeout=30)
        if invocation.get("choices", [{}])[0].get("message", {}).get("content") != "golden-path-ok":
            raise RuntimeError(f"unexpected invocation response: {invocation}")
        evidence.step("buyer_invocation_through_router_tunnel", upstreamRequests=len(upstream.requests))
        if args.moderation_feedback:
            moderation_feedback.verify_share(router_http, users, upstream, evidence, invoke_host, invoke_body)
            evidence.write("passed")
            return 0

        # Usage evidence is deliberately separated from billing evidence. For a
        # prepaid calendar-month seat, exact token usage is a fulfilment fact in
        # share_request_logs; it is not a metered billing posting batch.
        deadline = time.monotonic() + 30
        usage_rows = []
        while time.monotonic() < deadline:
            usage_rows = sql_rows(db, """
                SELECT request_id,share_id,user_email,status_code,usage_state,
                       input_tokens,output_tokens,quota_tokens,created_at,service_terminal_json
                FROM share_request_logs
                WHERE share_id=? AND user_email=?
                ORDER BY created_at DESC LIMIT 5
            """, (share_id, buyer_email))
            if usage_rows:
                break
            time.sleep(0.5)
        if not usage_rows:
            raise RuntimeError("buyer invocation did not produce a Router share_request_logs usage fact")
        usage = usage_rows[0]
        if not (
            usage["status_code"] == 200
            and usage["usage_state"] == "observed"
            and usage["input_tokens"] == 17
            and usage["output_tokens"] == 5
            and usage["quota_tokens"] == 22
        ):
            raise RuntimeError(f"unexpected usage fact: {usage}")
        evidence.step("usage_fact_observed", usage=usage,
                      evidenceKind="fulfilment_fact_not_metered_posting")

        # Keep the paid service running long enough for at least one real
        # five-second wallet-delivery tick. Terminating earlier is a valid
        # zero-delivery edge case, but it is not the golden path this harness
        # is meant to prove.
        deadline = time.monotonic() + 60
        first_slice = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, """
                SELECT slice.id,slice.started_at,slice.ended_at,slice.amount_units
                FROM market_delivery_slices slice
                JOIN market_platform_contracts contract ON contract.id=slice.contract_id
                WHERE contract.product_kind='share' AND contract.product_ref=?
                ORDER BY slice.started_at LIMIT 1
            """, (subscription_id,))
            if rows and rows[0]["amount_units"] > 0:
                first_slice = rows[0]
                break
            time.sleep(0.5)
        if not first_slice:
            raise RuntimeError("no positive delivery slice appeared before revoke")
        evidence.step("first_delivery_slice_observed_before_revoke", deliverySlice=first_slice)

        # Exercise revoke path and confirm the authorization is retired fail-closed.
        status, release, _ = router_http.post(f"/v1/share-market/subscriptions/{subscription_id}/force-revoke",
                                              {"denyFutureAccess": False}, token=seller_access,
                                              host=f"localhost:{api_port}", ok=(200, 202))
        evidence.step("force_revoke_requested", response=release)
        deadline = time.monotonic() + 90
        final = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, "SELECT id,status,released_at,release_reason FROM share_market_subscriptions WHERE id=?",
                            (subscription_id,))
            if rows and rows[0]["status"] in ("released", "revoked", "expired", "terminated"):
                final = rows[0]
                break
            time.sleep(0.5)
        if not final:
            rows = sql_rows(db, "SELECT id,status,released_at,release_reason FROM share_market_subscriptions WHERE id=?",
                            (subscription_id,))
            raise RuntimeError(f"subscription did not reach a terminal state after revoke: {rows}")
        evidence.step("subscription_terminal_after_revoke", subscription=final)

        # Settlement evidence: the isolated disposable database contains only
        # this scenario, so inspect the exact platform contract, period,
        # monthly refund segments and delivery slices created by the workers.
        contracts = sql_rows(db, """
            SELECT id,product_kind,product_ref,buyer_user_id,provider_user_id,billing_model,
                   cycle_price_minor,status,activated_at,paid_started_at,last_evaluated_at,ended_at
            FROM market_platform_contracts WHERE product_kind='share' AND product_ref=?
        """, (subscription_id,))
        if len(contracts) != 1:
            raise RuntimeError(f"expected one platform contract, got {contracts}")
        contract = contracts[0]
        periods = sql_rows(db, """
            SELECT id,contract_id,sequence,period_start,period_end,amount_units,fulfilled_units,
                   refunded_units,status,debited_at
            FROM market_platform_periods WHERE contract_id=? ORDER BY sequence
        """, (contract["id"],))
        if len(periods) != 1 or periods[0]["status"] != "closed":
            raise RuntimeError(f"platform period did not close exactly once: {periods}")
        period = periods[0]
        segments = sql_rows(db, """
            SELECT id,started_at,ended_at,service_available,amount_units,journal_id
            FROM market_platform_monthly_segments WHERE period_id=? ORDER BY started_at
        """, (period["id"],))
        slices = sql_rows(db, """
            SELECT id,started_at,ended_at,amount_units,debit_journal_id,earning_journal_id
            FROM market_delivery_slices WHERE contract_id=? ORDER BY started_at
        """, (contract["id"],))
        slice_units = sum(row["amount_units"] for row in slices)
        refund_units = sum(row["amount_units"] for row in segments if not row["service_available"])
        if slice_units != period["fulfilled_units"]:
            raise RuntimeError(f"delivery slices do not equal fulfilled units: slices={slice_units} period={period}")
        if refund_units != period["refunded_units"]:
            raise RuntimeError(f"monthly segments do not equal refunded units: segments={refund_units} period={period}")
        if period["amount_units"] != period["fulfilled_units"] + period["refunded_units"]:
            raise RuntimeError(f"platform period is not conserved: {period}")
        evidence.step("termination_settlement_conserved",
                      contract=contract, period=period,
                      monthlyRefundSegments=segments, deliverySlices=slices,
                      invariant="amount_units == fulfilled_units + refunded_units")

        lots = sql_rows(db, """
            SELECT id,provider_user_id,buyer_user_id,amount_units,commission_units,net_amount_units,
                   reversed_units,unlocked_units,held_units,converted_units,fulfilled_at,unlock_at,disputed
            FROM market_provider_earning_lots
            WHERE provider_user_id=? AND buyer_user_id=?
            ORDER BY created_at
        """, (users["seller"]["userId"], users["buyer"]["userId"]))
        if len(lots) != 1:
            raise RuntimeError(f"expected one provider earning lot, got {lots}")
        lot = lots[0]
        if lot["amount_units"] != slice_units or lot["net_amount_units"] != lot["amount_units"] - lot["commission_units"]:
            raise RuntimeError(f"provider earning lot does not match delivery/commission evidence: {lot}")
        evidence.step("provider_income_lot_created", earningLot=lot,
                      maturityBoundary="unlock_at is fulfilled_at plus the platform settlement delay")

        # Time control fixture: move only the maturity timestamp in the isolated
        # database. Unlocking, allocation, conversion evidence validation and the
        # final wallet credit are still performed by the real Router workers.
        matured_at = rfc3339_now()
        with connect_db(db) as conn:
            conn.execute("UPDATE market_provider_earning_lots SET unlock_at=? WHERE id=?",
                         (matured_at, lot["id"]))
            conn.commit()
        evidence.step("earning_maturity_time_fixture_applied", earningLotId=lot["id"], unlockAtFixture=matured_at,
                      boundary="timestamp_fixture_only;real_workers_perform_unlock_conversion_and_wallet_credit")

        deadline = time.monotonic() + 75
        conversion = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, """
                SELECT c.id,c.user_id,c.quote_id,c.amount_units,c.terms_version,c.journal_id,c.created_at,c.automatic,
                       EXISTS(SELECT 1 FROM market_verified_earning_conversion_evidence v WHERE v.id=c.id) AS evidence_valid
                FROM market_earning_wallet_conversions c
                WHERE c.user_id=? ORDER BY c.created_at DESC LIMIT 1
            """, (users["seller"]["userId"],))
            if rows and rows[0]["evidence_valid"]:
                conversion = rows[0]
                break
            time.sleep(1)
        if not conversion:
            rows = sql_rows(db, "SELECT * FROM market_earning_wallet_conversions WHERE user_id=?", (users["seller"]["userId"],))
            raise RuntimeError(f"matured earning was not automatically converted with verified evidence: {rows}")
        allocations = sql_rows(db, """
            SELECT conversion_id,earning_lot_id,amount_units,converted_before_units
            FROM market_earning_conversion_allocations WHERE conversion_id=?
        """, (conversion["id"],))
        if sum(row["amount_units"] for row in allocations) != conversion["amount_units"]:
            raise RuntimeError(f"earning conversion allocations do not add up: {allocations} vs {conversion}")
        evidence.step("provider_earning_auto_credited_to_wallet", conversion=conversion, allocations=allocations,
                      evidenceView="market_verified_earning_conversion_evidence")

        # Metered billing suspension/resume. The monthly scenario above proves
        # prepaid termination accounting; this second seat exercises the other
        # billing rail. Only the already-reserved budget remainder is reduced as
        # a time/consumption acceleration fixture. The Router worker itself
        # detects exhaustion, fails replenishment against the real wallet,
        # suspends the managed grant, resumes after a real balanced top-up
        # fixture, and settles the metered delivery.
        status, metered_quote, _ = router_http.post(f"/v1/share-market/seats/{metered_seat['id']}/quote", {}, token=buyer_access,
                                                    host=f"localhost:{api_port}", ok=(200, 201))
        metered_quote_id = metered_quote.get("quoteId") or metered_quote.get("id")
        metered_rent_body = {"quoteId": metered_quote_id, "idempotencyKey": "golden-metered-rent-" + secrets.token_hex(8),
                             "autoRenew": False, "afterTrial": "continue"}
        status, metered_rent, _ = router_http.post(f"/v1/share-market/seats/{metered_seat['id']}/rent", metered_rent_body,
                                                   token=buyer_access, host=f"localhost:{api_port}", ok=(200, 201, 202))
        metered_subscription_id = metered_rent["subscriptionId"]
        deadline = time.monotonic() + 90
        metered_sub = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, "SELECT id,status,activated_at FROM share_market_subscriptions WHERE id=?", (metered_subscription_id,))
            if rows and rows[0]["status"] in ("active_postpaid", "active_prepaid", "active_free"):
                metered_sub = rows[0]
                break
            time.sleep(0.5)
        if not metered_sub:
            raise RuntimeError(f"metered subscription did not activate: {metered_subscription_id}")
        evidence.step("metered_subscription_active", subscription=metered_sub, boundary="postpaid_daily_rate")

        metered_contracts = sql_rows(db, """
            SELECT id,billing_model,daily_rate_minor,budget_hold_id,status
            FROM market_platform_contracts WHERE product_kind='share' AND product_ref=?
        """, (metered_subscription_id,))
        if len(metered_contracts) != 1 or metered_contracts[0]["billing_model"] != "metered":
            raise RuntimeError(f"metered contract missing: {metered_contracts}")
        metered_contract = metered_contracts[0]
        deadline = time.monotonic() + 60
        metered_slice = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, "SELECT id,amount_units,started_at,ended_at FROM market_delivery_slices WHERE contract_id=? ORDER BY started_at LIMIT 1", (metered_contract["id"],))
            if rows and rows[0]["amount_units"] > 0:
                metered_slice = rows[0]
                break
            time.sleep(0.5)
        if not metered_slice:
            raise RuntimeError("metered delivery did not post before budget acceleration")
        evidence.step("metered_delivery_posted", deliverySlice=metered_slice)

        with connect_db(db) as conn:
            hold = conn.execute(
                "SELECT remaining_units FROM market_wallet_holds WHERE id=?",
                (metered_contract["budget_hold_id"],),
            ).fetchone()
            if not hold or int(hold[0]) <= 1:
                raise RuntimeError(f"metered budget hold cannot be accelerated: {hold}")
            # Compress time without forging service: first release the unserved
            # reserve back through a balanced ledger fixture, then withdraw all
            # available buyer funds through another balanced fixture. Only one
            # unit remains reserved, so the real worker quickly reaches the
            # genuine insufficient-funds replenishment decision.
            released_units = release_hold_fixture(
                conn, metered_contract["budget_hold_id"], int(hold[0]) - 1,
                "golden-metered-budget-time-compression",
            )
            wallet = conn.execute(
                "SELECT posted_units,held_units FROM market_wallet_accounts WHERE user_id=? AND asset_code='USD'",
                (users["buyer"]["userId"],),
            ).fetchone()
            available_units = int(wallet[0]) - int(wallet[1])
            if available_units <= 0:
                raise RuntimeError("buyer wallet was already empty before metered exhaustion fixture")
            debit_wallet_fixture(conn, users["buyer"]["userId"], available_units, "golden-buyer-drain-before-suspension")
            conn.commit()
        evidence.step("metered_budget_exhaustion_fixture_applied", budgetHoldId=metered_contract["budget_hold_id"],
                      releasedUnservedReserveUnits=released_units, withdrawnAvailableUnits=available_units,
                      remainingUnitsFixture=1,
                      boundary="journal_coherent_time_compression_and_wallet_drain;real_worker_decides_suspension")
        deadline = time.monotonic() + 75
        suspended = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, """
                SELECT c.status AS contract_status,s.status AS subscription_status,c.suspension_cause
                FROM market_platform_contracts c JOIN share_market_subscriptions s ON s.id=c.product_ref
                WHERE c.id=?
            """, (metered_contract["id"],))
            if rows and rows[0]["contract_status"] == "suspended" and rows[0]["subscription_status"] == "billing_suspended":
                suspended = rows[0]
                break
            time.sleep(0.5)
        if not suspended:
            raise RuntimeError(f"metered contract did not suspend: {metered_contract['id']}")
        evidence.step("billing_suspension_applied_fail_closed", suspension=suspended)
        status, denial_body, _ = router_http.post("/v1/chat/completions", invoke_body,
                                                  token=users["buyer"]["apiToken"], host=invoke_host, timeout=20, ok=tuple(range(200, 600)))
        if status < 400:
            raise RuntimeError(f"suspended buyer invocation unexpectedly succeeded: {status} {denial_body}")
        evidence.step("suspended_invocation_denied", httpStatus=status, response=denial_body)

        with connect_db(db) as conn:
            seed_wallet(conn, users["buyer"]["userId"], 100, "golden-buyer-resume-funding")
            conn.commit()
        evidence.step("buyer_resume_funding_fixture_applied", amountMinor=100, boundary="balanced_wallet_topup_fixture")
        deadline = time.monotonic() + 90
        resumed = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, """
                SELECT c.status AS contract_status,s.status AS subscription_status
                FROM market_platform_contracts c JOIN share_market_subscriptions s ON s.id=c.product_ref
                WHERE c.id=?
            """, (metered_contract["id"],))
            if rows and rows[0]["contract_status"] == "active" and rows[0]["subscription_status"] in ("active_postpaid", "active_prepaid"):
                resumed = rows[0]
                break
            time.sleep(0.5)
        if not resumed:
            raise RuntimeError("metered contract did not resume after funding")
        evidence.step("billing_resume_applied", resume=resumed)
        status, resumed_invocation, _ = router_http.post("/v1/chat/completions", invoke_body,
                                                         token=users["buyer"]["apiToken"], host=invoke_host, timeout=30)
        if resumed_invocation.get("choices", [{}])[0].get("message", {}).get("content") != "golden-path-ok":
            raise RuntimeError(f"post-resume invocation failed: {resumed_invocation}")
        evidence.step("post_resume_invocation_through_router_tunnel", upstreamRequests=len(upstream.requests))

        status, metered_release, _ = router_http.post(f"/v1/share-market/subscriptions/{metered_subscription_id}/force-revoke",
                                                      {"denyFutureAccess": False}, token=seller_access,
                                                      host=f"localhost:{api_port}", ok=(200, 202))
        deadline = time.monotonic() + 90
        metered_final = None
        while time.monotonic() < deadline:
            rows = sql_rows(db, "SELECT id,status,released_at,release_reason FROM share_market_subscriptions WHERE id=?", (metered_subscription_id,))
            if rows and rows[0]["status"] in ("released", "revoked", "expired", "terminated"):
                metered_final = rows[0]
                break
            time.sleep(0.5)
        if not metered_final:
            raise RuntimeError("metered subscription did not terminate")
        metered_observations = sql_rows(db, """
            SELECT id,billable_seconds,captured_seconds,unfunded_seconds,created_at
            FROM market_platform_metered_observations WHERE contract_id=? ORDER BY created_at
        """, (metered_contract["id"],))
        metered_slices = sql_rows(db, "SELECT id,amount_units,started_at,ended_at FROM market_delivery_slices WHERE contract_id=? ORDER BY started_at", (metered_contract["id"],))
        if not metered_slices:
            raise RuntimeError("metered contract ended without delivery slices")
        posting_batches = sql_rows(db, """
            SELECT id,started_at,ended_at,amount_units,journal_id
            FROM market_usage_posting_batches WHERE contract_id=? ORDER BY started_at
        """, (metered_contract["id"],))
        batch_items = sql_rows(db, """
            SELECT item.batch_id,item.observation_id,item.first_second,item.seconds,item.amount_units
            FROM market_platform_usage_batch_items item
            JOIN market_usage_posting_batches batch ON batch.id=item.batch_id
            WHERE batch.contract_id=? ORDER BY item.batch_id,item.observation_id,item.first_second
        """, (metered_contract["id"],))
        captured_seconds = sum(row["captured_seconds"] for row in metered_observations)
        unfunded_seconds = sum(row["unfunded_seconds"] for row in metered_observations)
        batch_units = sum(row["amount_units"] for row in posting_batches)
        item_units = sum(row["amount_units"] for row in batch_items)
        slice_units = sum(row["amount_units"] for row in metered_slices)
        if not posting_batches or batch_units != item_units or batch_units != slice_units or batch_units != captured_seconds * metered_contract["daily_rate_minor"]:
            raise RuntimeError(
                "metered usage posting evidence is not conserved: "
                f"observations={metered_observations} batches={posting_batches} items={batch_items} slices={metered_slices}"
            )
        if unfunded_seconds != 0:
            raise RuntimeError(f"golden path unexpectedly left unfunded metered seconds: {metered_observations}")
        metered_control_ops = sql_rows(db, """
            SELECT action,status,attempts,last_error_code
            FROM share_control_operations WHERE subscription_id=? ORDER BY created_at
        """, (metered_subscription_id,))
        if [row["action"] for row in metered_control_ops] != ["upsert", "revoke", "upsert", "revoke"] or any(row["status"] != "applied" for row in metered_control_ops):
            raise RuntimeError(f"metered suspend/resume control operations incomplete: {metered_control_ops}")
        evidence.step("metered_settlement_after_suspend_resume_revoke", subscription=metered_final,
                      observations=metered_observations, deliverySlices=metered_slices,
                      usagePostingBatches=posting_batches, usagePostingBatchItems=batch_items,
                      controlOperations=metered_control_ops,
                      invariant="captured_seconds * daily_rate_minor == batch_items == batches == delivery_slices (internal units)")

        # Ledger evidence: exact journal balance and buyer/provider movement.
        journals = sql_rows(db, """
            SELECT j.id,j.source_kind,j.source_id,j.action,j.created_at,
                   COALESCE(SUM(p.signed_units),0) AS signed_sum,
                   COUNT(p.id) AS postings
            FROM market_journal_transactions j
            LEFT JOIN market_journal_postings p ON p.journal_id=j.id
            GROUP BY j.id ORDER BY j.created_at
        """)
        unbalanced = [j for j in journals if j["signed_sum"] != 0]
        if unbalanced:
            raise RuntimeError(f"unbalanced journals: {unbalanced}")
        posting_totals = sql_rows(db, """
            SELECT account_kind,subject_id,asset_code,SUM(signed_units) AS signed_units,COUNT(*) AS postings
            FROM market_journal_postings GROUP BY account_kind,subject_id,asset_code
            ORDER BY account_kind,subject_id
        """)
        accounts = sql_rows(db, "SELECT user_id,posted_units,held_units,version FROM market_wallet_accounts WHERE user_id IN (?,?)",
                            (users["buyer"]["userId"], users["seller"]["userId"]))
        seller_account = next((row for row in accounts if row["user_id"] == users["seller"]["userId"]), None)
        if not seller_account or seller_account["posted_units"] < conversion["amount_units"]:
            raise RuntimeError(f"seller wallet does not contain converted earning: accounts={accounts} conversion={conversion}")
        wallet_reconciliation = sql_rows(db, """
            SELECT a.user_id,a.posted_units,a.held_units,
                   COALESCE((SELECT SUM(h.remaining_units) FROM market_wallet_holds h
                              WHERE h.user_id=a.user_id AND h.status='active'),0) AS active_hold_units,
                   COALESCE((SELECT SUM(p.signed_units) FROM market_journal_postings p
                              WHERE p.subject_id=a.user_id AND p.account_kind='wallet_available'),0) AS available_signed,
                   COALESCE((SELECT SUM(p.signed_units) FROM market_journal_postings p
                              WHERE p.subject_id=a.user_id AND p.account_kind='wallet_held'),0) AS held_signed
            FROM market_wallet_accounts a WHERE a.user_id IN (?,?) ORDER BY a.user_id
        """, (users["buyer"]["userId"], users["seller"]["userId"]))
        bad_reconciliation = [
            row for row in wallet_reconciliation
            if row["posted_units"] - row["held_units"] != -row["available_signed"]
            or row["held_units"] != -row["held_signed"]
            or row["held_units"] != row["active_hold_units"]
        ]
        if bad_reconciliation:
            raise RuntimeError(f"wallet journal/projection reconciliation mismatch: {bad_reconciliation}")
        control_ops = sql_rows(db, """
            SELECT id,share_id,entitlement_id,subscription_id,action,email,status,attempts,
                   applied_at,last_error,last_error_code
            FROM share_control_operations WHERE subscription_id=? ORDER BY created_at
        """, (subscription_id,))
        if sorted(row["action"] for row in control_ops) != ["revoke", "upsert"] or any(row["status"] != "applied" for row in control_ops):
            raise RuntimeError(f"managed grant control operations incomplete: {control_ops}")
        evidence.step("wallet_journal_evidence_balanced", journals=journals, postingTotals=posting_totals,
                      walletAccounts=accounts, walletReconciliation=wallet_reconciliation, controlOperations=control_ops)
        evidence.artifact("routerDb", str(db))
        evidence.artifact("temporaryDirectory", str(tmp))
        evidence.write("passed")
        print(f"evidence written: {args.evidence}")
        return 0
    except Exception as exc:
        evidence.write("failed", exc)
        print(f"golden path failed: {exc}", file=sys.stderr)
        print(f"workspace retained for inspection: {tmp}", file=sys.stderr)
        return 1
    finally:
        for proc in reversed(procs):
            try:
                proc.stop()
            except Exception:
                pass
        reservations.close()
        upstream.stop()
        if args.keep:
            print(f"kept workspace: {tmp}")
        else:
            # Keep the directory only on failure so logs remain inspectable.
            if args.evidence.exists():
                try:
                    outcome = json.loads(args.evidence.read_text()).get("outcome")
                except Exception:
                    outcome = "failed"
                if outcome == "passed":
                    shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
