"""One isolated Muse Web operation over stdin/stdout. Only the server owns the pipe."""
import base64
import hashlib
import select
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
STOP = '[data-testid="hatch-composer-stop-button"],button[aria-label="Stop" i],button[aria-label^="Stop generating" i],button[aria-label^="停止"],button[data-testid="composer-stop-button"]'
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
    text = unicodedata.normalize("NFKC", text or "")
    panel = re.split(r"(?im)^\s*(?:usage|用量|使用量)\s*$", text, maxsplit=1)[-1]
    panel = re.split(r"(?im)^\s*(?:language|语言|語言|appearance|外观|外觀)\s*$", panel, maxsplit=1)[0]
    sections = re.split(r"(?im)^[ \t]*(?:(?:additional|extra)\s+tokens|(?:額外|额外)(?:的)?(?:符元|符記|代幣|代币|令牌|憑證|凭证|tokens))", panel, maxsplit=1)
    weekly, extra = sections[0], sections[1] if len(sections) == 2 else ""

    def percent(block):
        pattern = r"(?<![-.\d])(\d+(?:\.\d+)?)\s*%"
        match = re.search(r"(?:已(?:使)?用|weekly usage[: ]*|每(?:星期|週|周)用量[: ]*)\s*" + pattern, block, re.I)
        if not match:
            match = re.search(pattern + r"\s*(?:used\b|已(?:使)?用)", block, re.I)
        if match and 0 <= float(match[1]) <= 100:
            return float(match[1])
        return None

    tier = re.search(r"(?im)^(?:current plan|subscription plan|当前套餐|目前方案)[ :\t]*([^\n]{1,48})$", weekly)
    if not tier:
        tier = re.search(r"(?im)^([^\n]{1,40}(?: plan|方案|計劃|计划))$", weekly)
    reset = re.search(r"(?i)(?:weekly (?:usage|limit) resets? (?:on|at) |每(?:星期|週|周)[^\n]{0,20}?[於于]\s*)([\w ,:/.-]{1,40}?)(?=重[置設设]|\n|$)", weekly)
    balance = re.search(r"(?i)(?:剩[余餘]\s*[\d,.]+[ \w]{0,15}|[\d,.]+[KMBT]?\s+tokens?\s+left)", extra)
    return {"weeklyUsedPercent": percent(weekly), "plan": tier[1].strip() if tier else None,
            "resetText": reset[1].strip() if reset else None, "extraUsedPercent": percent(extra),
            "balance": balance[0].strip() if balance else None}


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


USER = '[class*="chat-user-bubble"], [data-message-author-role="user"]'
ATTACHMENT = '[data-testid^="hatch-chat-attachment-presentation-"]'
MEDIA = f':is({ATTACHMENT},{BUBBLE}) :is(img,video):not(form *, {USER.split(",")[0]} *, [data-message-author-role="user"] *)'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(text):
    return digest(" ".join(text.split()).encode())


def checkpoint(page, prompt, references):
    replies = page.locator(BUBBLE).all_inner_texts()
    sources = page.locator(MEDIA).evaluate_all("(els) => els.map(e=>e.currentSrc||e.src||'')")
    if len(sources) > 256 or len(replies) > 256:
        raise WebError(409, "Muse thread has too much prior history")
    return {"messages": len(replies), "users": page.locator(USER).count(),
            "previous": [fingerprint(t) for t in replies],
            "media": [fingerprint(src) for src in sources if src],
            "inputs": [digest(f["buffer"]) for f in references],
            "prompt": fingerprint(prompt), "thread": thread_id(page)}


def owns_turn(prompts, baseline):
    return (bool(baseline) and bool(prompts)
            and len(prompts) == baseline.get("users", 0) + 1
            and fingerprint(prompts[-1]) == baseline.get("prompt"))


def before_send(command, baseline):
    emit(submitting=True, baseline=baseline)
    if command.get("confirmSubmit"):
        ready, _, _ = select.select([sys.stdin], [], [], 20)
        if not ready or sys.stdin.readline().strip() != "submit":
            raise WebError(409, "Muse submission was not confirmed")


def navigate(page, thread, timeout):
    response = page.goto(ORIGIN + "/thread/" + (thread or "new"), wait_until="domcontentloaded", timeout=timeout)
    if response and response.status in (401, 403, 429):
        raise WebError(response.status, "Muse Web workspace navigation denied")
    if urlsplit(page.url).path.rstrip("/") in ("/login", "/signin", "/sign-in"):
        raise WebError(401, "Muse Web requires sign-in")


def composer_ready(page):
    # Check page readiness before selecting any files. Never navigate again
    # after uploads start or when resuming a submitted job.
    from playwright.sync_api import TimeoutError as BrowserTimeout
    for attempt in range(2):
        if page.locator('input[type=password]:visible, [data-testid*="login-button"]:visible').count():
            raise WebError(401, "Muse Web requires sign-in")
        try:
            page.wait_for_function(r"""() => {
                const input=Array.from(document.querySelectorAll('textarea')).find(e=>e.getClientRects().length);
                return input && !input.disabled && !input.readOnly &&
                    !document.querySelector('[data-testid="hatch-connecting"]') &&
                    !/(?:^|\n)(?:Connecting\.\.\.|Still sending|正在连接|正在連線)(?:\n|$)/i.test(document.body.innerText);
            }""", timeout=15000)
            return page.locator("textarea:visible").last
        except BrowserTimeout:
            if page.get_by_text(re.compile(r"^(?:Sign in|Log in|登录|登入)$", re.I)).count():
                raise WebError(401, "Muse Web requires sign-in")
            if attempt or thread_id(page) or page.locator(USER).count():
                raise WebError(503, "Muse Web editor is unavailable")
            if cancelled():
                raise WebError(409, "Muse request cancelled")
            navigate(page, None, 15000)


def attachment_count(page):
    return page.evaluate("""() => {
        const box=Array.from(document.querySelectorAll('textarea')).filter(e=>e.getClientRects().length).at(-1);
        const root=box?.closest('form,[data-testid="hatch-composer"]') || box?.parentElement?.parentElement || document.body;
        const visible=sel=>Array.from(root.querySelectorAll(sel)).filter(e=>e.getClientRects().length);
        if(visible('[data-upload-error],[data-upload-state=failed]').length) return -1;
        if(visible('[aria-busy=true],[data-uploading=true],[role=progressbar],[data-upload-state=uploading]').length) return null;
        return Math.max(visible('[data-testid*=upload-preview],[data-testid*=composer-attachment-preview]').length,
            visible('button[aria-label*="Remove attachment" i],button[aria-label*="移除附件"],button[aria-label*="删除附件"]').length);
    }""")


def references(command, page):
    images = command.get("images") or ([command["image"]] if command.get("image") else [])
    files = [{"name": f"reference-{i}." + item["mime"].split("/")[1], "mimeType": item["mime"],
              "buffer": base64.b64decode(item["data"], validate=True)} for i, item in enumerate(images)]
    if not files:
        return files
    if attachment_count(page) != 0:
        raise WebError(409, "Muse editor has unexpected prior attachments")
    deadline = time.monotonic() + 45
    for count, file in enumerate(files, 1):
        page.locator('input[type="file"]').first.set_input_files([file], timeout=5000)
        stable = 0
        while time.monotonic() < deadline:
            if cancelled():
                raise WebError(409, "Muse upload cancelled")
            mounted = attachment_count(page)
            if mounted == -1:
                raise WebError(422, "Muse reference upload failed")
            stable = stable + 1 if mounted == count else 0
            if stable >= 3:
                break
            page.wait_for_timeout(200)
        else:
            raise WebError(422, "Muse did not confirm all reference attachments")
    return files


def media_diagnosis(text, error_code=None, *, video=True):
    # Read a service code only from the current assistant container. Model
    # prose containing the literal error code is not a service response.
    text = " ".join(unicodedata.normalize("NFKC", text).lower().split())
    if len(text) > 2000:
        return None
    if video:
        # Remove only a final, standalone offer to switch media. Keep the
        # original question/quotation and recovery checks on the diagnosis.
        text = re.sub(
            r"(?:[.!。!,]\s*)(?:would you like (?:me )?to (?:try|generate|create) an image(?: instead)?"
            r"|(?:是否|要不要)(?:改为|改為|换成|換成|改成)(?:生成)?(?:图片|圖片|图像|圖像))\?$",
            "", text,
        )
    if re.search(
        r"\?|[“”「」『』\"`]|(?:^|\s)>|\b(?:quoted?|said|says|example|if|whether|(?<!could )not|never|hasn['’]t|haven['’]t|isn['’]t)\b"
        r"|\bno\s+(?:\w+\s+){0,3}(?:video|media|generation|quota|limit)\b"
        r"|(?:未|没|沒)(?:有)?(?:失败|失敗)"
        r"|(?:并非|並非|尚可|例如|如果|引用|是否|吗|嗎|尚未|还没|還沒|暂未|暫未)"
        r"|(?:未|没|沒)(?:有)?(?:用完|达到|達到|耗尽|耗盡|用尽|用盡|超过|超過|触及|觸及)"
        r"|(?:额度|額度|配额|配額|限额|限額).{0,8}(?:未|没|沒)(?!能)", text
    ):
        return None
    if re.search(
        r"\b(?:generating|rendering(?! failed)|pending|queued|in progress|has (?:been )?reset|was reset|restored|available again|resumed|video (?:is )?ready|successfully generated)\b"
        r"|正在(?:生成|渲染)|生成中|渲染中|排队|排隊|已恢复|已恢復|已重置|可继续|可繼續|生成成功|生成完成|已生成视频|已生成影片", text
    ):
        return None
    if re.search(r"\bapi\b|接口|(?:图片|圖片|图像|圖像|image).{0,18}(?:额度|額度|配额|配額|quota|limit|allowance)", text):
        return None
    if video and (error_code == "video_weekly_budget_exhausted" or re.search(
        r"\b(?:video|media)(?: generation)?(?: weekly| daily| rolling 24\s*h)? (?:quota|limit|allowance)\s+(?:(?:has been|is|was)\s+)?(?:exhausted|reached|exceeded|used up|depleted)\b"
        r"|\byou(?:['’]ve| have)? (?:reached|exceeded|used up) your (?:weekly |daily )?(?:video|media)(?: generation)? (?:limit|quota)\b"
        r"|(?:视频|視頻|影片|媒体|媒體)[^。！？.!?]{0,32}(?:额度|額度|配额|配額|限额|限額)(?:已经|已經|已)?(?:用完|耗尽|耗盡|用盡|达到上限|達到上限|不足)", text
    )):
        return (429, "muse_media_quota_exhausted")
    if re.search(r"service (?:is )?(?:busy|unavailable)|(?:服务|服務|系统|系統).{0,6}(?:繁忙|忙碌|暂不可用)", text):
        return (503, "muse_media_busy")
    if re.search(r"(?:could not|cannot|unable to|failed to|can't) (?:be )?(?:generate|create|provide|render)|(?:upload|generation|rendering) failed|(?:无法|無法|不能|未能|不支持).{0,8}(?:生成|提供视频|提供影片)|(?:生成|上传|上傳|製作|渲染).{0,6}(?:失败|失敗|未成功)", text):
        return (422, "muse_media_refused")
    return None


def viewer_asset(page, poster, baseline, thread):
    # No existing modal or hidden earlier video may become the result.
    dialog = page.locator('dialog[open]:visible,[role="dialog"]:visible,[aria-modal=true]:visible')
    if dialog.count() or not poster.is_visible():
        return None
    source = poster.evaluate("""el => {
        const wrapper=el.closest('[data-hatch-video-wrapper],[data-media-type=video],[data-testid*=presentation-video]');
        if(!wrapper || el.closest('a,form,button[type=submit]'))return null;
        return el.currentSrc||el.src||'';
    }""")
    if source is None or (source and fingerprint(source) in baseline["media"]):
        return None
    previous = page.locator("video").evaluate_all("els => els.map(e=>e.currentSrc||e.src).filter(Boolean)")
    excluded = {**baseline, "media": baseline["media"] + [fingerprint(src) for src in previous]}
    from playwright.sync_api import TimeoutError as BrowserTimeout
    try:
        poster.click(timeout=1500)
    except BrowserTimeout:
        # The final video can replace or cover the poster between two polls.
        # Never force the click through an overlay or re-submit the prompt.
        return None
    try:
        for _ in range(12):
            page.wait_for_timeout(250)
            if thread_id(page) != thread or not owns_turn(page.locator(USER).all_inner_texts(),baseline):
                return None
            if cancelled():
                raise WebError(409, "Muse media task cancelled")
            video = dialog.locator("video")
            if dialog.count() == 1 and video.count() == 1:
                result = read_asset(video.first, True, excluded)
                if result:
                    return result
        return None
    finally:
        if dialog.count():
            page.keyboard.press("Escape")


def turn_text(page, baseline, media=False):
    # Keep every new assistant bubble following the last user message. Read
    # them in a single snapshot so DOM re-rendering cannot mix two polls.
    parts = page.locator(BUBBLE).evaluate_all("""(els,[sel,n])=>{
        const user=Array.from(document.querySelectorAll(sel)).at(-1);
        return els.slice(n).filter(el=>(!user||(user.compareDocumentPosition(el)&4))
            && !el.closest('[role=status],[aria-hidden=true]') && el.getClientRects().length)
            .map(el=>{
                const code = el.getAttribute("data-error-code");
                if (!el.querySelector('[role=status],[aria-hidden=true],[data-testid*=generation-status]'))
                    return [el.innerText.trim(),code];
                const copy=el.cloneNode(true);
                copy.querySelectorAll('[role=status],[aria-hidden=true],[data-testid*=generation-status]').forEach(e=>e.remove());
                return [copy.textContent.trim(),code];
            });
    }""", [USER,baseline["messages"]])
    if media:
        return media_turn(parts, baseline["previous"], video=media == "video")
    return "\n\n".join(text for text, _ in parts if text)


def media_turn(parts, previous, *, video=True):
    fresh = [(text, code) for text, code in parts if (text or code) and fingerprint(text) not in previous]
    message = "\n\n".join(text for text, _ in fresh)
    # Keep the whole turn for the stability check. Only the newest bubble can
    # settle the task, and its service code belongs to that bubble alone.
    latest, code = fresh[-1] if fresh else ("", None)
    return (message, code), media_diagnosis(latest, code, video=video)



def read_asset(media, is_video, baseline):
    candidate = media.evaluate("""el=>{
        if (el.closest('video,[data-hatch-video-wrapper],[data-testid*=presentation-video],[data-testid*=poster],[data-testid*=thumbnail-video],[data-media-type=video]') && el.tagName==='IMG') return null;
        const original=el.dataset.originalSrc||el.dataset.originalUrl||el.closest('a[download]')?.href;
        const src=el.currentSrc||el.src;
        if (!original && (el.matches('[data-thumbnail=true]') || /[?&](?:thumbnail|thumb)=/.test(src))) return null;
        const measured=el.readyState>=1 && (!original || new URL(original,location.href).href===src);
        return {src,url:original||src,durationMs:measured&&Number.isFinite(el.duration)&&el.duration>0?Math.round(el.duration*1000):null};
    }""")
    if not candidate or not candidate["url"] or any(fingerprint(candidate[k]) in baseline["media"] for k in ("src","url")):
        return None
    result = media.evaluate("""async (element, [source,limit]) => {
        const url = new URL(source, location.href);
        if (url.origin !== location.origin || !['https:', 'blob:'].includes(url.protocol)) return null;
        const response = await fetch(url, {redirect:'error',signal:AbortSignal.timeout(15000)});
        if (!response.ok || +response.headers.get('content-length') > limit) return null;
        const reader=response.body.getReader(), parts=[]; let size=0;
        for (;;) { const {done,value}=await reader.read(); if(done) break;
            size+=value.length; if(size>limit){await reader.cancel();return null;} parts.push(value); }
        const mime=response.headers.get('content-type')?.split(';')[0];
        if(!['image/png','image/jpeg','image/webp','video/mp4','video/webm'].includes(mime)) return null;
        const data=new Uint8Array(await new Blob(parts).arrayBuffer());
        let raw=''; for(let i=0;i<data.length;i+=32768) raw+=String.fromCharCode(...data.subarray(i,i+32768));
        return {mime,data:btoa(raw)};
    }""", [candidate["url"], MAX_MEDIA])
    if not result or not result["mime"].startswith("video/" if is_video else "image/"):
        return None
    data = base64.b64decode(result["data"], validate=True)
    valid = {"image/png": data.startswith(b"\x89PNG\r\n\x1a\n"), "image/jpeg": data.startswith(b"\xff\xd8\xff"),
             "image/webp": data.startswith(b"RIFF") and data[8:12] == b"WEBP",
             "video/mp4": data[4:8] == b"ftyp", "video/webm": data.startswith(b"\x1aE\xdf\xa3")}
    if not valid[result["mime"]] or digest(data) in baseline["inputs"]:
        return None
    return {**result, "durationMs": candidate["durationMs"]}


def run(context, command):
    info = session(context)
    emit(authenticated=True)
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
    emit(workspace=True)
    emit(session=cookie_snapshot(context))
    page = context.new_page()
    page.route("**/*", lambda route: route.continue_() if trusted_browser_url(route.request.url) else route.abort())
    action, thread = command["action"], command.get("thread")
    if thread and (not re.fullmatch(r"[a-zA-Z0-9_-]{1,160}", thread) or thread == "new"):
        raise WebError(400, "Invalid Muse thread")
    navigate(page, thread, 30000)
    if thread and thread_id(page) != thread:
        raise WebError(409, "Muse thread is no longer available")
    if action == "quota":
        observation = inspect_quota(page)
        emit(ready=True)
        return observation
    if action == "cancel":
        if (thread and owns_turn(page.locator(USER).all_inner_texts(), command.get("baseline"))
                and page.locator(STOP).first.is_visible()):
            page.locator(STOP).first.click(timeout=5000)
            page.locator(STOP).first.wait_for(state="hidden", timeout=5000)
            return {"stopped": True}
        return {"stopped": False}
    if cancelled():
        raise WebError(409, "Muse media task cancelled")
    if not thread:
        composer = composer_ready(page)
        emit(ready=True)
        files = references(command, page)
        composer.fill(command["prompt"])
        send = page.locator('[data-testid="hatch-composer-send-button"]:visible,[data-testid="composer-send-button"]:visible')
        use_button = send.count() > 0
        if use_button:
            send.last.click(trial=True, timeout=15000)
        elif files:
            raise WebError(422, "Muse could not confirm attachment submission readiness")
        if cancelled():
            raise WebError(409, "Muse media task cancelled")
        baseline = checkpoint(page, command["prompt"], files)
        if files and attachment_count(page) != len(files):
            raise WebError(422, "Muse attachments changed before submission")
        before_send(command, baseline)
        if cancelled() or (files and attachment_count(page) != len(files)):
            raise WebError(409, "Muse submission interrupted")
        if use_button:
            send.last.click(timeout=2000)
        else:
            composer.press("Enter")
    else:
        emit(ready=True)
        baseline = command.get("baseline")
        if not baseline:
            raise WebError(409, "Muse thread lacks submission evidence")
    deadline = time.monotonic() + (180 if action == "text" else 480)
    first_byte = time.monotonic() + 60
    previous, stable, saved = "", 0, thread
    emitted, sequence = "", 0
    candidate_since, next_viewer = None, 0
    while time.monotonic() < deadline:
        if cancelled():
            stop = page.locator(STOP).first
            if (saved and thread_id(page) == saved and owns_turn(page.locator(USER).all_inner_texts(), baseline)
                    and stop.is_visible()):
                stop.click(timeout=5000)
            raise WebError(409, "Muse media task cancelled")
        current = thread_id(page)
        if saved and current != saved:
            raise WebError(409, "Muse thread changed while reading the result")
        if current and not saved and current != baseline.get("thread"):
            saved = current
            emit(thread=saved)
        prompts = page.locator(USER).all_inner_texts()
        # On reload, a second identical user prompt is a different turn.
        advanced = owns_turn(prompts, baseline)
        if not thread and saved and not prompts and baseline["users"] == 0:
            # Some fresh pages do not echo the prompt. Never use this fallback
            # for a recovered thread, refusal, quota or viewer interaction.
            advanced = True
        busy = page.locator(f":is({STOP}):visible").count() > 0 or page.locator(
            '[data-testid="hatch-generating"]:visible,[data-generation-state="pending"]:visible').count() > 0
        if busy or not advanced:
            stable = 0
            candidate_since = None
        if advanced:
            replies = page.locator(BUBBLE)
            n = replies.count()
            fresh = n > baseline["messages"]
            if action == "text" and fresh:
                text = turn_text(page, baseline)
                if len(text.encode()) > 1024 * 1024:
                    raise WebError(502, "Muse reply exceeded the text limit")
                if text and fingerprint(text) not in baseline["previous"]:
                    if not text.startswith(emitted):
                        raise WebError(502, "Muse rewrote already delivered text")
                    stable = stable + 1 if text == previous and not busy else 0
                    if command.get("stream") and previous and text.startswith(previous) and len(previous) > len(emitted):
                        sequence += 1
                        emit(delta=previous[len(emitted):], sequence=sequence)
                        emitted = previous
                    if stable >= 6:
                        return {"text": text}
                    previous = text
            elif action != "text" and not busy and saved:
                # Limit selection to the new assistant turn or its separate media presentation.
                selector = "video" if action == "video" else "img"
                targets = page.locator(MEDIA).all()
                direct, posters = [], []
                for target in reversed(targets):
                    matches = target.evaluate("(e,tag)=>e.tagName.toLowerCase()===tag", selector)
                    if not matches and (action != "video" or not prompts or not target.evaluate(
                            "e=>!!e.closest('[data-hatch-video-wrapper],[data-media-type=video],[data-testid*=presentation-video]')")):
                        continue
                    if not target.evaluate("""(e,[bubble,user,count])=>{
                        const owner=e.closest(bubble);
                        const all=Array.from(document.querySelectorAll(bubble));
                        const lastUser=Array.from(document.querySelectorAll(user)).at(-1);
                        if (lastUser && !(lastUser.compareDocumentPosition(e)&4)) return false;
                        if (owner) return all.indexOf(owner)>=count;
                        return !!lastUser && !e.closest('[class*="group/msg"]');
                    }""", [BUBBLE, USER, baseline["messages"]]):
                        continue
                    (direct if matches else posters).append(target)
                if direct or posters:
                    candidate_since = candidate_since or time.monotonic()
                    if time.monotonic() - candidate_since >= 0.75:
                        for target in direct:
                            result = read_asset(target, action == "video", baseline)
                            if result:
                                return result
                        if posters and time.monotonic() >= next_viewer:
                            for poster in posters[:4]:
                                result = viewer_asset(page, poster, baseline, saved)
                                if result:
                                    return result
                            next_viewer = time.monotonic() + 10
                if prompts and fresh and not direct and not posters:
                    message, failure = turn_text(page, baseline, media=action)
                    stable = stable + 1 if failure and message == previous else 0
                    previous = message
                    if failure and stable >= 5:
                        raise WebError(*failure)
                else:
                    stable = 0
        if action == "text" and not previous and time.monotonic() > first_byte:
            raise WebError(504, "Muse Web did not begin a new reply")
        page.wait_for_timeout(300 if action == "text" else 500)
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
