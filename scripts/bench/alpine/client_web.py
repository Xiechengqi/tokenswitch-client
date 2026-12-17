#!/usr/bin/env python3
"""Exercise a real Client Web SSH route on loopback, using disposable identities."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
import hashlib
from http.client import HTTPConnection, HTTPException
import json
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import time
from urllib.parse import urlsplit
import uuid

EMAIL = "console@example.test"
HOST = "nodeabc.localhost"
PORT = 18780
EVENTS = "/web-api/events"
CONTEXT = "/web-api/context"
SETTINGS = "/web-api/invoke/get_settings"
TERMINAL = "/web-api/terminal/stream"


def request(path, data=None, token=None, host=HOST, stream=False):
    conn = HTTPConnection("127.0.0.1", PORT, timeout=10)
    headers = {"Host": f"{host}:{PORT}", "x-tokenswitch-provider-contract-version": "2"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if data is not None:
        headers["Content-Type"] = "application/json"
    transferred = False
    try:
        conn.request("GET" if data is None else "POST", path,
                     None if data is None else json.dumps(data), headers)
        response = conn.getresponse()
        if response.getheader("x-tokenswitch-client-web-capacity") is not None:
            raise RuntimeError("internal capacity exposed")
        if stream and response.status == 200 and "event-stream" in response.getheader("content-type", ""):
            transferred = True
            return conn, response
        with response:
            if response.status != 200:
                raise RuntimeError(f"{path} HTTP {response.status}")
            if stream:
                raise RuntimeError(f"{path} missing stream")
            return response.read()
    finally:
        if not transferred:
            conn.close()


def wait_ready(path, host, proc):
    end = time.monotonic() + 60
    while time.monotonic() < end:
        if proc.poll() is not None:
            raise RuntimeError(f"{host} exited during startup with status {proc.returncode}")
        try:
            request(path, host=host)
            return
        except (OSError, HTTPException, RuntimeError):
            time.sleep(0.2)
    raise RuntimeError(f"{host} did not start")


def burst(password, rounds, interval, terminal):
    token = json.loads(request("/web-api/auth/password/login", {"password": password}))["accessToken"]
    paths = [(SETTINGS, {}), (CONTEXT, None), (CONTEXT, None)] + [
        ("/web-api/invoke/" + name, {}) for name in
        ("get_server_store_authority", "get_admin_version_info", "get_build_info")
    ]

    def read(item):
        start = time.monotonic()
        request(*item, token)
        return (time.monotonic() - start) * 1000

    with ExitStack() as stack, ThreadPoolExecutor(6) as workers:
        def subscribe(path):
            conn, response = request(path, token=token, stream=True)
            stack.callback(conn.close)
            stack.callback(response.close)

        for n in range(3):
            if n:
                subscribe(EVENTS)
            if n == 2 and terminal:
                subscribe(TERMINAL)
                paths[2] = ("/web-api/terminal/resize", {"c": 90, "r": 30})
            elapsed = []
            start = time.monotonic()
            for i in range(rounds if n == 2 else 1):
                elapsed.extend(workers.map(read, paths))
                if n == 2:
                    time.sleep(max(0, start + (i + 1) * interval - time.monotonic()))
            p95 = statistics.quantiles(elapsed, n=20, method="inclusive")[-1]
            print(f"events={n} requests={len(elapsed)} all_200 p95_ms={p95:.1f}")
        if terminal:
            request("/web-api/terminal/session/end", {}, token)


def busy_settings(page, frame, settings):
    """Inject read-only failures after measuring normal traffic."""
    failing = {SETTINGS, "/web-api/invoke/get_admin_version_info"}
    attempts = Counter()

    def intercept(route):
        path = urlsplit(route.request.url).path
        attempts[path] += 1
        if path in failing:
            route.fulfill(status=429, content_type="application/json",
                          body='{"message":"busy-test","code":"client_web_busy"}')
        else:
            route.continue_()

    page.route("**/web-api/invoke/*", intercept)
    with page.expect_event("framenavigated", predicate=lambda f: f is frame):
        frame.evaluate("window.location.reload()")
    settings.click()
    alert = frame.get_by_role("alert").filter(has_text=re.compile("加载设置|load settings"))
    alert.first.wait_for(state="visible")
    if frame.get_by_role("tab").count() or attempts[SETTINGS] != 2:
        raise RuntimeError("unconfirmed settings exposed or retry count incorrect")
    failing.remove(SETTINGS)
    alert.first.locator("button").click()
    frame.get_by_role("tab").first.wait_for(state="visible")
    version = frame.get_by_role("alert").filter(has_text="busy-test").first
    version.wait_for(state="visible")
    failing.clear()
    version.locator("button").click()
    version.wait_for(state="hidden")
    if attempts["/web-api/invoke/save_settings"] or attempts["/web-api/invoke/get_build_info"]:
        raise RuntimeError("write or version fallback during busy reads")
    print("busy reads recovered without configuration writes or version fallback")


def browser_test(chrome, password, cold, clicks, inject_busy):
    from playwright.sync_api import sync_playwright

    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=str(chrome), headless=True, args=[
            "--disable-background-networking", "--host-resolver-rules=MAP *.localhost 127.0.0.1"])
        page = browser.new_page(viewport={"width": 1600, "height": 990})
        page.add_init_script("if(location.hostname=='localhost')"
                             "localStorage.setItem('tokenswitch_router_locale_v1','en')")
        page.set_default_timeout(15000)
        cdp = page.context.new_cdp_session(page)
        cdp.send("Network.enable")
        cdp.send("Network.setCacheDisabled", {"cacheDisabled": True})
        counts = Counter()
        errors = Counter()

        def observe(response):
            url = urlsplit(response.url)
            if url.hostname != HOST:
                return
            name = "asset" if url.path.startswith("/assets/") else url.path
            counts[name] += 1
            if response.status >= 400:
                errors[response.status] += 1

        page.on("response", observe)
        origin = f"http://localhost:{PORT}"
        page.goto(origin + "/account/security/", wait_until="domcontentloaded")
        page.get_by_text("Login", exact=True).first.click()
        dialog = page.get_by_role("dialog")
        dialog.get_by_text("Password", exact=True).first.click()
        dialog.get_by_role("textbox", name="Email", exact=True).fill(EMAIL)
        dialog.get_by_label("Password", exact=True).first.fill(password)
        dialog.get_by_role("button", name="Sign in", exact=True).click()
        dialog.wait_for(state="hidden")
        page.goto(origin + "/", wait_until="domcontentloaded")
        page.wait_for_timeout(700)
        all_nodes = page.get_by_text(re.compile(r"^All\s*·")).first
        if all_nodes.is_visible():
            all_nodes.click()
        page.get_by_text("Ops", exact=True).first.hover()
        page.get_by_text("Console", exact=True).first.click()
        iframe = page.wait_for_selector(f"iframe[src*='{HOST}']", state="attached")
        frame = iframe.content_frame()
        settings = frame.locator("button[title=Settings],button[title=设置]").first
        back = frame.locator("button[title=Back],button[title=返回]").first
        for i in range(cold):
            if i:
                cdp.send("Network.clearBrowserCache")
                with page.expect_event("framenavigated", predicate=lambda f: f is frame):
                    frame.evaluate("window.location.reload()")
            settings.wait_for(state="visible")
            for _ in range(100):
                if counts[EVENTS] >= i + 1:
                    break
                page.wait_for_timeout(50)
            if counts[EVENTS] != i + 1:
                raise RuntimeError("expected one business stream per console")
            for _ in range(clicks // cold + (i < clicks % cold)):
                settings.click()
                frame.get_by_role("tab").first.wait_for(state="visible")
                frame.locator("[role=tabpanel] button").first.wait_for(state="visible")
                page.wait_for_timeout(250)
                if re.search(r"HTTP (429|503)", frame.locator("body").inner_text()):
                    raise RuntimeError("visible capacity error")
                back.click()
                settings.wait_for(state="visible")
        page.wait_for_timeout(400)
        print(f"cold={cold} clicks={clicks} events={counts[EVENTS]} "
              f"settings={counts[SETTINGS]} assets={counts['asset']} errors={dict(errors)}")
        if errors or counts[SETTINGS] < cold or counts[EVENTS] != cold or counts["asset"] < cold:
            raise RuntimeError("browser network regression")
        if inject_busy:
            busy_settings(page, frame, settings)
        browser.close()


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=6)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("router", type=Path)
    parser.add_argument("client", type=Path)
    parser.add_argument("--memory", type=int, default=128)
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--interval", type=float, default=0)
    parser.add_argument("--terminal", action="store_true")
    parser.add_argument("--chrome", type=Path)
    parser.add_argument("--inject-busy", action="store_true")
    parser.add_argument("--cold", type=int, default=3)
    parser.add_argument("--clicks", type=int, default=6)
    args = parser.parse_args()
    if (args.inject_busy and not args.chrome) or (args.chrome and args.terminal):
        parser.error("--inject-busy requires --chrome, --terminal uses the HTTP test")
    if args.memory < 1 or args.rounds < 1 or args.interval < 0 or not 0 < args.cold <= args.clicks:
        parser.error("invalid trial limits")
    if os.geteuid() == 0 or {i for _, i in socket.if_nameindex()} != {"lo"}:
        parser.error("run unprivileged inside an isolated loopback network namespace")
    if socket.gethostbyname(HOST) != "127.0.0.1":
        parser.error("map nodeabc.localhost to 127.0.0.1 in the isolated hosts file")
    router = args.router.resolve(strict=True)
    client = args.client.resolve(strict=True)
    for binary in (router, client):
        with binary.open("rb") as f:
            digest = hashlib.sha256()
            for chunk in iter(lambda: f.read(1024 * 1024), b""):
                digest.update(chunk)
            print(binary.name, digest.hexdigest())
    password = secrets.token_urlsafe(24) + "a6G!"
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="web-check-") as tmp, ExitStack() as stack:
        env = dict(PATH=os.defpath, HOME=tmp, TMPDIR=tmp, LC_ALL="C.UTF-8")
        root = Path(tmp) / ".tokenswitch-router"
        root.mkdir()
        db = root / "tokenswitch-router.db"
        config = root / ".env"
        opts = dict(TUNNEL_DOMAIN=f"localhost:{PORT}", SSH_PUBLIC_ADDR="127.0.0.1:18782",
                    API_ADDR=f"127.0.0.1:{PORT}", SSH_ADDR="127.0.0.1:18782",
                    USE_LOCALHOST="true", DATA_DIR=root, DB_PATH=db,
                    RESEND_API_KEY="re_localonly_fixture", OWNER_EMAIL=EMAIL,
                    ADMIN_EMAILS=EMAIL, CLIENT_EMAIL_NOTIFICATIONS_ENABLED="false")
        config.write_text("".join(f"TOKENSWITCH_ROUTER_{k}={v}\n" for k, v in opts.items()))

        def launch(binary, *argv, stdin=None, **extra):
            options = dict(env={**env, **extra}, cwd=tmp, stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL)
            if stdin is not None:
                subprocess.run([binary, *argv], input=stdin.encode(), timeout=60, check=True, **options)
            else:
                proc = subprocess.Popen([binary], stdin=subprocess.DEVNULL, **options)
                stack.callback(stop, proc)
                return proc

        service = launch(router, TOKENSWITCH_ROUTER_DEV_AUTH_BYPASS="false")
        wait_ready("/v1/healthz", "localhost", service)
        with closing(sqlite3.connect(db)) as conn, conn:
            now = int(time.time())
            conn.execute("INSERT OR IGNORE INTO users(id,email_normalized,status,created_at,"
                         "last_login_at,email_verified_at) VALUES(?,?,'active',?,?,?)",
                         (str(uuid.uuid4()), EMAIL, now, now, now))
        launch(router, "user", "password", "set", "--email", EMAIL, "--env-file", config,
               "--password-stdin", "--yes", stdin=password + "\n")
        launch(client, "init", "--router-url", f"http://localhost:{PORT}", "--owner-email", EMAIL,
               "--client-subdomain", "nodeabc", "--no-password", stdin="")
        # This benchmark starts from a previously activated disposable node.
        path = Path(tmp) / ".tokenswitch-client" / "server.json"
        data = json.loads(path.read_bytes())
        installation = data["router"]["identity"]["installationId"]
        if not args.chrome:
            data["auth"]["passwordHash"] = "$argon2id$v=19$m=19456,t=2,p=1$bG9vcGJhY2stYmVuY2gwMQ$RYx+55fSBP4F7II15ahV1YRdjenn2JfkboCTgkTv/5I"
            path.write_text(json.dumps(data))
        with closing(sqlite3.connect(db)) as conn, conn:
            now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
            if conn.execute("DELETE FROM client_owner_claims WHERE installation_id=? "
                            "AND state='pending' AND email=?", (installation, EMAIL)).rowcount != 1:
                raise RuntimeError("expected a pending disposable Client")
            conn.execute("UPDATE installations SET owner_email=?, owner_verified_at=?, "
                         "client_activated_at=? WHERE id=?", (EMAIL, now, now, installation))
        node = launch(client, TOKENSWITCH_MEMORY_LIMIT_MB=str(args.memory), TOKENSWITCH_MAX_WORKERS="1")
        wait_ready("/web-api/auth/methods", HOST, node)
        if args.chrome:
            browser_test(args.chrome, password, args.cold, args.clicks, args.inject_busy)
        else:
            burst("isolatedfixture", args.rounds, args.interval, args.terminal)
        with closing(sqlite3.connect(db)) as conn:
            probes = conn.execute("SELECT status,reason,count(*) FROM installation_health_checks "
                                  "GROUP BY 1,2").fetchall()
        print("probes", probes)
        if any(status != "healthy" for status, _, _ in probes):
            raise RuntimeError("unexpected health observation")
        if not args.chrome and args.rounds * args.interval >= 305 and sum(n for _, _, n in probes) < 10:
            raise RuntimeError("incomplete probe samples")


if __name__ == "__main__":
    main()
