"""Exercise the browser driver on a local, intercepted Muse page with ordinary Chromium."""
import base64
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import time
import unittest
from unittest.mock import patch
from playwright.sync_api import sync_playwright

SOURCE = Path(__file__).resolve().parents[2] / "src/clients/muse_web/browser.py"
spec = importlib.util.spec_from_file_location("muse_browser", SOURCE)
browser = importlib.util.module_from_spec(spec)
spec.loader.exec_module(browser)
PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/X1sAAAAASUVORK5CYII="
PAGE = """<textarea></textarea><input type=file><button data-testid="hatch-composer-send-button">Send</button>
<button data-testid="hatch-dock-more" onclick="document.querySelector('#settings').hidden=false">More</button>
<button id="settings" hidden onclick="document.querySelector('[role=dialog]').hidden=false">Settings</button>
<div role="dialog" hidden>Pro plan<br>Weekly limit resets on Sep 30<br>0% used<br>Additional tokens 91% used</div>
<script>document.querySelector('button').onclick=async()=>{
history.replaceState({},'', '/thread/fixture-123');
const el=document.createElement('div');el.className='hatch-agent-bubble-bg';el.innerText='fixture answer';
const img=document.createElement('img');
img.src=URL.createObjectURL(await (await fetch('data:image/png;base64,PNGDATA')).blob());
const video=document.createElement('video');video.preload='none';
video.src=URL.createObjectURL(new Blob(['0000ftypfixture movie'],{type:'video/mp4'}));
el.append(img,video);document.body.append(el);};</script>""".replace("PNGDATA",PNG)


class Session:
    status = 200
    def __init__(self):
        self.states = ["SLEEPING", "RUNNING"]
        self.wakes = 0
    def get(self, url, **kw):
        assert url == browser.ORIGIN + "/api/session"
        return self
    def post(self, url, **kw):
        assert url.endswith("/api/hatch/vm/wake") and kw["data"]["vm_id"] == "fixture"
        self.wakes += 1
        return self
    def json(self):
        return {"status": "assigned", "vm_state": self.states.pop(0) if self.states else "RUNNING", "vm_id":"fixture"}


class BrowserFixture(unittest.TestCase):
    def test_quota_keeps_weekly_and_additional_usage_separate(self):
        self.assertIsNone(browser.quota_observation("Pro plan\nWeekly limit resets on Friday\nAdditional tokens 91% used")["weeklyUsedPercent"])
        self.assertEqual(browser.quota_observation("目前方案: Pro\n每週上限將於週五重設\n已使用 ０％\n額外代幣 ９０％")["weeklyUsedPercent"], 0)

    def test_localized_usage_does_not_mix_windows_or_profile(self):
        for source, expected in [("已用 ０％", 0), ("已使用 １２．７５％", 12.75),
                                 ("101% used", None), ("-3% used", None),
                                 ("每星期上限會於 10月30日重設\n已用 7%", 7),
                                 ("Profile\n99% used\nUsage\nFree plan\n0% used\nLanguage\n83% used", 0)]:
            self.assertEqual(browser.quota_observation(source)["weeklyUsedPercent"], expected)
        result = browser.quota_observation("用量\n免費計劃\n每星期上限會於 10月30日重設\n已用 7%\n額外的符元\n已使用 0%（剩餘 20 億個憑證）")
        self.assertEqual(result["balance"], "剩餘 20 億個憑證")
        self.assertEqual(result["extraUsedPercent"], 0)
        self.assertEqual(result["resetText"], "10月30日")
        self.assertIsNone(browser.quota_observation("Usage\nAdditional tokens\n0% used (2B tokens left)")["weeklyUsedPercent"])

    def test_delayed_reply_does_not_replay_history_and_streams_prefix(self):
        script = """<textarea></textarea><button data-testid="composer-send-button">Send</button>
        <div class=hatch-agent-bubble-bg>old reply<img src="/old.png"></div>
        <script>document.querySelector('button').onclick=()=>{
          history.replaceState({},'', '/thread/fresh');
          setTimeout(()=>{
             const reply=document.createElement('div');reply.className='hatch-agent-bubble-bg';
             reply.innerText='new'; document.body.append(reply);
             setTimeout(()=>{reply.innerText='new reply';},850);
          },2600);
        };</script>"""
        with sync_playwright() as pw, patch.object(browser, "cancelled", return_value=False):
            chrome = pw.chromium.launch(executable_path=shutil.which("google-chrome") or shutil.which("chromium"))
            for action in ("text","image","recovery"):
                with self.subTest(action=action):
                    context = chrome.new_context(service_workers="block")
                    class Workspace:
                        request=Session()
                        def cookies(self, urls): return []
                        def new_page(self):
                            page = context.new_page()
                            page.route=lambda pattern, handler: context.route(pattern, lambda route: route.fulfill(
                                content_type="text/html", body=script) if route.request.is_navigation_request() else route.abort())
                            return page
                    events=[]
                    def capture(**fields): events.append((time.monotonic(),fields))
                    start=time.monotonic()
                    with patch.object(browser,"emit",side_effect=capture):
                        if action=="text":
                            reply=browser.run(Workspace(), {"action":"text","prompt":"request","stream":True})
                            deltas=[(t,r) for t,r in events if "delta" in r]
                            self.assertEqual(reply["text"], "new reply")
                            self.assertEqual([r["sequence"] for t,r in deltas],[1,2])
                            self.assertEqual("".join(r["delta"] for t,r in deltas),reply["text"])
                            self.assertGreater(time.monotonic()-deltas[0][0],1)
                        elif action=="image":
                            with patch.object(browser,"cancelled",side_effect=lambda: time.monotonic()-start>2):
                                with self.assertRaises(browser.WebError) as failure:
                                    browser.run(Workspace(),{"action":"image","prompt":"request"})
                                self.assertEqual(failure.exception.status,409)
                        else:
                            with self.assertRaises(browser.WebError) as failure:
                                browser.run(Workspace(),{"action":"image","thread":"fresh"})
                            self.assertEqual(failure.exception.status,409)
                    context.close()
            chrome.close()

    def test_text_and_generated_image_with_isolated_contexts(self):
        with sync_playwright() as pw, patch.object(browser, "cancelled",return_value=False):
            chrome = pw.chromium.launch(executable_path=shutil.which("google-chrome") or shutil.which("chromium"))
            for action in ("text", "image", "edit", "video", "quota"):
                with self.subTest(action=action):
                    context = chrome.new_context(service_workers="block")
                    context.add_cookies([{
                        "name": "hatch_sess", "value": "original", "url": browser.ORIGIN,
                        "secure": True, "httpOnly": True,
                    }])
                    session = Session()
                    class Workspace:
                        request = session
                        def new_page(self):
                            page=context.new_page()
                            # Satisfy the fixed navigation locally; page.route is owned by the fixture.
                            context.route("https://muse.ai/**", lambda route: route.fulfill(
                                status=200, content_type="text/html", body=PAGE,
                                headers={"set-cookie": "hatch_sess=rotated; Path=/; Secure; HttpOnly; Max-Age=3600"},
                            ))
                            original_route=page.route
                            def route_page(pattern, handler):
                                original_route(pattern, lambda route: route.fallback() if browser.trusted_browser_url(route.request.url) else route.abort())
                            page.route=route_page
                            return page
                        def cookies(self,urls):
                            return context.cookies(urls)
                    command={"action":action,"prompt":"fixture request"}
                    if action=="edit":
                        command["image"]={"mime":"image/png","data":base64.b64encode(b"fixture input").decode()}
                    with patch("sys.stdout", new_callable=io.StringIO) as events:
                        result=browser.run(Workspace(),command)
                    self.assertEqual(session.wakes,1)
                    receipts=[json.loads(l) for l in events.getvalue().splitlines()]
                    self.assertIn({"session":{"cookie":"hatch_sess=original","expiresAt":0}},receipts)
                    rotated = browser.cookie_snapshot(context)
                    self.assertEqual(rotated["cookie"], "hatch_sess=rotated")
                    self.assertGreater(rotated["expiresAt"], time.time() * 1000)
                    if action != "quota":
                        self.assertIn({"thread":"fixture-123"},receipts)
                    if action=="text": self.assertEqual(result["text"],"fixture answer")
                    elif action=="quota":
                        self.assertEqual(result["weeklyUsedPercent"],0)
                        self.assertEqual(result["extraUsedPercent"],91)
                        self.assertEqual(result["resetText"],"Sep 30")
                    elif action=="video": self.assertEqual(base64.b64decode(result["data"]),b"0000ftypfixture movie")
                    else: self.assertEqual(result["data"],PNG)
                    context.close()
            chrome.close()

    def test_confirmation_precedes_click_and_only_a_late_new_video_is_returned(self):
        markup = """<textarea></textarea><button data-testid="composer-send-button">Send</button>
          <div class="hatch-agent-bubble-bg"><video src="/old" preload="none"></video></div>
          <script>window.clicks=0;document.querySelector("button").onclick=()=>{
            window.clicks++;
            history.replaceState({}, "", "/thread/just-started");
            const user=document.createElement("div");
            user.className="chat-user-bubble";user.textContent=document.querySelector("textarea").value;
            const reply=document.createElement("div");
            reply.className="hatch-agent-bubble-bg";
            reply.innerHTML='<div data-media-type="video"><img src="/cover"></div>';
            document.body.append(user,reply);
            setTimeout(()=>{
              const film=document.createElement("video");film.preload="none";
              film.src="/late";reply.append(film);
            }, 1250);
          };</script>"""
        with sync_playwright() as pw:
            chrome = pw.chromium.launch(executable_path=shutil.which("google-chrome") or shutil.which("chromium"))
            for decision in ("cancel", "submit"):
                context = chrome.new_context(service_workers="block")
                page = context.new_page()

                def serve(route):
                    if route.request.is_navigation_request():
                        route.fulfill(content_type="text/html", body=markup)
                    elif route.request.url.endswith("/cover"):
                        route.fulfill(content_type="image/png", body=base64.b64decode(PNG))
                    else:
                        route.fulfill(content_type="video/mp4", body=b"0000ftyp" + route.request.url.encode())

                class Workspace:
                    request = Session()
                    def cookies(self, urls): return []
                    def new_page(self):
                        page.route = lambda pattern, handler: context.route(pattern, serve)
                        return page

                read_fd, write_fd = os.pipe()
                os.set_blocking(read_fd, False)
                with os.fdopen(read_fd) as reader, os.fdopen(write_fd, "w") as writer:
                    def accept(**receipt):
                        if receipt.get("submitting"):
                            self.assertEqual(page.evaluate("window.clicks"), 0)
                            self.assertEqual(receipt["baseline"]["prompt"], browser.fingerprint("make video"))
                            print(decision, file=writer, flush=True)
                    with patch("sys.stdin", reader), patch.object(browser, "emit", side_effect=accept):
                        command = {"action":"video", "prompt":"make video", "confirmSubmit":True}
                        if decision == "cancel":
                            with self.assertRaises(browser.WebError) as error:
                                browser.run(Workspace(), command)
                            self.assertEqual(error.exception.status, 409)
                            self.assertEqual(page.evaluate("window.clicks"), 0)
                        else:
                            result = browser.run(Workspace(), command)
                            self.assertEqual(page.evaluate("window.clicks"), 1)
                            self.assertEqual(base64.b64decode(result["data"]), b"0000ftyphttps://muse.ai/late")
                context.close()
            chrome.close()

    def test_original_asset_and_media_signatures(self):
        with sync_playwright() as pw:
            chrome = pw.chromium.launch(executable_path=shutil.which("google-chrome") or shutil.which("chromium"))
            page = chrome.new_page()
            raw = base64.b64decode(PNG)
            def serve(route):
                path = route.request.url.split("/")[-1]
                if not path:
                    route.fulfill(content_type="text/html",body="""
                       <img id=thumb data-original-src="/full" src="/invalid">
                       <img id=bad src="/invalid">
                       <div data-media-type=video><img id=poster src="/full"></div>
                       <video id=movie src="/mock" preload="none"></video>
                       <input type=file multiple>""")
                else:
                    route.fulfill(content_type="video/mp4" if path=="mock" else "image/png", body=raw if path=="full" else b"html")
            page.route("**/*",serve)
            page.goto(browser.ORIGIN + "/")
            baseline={"media":[], "inputs":[]}
            self.assertIsNone(browser.read_asset(page.locator("#bad"),False,baseline))
            self.assertIsNone(browser.read_asset(page.locator("#movie"),True,baseline))
            self.assertIsNone(browser.read_asset(page.locator("#poster"),False,baseline))
            self.assertEqual(browser.read_asset(page.locator("#thumb"),False,baseline)["data"], PNG)
            baseline["inputs"]=[browser.digest(raw)]
            self.assertIsNone(browser.read_asset(page.locator("#thumb"),False,baseline))
            file={"mime":"image/png", "data":PNG}
            self.assertEqual(len(browser.references({"images":[file,file]},page)),2)
            chrome.close()

    def test_second_identical_prompt_cannot_be_recovered_or_cancelled_as_first(self):
        baseline = {"users": 0, "prompt": browser.fingerprint("render")}
        self.assertTrue(browser.owns_turn(["render"], baseline))
        self.assertFalse(browser.owns_turn(["render", "render"], baseline))
        self.assertFalse(browser.owns_turn(["different"], baseline))
        self.assertFalse(browser.owns_turn(["render"], None))

    def test_resume_requires_the_last_matching_user_turn(self):
        with sync_playwright() as pw, patch.object(browser,"cancelled",return_value=False):
            chrome=pw.chromium.launch(executable_path=shutil.which("google-chrome") or shutil.which("chromium"))
            for message in ("this turn","unrelated"):
                context=chrome.new_context(service_workers="block")
                class Workspace:
                    request=Session()
                    def cookies(self,urls): return []
                    def new_page(self):
                        page=context.new_page()
                        content=f'<div class="chat-user-bubble">{message}</div><div class="hatch-agent-bubble-bg"><img src="/result"></div>'
                        def serve(route):
                            if route.request.url.endswith("/result"):
                                route.fulfill(content_type="image/png",body=base64.b64decode(PNG))
                            else:
                                route.fulfill(content_type="text/html",body=content)
                        page.route=lambda pattern, handler: context.route(pattern,serve)
                        return page
                baseline={"prompt":browser.fingerprint("this turn"), "messages":0, "media":[], "inputs":[], "users":0, "previous":[]}
                command={"action":"image","thread":"existing","baseline":baseline}
                start=time.monotonic()
                with patch.object(browser,"emit") as output, patch.object(browser,"cancelled",side_effect=lambda:time.monotonic()-start>2.5):
                    if message=="this turn":
                        self.assertEqual(browser.run(Workspace(),command)["data"],PNG)
                    else:
                        with self.assertRaises(browser.WebError):
                            browser.run(Workspace(),command)
                    self.assertFalse(any(c.kwargs.get("submitting") for c in output.call_args_list))
                context.close()
            chrome.close()

    def test_missing_workspace_and_expired_session_are_distinct(self):
        for status, expected in [(401,401),(403,403),(200,409)]:
            session=Session()
            session.status=status
            session.json=lambda:{"status":"pending"}
            context=type("Context",(),{"request":session})()
            with self.assertRaises(browser.WebError) as failure:
                browser.session(context)
            self.assertEqual(failure.exception.status,expected)


if __name__ == "__main__":
    unittest.main()
