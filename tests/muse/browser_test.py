"""Exercise the browser driver on a local, intercepted Muse page with ordinary Chromium."""
import base64
import importlib.util
import io
import json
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
video.src=URL.createObjectURL(new Blob(['fixture movie'],{type:'video/mp4'}));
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
                    elif action=="quota": self.assertEqual(result,{"plan":"Pro plan","weeklyUsedPercent":0})
                    elif action=="video": self.assertEqual(base64.b64decode(result["data"]),b"fixture movie")
                    else: self.assertEqual(result["data"],PNG)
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
