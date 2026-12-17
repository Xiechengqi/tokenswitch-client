"""Build a disposable fixture with a locally built baseline and no real accounts."""
import http.client
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time

ROOT = Path.cwd()
BINARY = ROOT / "base"
CONFIG = ROOT / "seed"
LOCAL = "127.0.0.1"
ENV = {"PATH": "/usr/bin:/bin", "HOME": str(CONFIG), "RUST_LOG": "error"}


def request(path, body=None, token=None):
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = "Bearer " + token
    client = http.client.HTTPConnection(LOCAL, 18766, timeout=12)
    try:
        client.request("POST" if body else "GET", path,
                       json.dumps(body) if body else None, headers)
        response = client.getresponse()
        if response.status != 200:
            raise ValueError(f"{path} failed with HTTP {response.status}")
        raw = response.read()
        return json.loads(raw) if body else None
    finally:
        client.close()


def provision(log):
    cmd = [str(BINARY), "--config-dir", str(CONFIG)]
    subprocess.run(cmd + ["init", "--router-url", "http://127.0.0.1:9", "--owner-email",
                          "fixture@example.com", "--client-subdomain", "ownertest",
                          "--no-password", "--allow-offline", "--skip-router-claim"],
                   env=ENV, stdout=log, stderr=log, stdin=subprocess.DEVNULL, check=True)
    # Model an existing password on the disposable, loopback-only baseline.
    path = CONFIG / "server.json"
    data = json.loads(path.read_bytes())
    data["auth"]["passwordHash"] = "$argon2id$v=19$m=19456,t=2,p=1$bG9vcGJhY2stYmVuY2gwMQ$RYx+55fSBP4F7II15ahV1YRdjenn2JfkboCTgkTv/5I"
    path.write_text(json.dumps(data))
    proc = subprocess.Popen(cmd + ["--host", LOCAL, "--port", "18766"],
                            env=ENV, stdout=log, stderr=log)
    try:
        for _ in range(300):
            if proc.poll() is not None:
                raise RuntimeError("Client failed to start")
            try:
                request("/ready")
                break
            except (OSError, ValueError):
                time.sleep(0.02)
        else:
            raise TimeoutError("ready")
        token = request("/api/auth/login", {
            "method": "password", "password": "isolatedfixture",
        })["token"]
        request("/api/shares", {
            "id": "edge-share", "app": "claude", "providerId": "edge",
            "providerType": "claude", "displayName": "Fixture",
            "status": "active", "enabled": True, "autoStart": False,
        }, token)
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
    if proc.returncode:
        raise RuntimeError("unclean shutdown")
    path = CONFIG / "server.json"
    data = json.loads(path.read_bytes())
    data["router"]["domain"] = "router.test"
    secret = secrets.token_hex(16)
    identity = data["router"]["identity"]
    if not identity.get("privateKey") or not identity.get("publicKey"):
        raise ValueError("missing synthetic identity")
    identity.update(installationId="installation-fixture", controlSecret=secret)
    path.write_text(json.dumps(data))
    for operation in ("migrate-provider-store", "migrate-server-store"):
        if (CONFIG / "shares.json").exists():
            subprocess.run(cmd + ["config", operation, "--apply"], check=True,
                           env=ENV, stdout=log, stderr=log)
    with (ROOT / "secret").open("x") as file:
        file.write(secret)


def main():
    if [name for _, name in socket.if_nameindex()] != ["lo"]:
        raise SystemExit("Run in a fresh private network namespace with only loopback up")
    os.umask(0o077)
    if (ROOT / "secret").exists():
        raise SystemExit("Use a fresh fixture directory")
    CONFIG.mkdir(mode=0o700)
    provider = {
        "app": "claude", "provider": {
            "id": "edge", "name": "Local fixture",
            "settingsConfig": {
                "apiKey": "local-fixture",
                "env": {"ANTHROPIC_API_KEY": "local-fixture",
                        "ANTHROPIC_BASE_URL": "http://127.0.0.1:18767"},
                "modelMapping": {"mode": "passthrough"},
            }, "meta": {"providerType": "claude"},
        }, "providerType": "claude", "providerTypeId": "claude",
        "profileId": "claude.custom_http", "profileSchemaRevision": 1,
        "customBinding": {"upstreamProtocol": "anthropic_messages", "authScheme": "api_key"},
        "revision": 1, "credentialGeneration": 1,
    }
    (CONFIG / "providers.json").write_text(json.dumps({"providers": [provider]}))
    with tempfile.TemporaryFile() as log:
        provision(log)


if __name__ == "__main__":
    main()
