"""One isolated Muse Web operation over stdin/stdout. Only the server owns the pipe."""
import base64
import json
import re
import os
import shutil
import sys
import time
import uuid
import unicodedata
from pathlib import Path
from urllib.parse import urlsplit

ORIGIN = "https://muse.ai"
COOKIE_NAMES = {"hatch_sess", "hatch_gw", "hatch_vml"}
MAX_MEDIA = 24 * 1024 * 1024
BUBBLE = '[class*="hatch-agent-bubble-bg"]'
STOP = '[data-testid="hatch-composer-stop-button"],button[aria-label="Stop"]'
THREAD = re.compile(r"/thread/([a-zA-Z0-9_-]{1,160})")


class WebError(Exception):
    def __init__(self, status, message):
        self.status, self.message = status, message


def emit(**payload):
    print(json.dumps(payload, separators=(",", ":")), flush=True)


def session(context):
    reply = context.request.get(ORIGIN + "/api/session", timeout=15000, max_redirects=0)
    if reply.status == 401:
        raise WebError(401, "Muse Web session expired")
    if reply.status != 200:
        raise WebError(reply.status if reply.status in (403, 429) else 502, "Muse Web session unavailable")
    info = reply.json()
    if not isinstance(info, dict) or info.get("status") != "assigned":
        raise WebError(409, "Muse Web workspace has not been assigned")
    return info


def cookie_snapshot(context):
    values = {c["name"]: c for c in context.cookies([ORIGIN]) if c["name"] in COOKIE_NAMES}
    if "hatch_sess" in values:
        return {"cookie": "; ".join(k + "=" + v["value"] for k,v in sorted(values.items())),
                "expiresAt": max(0, int(values["hatch_sess"]["expires"] * 1000))}
    return {}


def inspect_quota(page):
    menu = page.locator('[data-testid="hatch-dock-more"]:visible,button[aria-label="Settings"]:visible,button[aria-label="设置"]:visible,button[aria-label="設定"]:visible').first
    menu.click(timeout=6000)
    page.get_by_text(re.compile(r"^(Settings|设置|設定)$", re.I)).last.click(timeout=6000)
    panel = page.locator('[role="dialog"]:visible,[aria-modal="true"]:visible').last
    return quota_observation(panel.inner_text(timeout=6000))


def quota_observation(text):
    text = unicodedata.normalize("NFKC", text)
    # Extra token balances can appear even when weekly usage is unavailable.
    weekly_panel = re.split(r"(?im)^\s*(?:(?:additional|extra)\s+tokens|(?:額外|额外)(?:的)?(?:符元|符記|代幣|代币|令牌|憑證|凭证|tokens))", text, maxsplit=1)[0]
    weekly = re.search(r"(?:weekly (?:usage|limit)|本周用量|每[週周](?:用量|上限|限額|限额))[^%]{0,85}?(\d+(?:\.\d+)?)\s*%", weekly_panel, re.I)
    if not weekly:
        weekly = re.search(r"(\d+(?:\.\d+)?)\s*%\s*(?:used\b|已(?:使)?用)", weekly_panel, re.I)
    tier = re.search(r"(?im)^(?:current plan|subscription plan|当前套餐|目前方案)[ ：:\t]*([^\n]{1,48})$", text)
    if not tier:
        tier = re.search(r"(?im)^([^\n]{1,40}(?: plan|方案|計劃|计划))$", text)
    percent = float(weekly[1]) if weekly else None
    return {"weeklyUsedPercent": percent if percent is not None and 0 <= percent <= 100 else None,
            "plan": tier[1].strip() if tier else None}


def thread_id(page):
    url = urlsplit(page.url)
    match = THREAD.fullmatch(url.path)
    if url.scheme == "https" and url.netloc == "muse.ai" and match and match[1] != "new":
        return match[1]
    return None


def trusted_browser_url(url):
    parsed = urlsplit(url)
    return parsed.scheme in ("blob","data","about") or (
        parsed.scheme == "https" and (parsed.hostname == "muse.ai" or (parsed.hostname or "").endswith(".muse.ai")))


def cancelled():
    return sys.stdin.readline().strip() == "cancel"


def run(context, command):
    info = session(context)
    if info.get("vm_state") in ("SLEEPING","STOPPED","SUSPENDED","IDLE","HIBERNATED","PAUSED"):
        wake = context.request.post(ORIGIN + "/api/hatch/vm/wake", data={
            "vm_id":info["vm_id"],"retry_count":0,"connect_attempt_id":str(uuid.uuid4())
        }, timeout=15000, max_redirects=0)
        if wake.status != 200:
            raise WebError(503, "Muse Web workspace could not wake")
        for _ in range(12):
            if str(session(context).get("vm_state")).upper() in ("RUNNING","ACTIVE","READY"):
                break
            time.sleep(1)
        else:
            raise WebError(503, "Muse Web workspace is starting")
    emit(session=cookie_snapshot(context))
    page = context.new_page()
    page.route("**/*", lambda route: route.continue_() if trusted_browser_url(route.request.url) else route.abort())
    action, thread = command["action"], command.get("thread")
    if thread and (not re.fullmatch(r"[a-zA-Z0-9_-]{1,160}", thread) or thread == "new"):
        raise WebError(400, "Invalid Muse thread")
    page.goto(ORIGIN + "/thread/" + (thread or "new"), wait_until="domcontentloaded", timeout=30000)
    if thread and thread_id(page) != thread:
        raise WebError(409, "Muse thread is no longer available")
    if action == "quota":
        return inspect_quota(page)
    if action == "cancel":
        if thread and page.locator(STOP).count():
            page.locator(STOP).first.click(timeout=5000)
        return {}
    if cancelled():
        raise WebError(409, "Muse media task cancelled")
    if not thread:
        composer = page.locator("textarea:visible").last
        composer.wait_for(timeout=30000)
        if command.get("image"):
            image = command["image"]
            data = base64.b64decode(image["data"], validate=True)
            page.locator('input[type="file"]').first.set_input_files({
                "name":"reference." + image["mime"].split("/")[1], "mimeType":image["mime"], "buffer":data})
        composer.fill(command["prompt"])
        send = page.locator('[data-testid="hatch-composer-send-button"]:visible,[data-testid="composer-send-button"]:visible')
        if cancelled():
            raise WebError(409, "Muse media task cancelled")
        emit(submitting=True)
        if send.count():
            send.last.click(timeout=15000)
        else:
            composer.press("Enter")
    deadline = time.monotonic() + (180 if action == "text" else 480)
    previous, stable, checkpoint = "", 0, thread
    while time.monotonic() < deadline:
        if cancelled():
            stop = page.locator(STOP).first
            if stop.count() and stop.is_visible():
                stop.click(timeout=5000)
            raise WebError(409, "Muse media task cancelled")
        if not checkpoint:
            checkpoint = thread_id(page)
            if checkpoint:
                emit(thread=checkpoint)
        bubble = page.locator(BUBBLE).last
        if not page.locator(STOP).first.is_visible():
            if action == "text":
                if not bubble.count():
                    page.wait_for_timeout(650)
                    continue
                text = bubble.inner_text().strip()
                if len(text) > 1024 * 1024:
                    raise WebError(502, "Muse reply exceeded the text limit")
                stable = stable + 1 if text == previous else 0
                if stable >= 3 and text:
                    return {"text":text}
                previous = text
            else:
                selector = "video" if action == "video" else "img"
                attachment = '[data-testid^="hatch-chat-attachment-presentation-"]'
                result_selector = f':is({attachment}, {BUBBLE}) {selector}:not(form *, [class*="chat-user-bubble"] *, [class*="group/msg"] *)'
                media = page.locator(result_selector).last
                if media.count():
                    result = media.evaluate("""async (element, limit) => {
                        const url = new URL(element.currentSrc || element.src, location.href);
                        if (url.origin !== location.origin || !['https:', 'blob:'].includes(url.protocol)) return null;
                        const response = await fetch(url, {redirect:'error'});
                        if (!response.ok || +response.headers.get('content-length') > limit) return null;
                        const reader=response.body.getReader(), parts=[]; let size=0;
                        for (;;) { const {done,value}=await reader.read(); if(done) break;
                            size+=value.length; if(size>limit){await reader.cancel();return null;} parts.push(value); }
                        const mime=response.headers.get('content-type')?.split(';')[0];
                        if(!['image/png','image/jpeg','image/webp','video/mp4','video/webm'].includes(mime)) return null;
                        const data=new Uint8Array(await new Blob(parts).arrayBuffer());
                        let raw=''; for(let i=0;i<data.length;i+=32768) raw+=String.fromCharCode(...data.subarray(i,i+32768));
                        return {mime, data:btoa(raw),
                                durationMs: Number.isFinite(element.duration) && element.duration>0
                                  ? Math.round(element.duration*1000) : null};
                    }""", MAX_MEDIA)
                    if result and result["mime"].startswith(("video/" if action == "video" else "image/")):
                        if not command.get("image") or command["image"]["data"] != result["data"]:
                            return result
        page.wait_for_timeout(650)
    raise WebError(504, "Muse generation is still unfinished")


def main():
    from playwright.sync_api import sync_playwright
    command = json.loads(sys.stdin.readline())
    os.set_blocking(sys.stdin.fileno(), False)
    values = [pair.strip().split("=",1) for pair in command.pop("cookie").split(";")]
    with sync_playwright() as pw:
        executable = shutil.which("google-chrome") or shutil.which("chromium")
        if not executable and not Path(pw.chromium.executable_path).is_file():
            raise WebError(503, "Muse Web requires a Chromium installation")
        browser = pw.chromium.launch(headless=True, executable_path=executable)
        context = browser.new_context(service_workers="block", accept_downloads=False)
        cookies = [{"name": k, "value": v, "url": ORIGIN, "secure": True, "httpOnly": True}
                   for k, v in values if k in COOKIE_NAMES]
        expiry = command.pop("expiresAt", None)
        if expiry:
            for item in cookies:
                if item["name"] == "hatch_sess":
                    item["expires"] = expiry / 1000
        context.add_cookies(cookies)
        try:
            result = run(context, command)
            emit(result=result)
        finally:
            emit(session=cookie_snapshot(context))
            browser.close()


if __name__ == "__main__":
    try:
        main()
    except WebError as error:
        emit(status=error.status, error=error.message)
    except (ModuleNotFoundError, ImportError):
        emit(status=503, error="Muse browser worker requires Python Playwright and Chromium")
    except Exception:
        emit(status=502, error="Muse browser operation could not be completed")
