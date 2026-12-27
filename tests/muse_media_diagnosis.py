"""Pure text and turn classification. No browser, network, or account."""
from pathlib import Path
import runpy
import unittest

worker = runpy.run_path(str(Path(__file__).resolve().parents[1] / "src/clients/muse_web/browser.py"))
diagnose = worker["media_diagnosis"]
turn = worker["media_turn"]


class MediaDiagnosis(unittest.TestCase):
    def test_video_exhaustion_with_alternative_offer_is_scoped_to_current_task(self):
        code = "video_weekly_budget_exhausted"
        for text in ("Video limit reached. Would you like to try an image?",
                     "本周视频生成额度已耗尽，是否改为图片？", "Weekly video allowance depleted"):
            for attr in (None, code):
                self.assertEqual(turn([(text, attr)], [])[1], (429, "muse_media_quota_exhausted"))
                self.assertIsNone(turn([(text, attr)], [], video=False)[1])
                self.assertIsNone(turn([(text, attr), ("Still generating", None)], [])[1])
                self.assertIsNone(turn([(text, attr)], [worker["fingerprint"](text)])[1])
        for text in ("Video limit not reached. Would you like to try an image?",
                     "Video limit has been reset. Would you like to try an image?",
                     "Video limit reached? Would you like to try an image?",
                     "She said: Video limit reached. Would you like to try an image?",
                     "Image quota exhausted", "API video allowance depleted",
                     "本周视频额度已恢复，是否改为图片？", "视频生成中，是否改为图片？",
                     "已生成视频，服务繁忙", "Your video is ready. Service is busy."):
            self.assertIsNone(diagnose(text, code), text)

    def test_confirmed_only(self):
        exhausted = (429, "muse_media_quota_exhausted")
        for text in ("Video limit reached", "本周视频生成额度已耗尽",
                     "You've reached your weekly video generation limit."):
            self.assertEqual(diagnose(text), exhausted)
        for text in ("未能生成视频", "Could not generate video", "Rendering failed"):
            self.assertEqual(diagnose(text), (422, "muse_media_refused"), text)
        self.assertEqual(diagnose("", "video_weekly_budget_exhausted"), exhausted)
        for text in ("Video limit not reached", "Video limit reached?", "视频额度尚未用完",
                     "视频额度没有达到上限", "尚未生成视频", "视频还没生成",
                     "Video limit has reset", "Video quota restored", "视频额度已恢复",
                     "Video limit reached. Still generating.", "video_weekly_budget_exhausted",
                     "She said: Video limit reached", "“视频额度已耗尽”", "视频额度已耗尽？"):
            self.assertIsNone(diagnose(text), text)

    def test_negation_recovery_and_unrelated_resources(self):
        for text in ("No video quota was exhausted.", "The video limit was reached. It has been reset.",
                     "Your daily API quota is exhausted.", "视频生成没有失败。", "视频生成并未失败。",
                     "影片生成並沒有失敗。", "Your video API quota was reached."):
            self.assertIsNone(diagnose(text), text)

    def test_only_the_latest_bubble_can_end_a_turn(self):
        code = "video_weekly_budget_exhausted"
        progress = ("Still generating", None)
        error = ("Failed", code)
        self.assertEqual(turn([progress, error], [])[1], (429, "muse_media_quota_exhausted"))
        self.assertIsNone(turn([error, progress], [])[1])
        self.assertIsNone(turn([progress, ("Failed " + code, None)], [])[1])
        self.assertIsNone(turn([progress, error], [worker["fingerprint"]("Failed")])[1])
        self.assertIsNone(turn([("Video quota exhausted", None), ("It has been reset.", None)], [])[1])

    def test_multiple_bubbles_and_old_results(self):
        prior = "Video limit reached"
        self.assertIsNone(turn([(prior, None), ("Still generating", None)], [])[1])
        self.assertIsNone(turn([(prior, None), ("Working", None)], [worker["fingerprint"](prior)])[1])
        self.assertEqual(turn([("Service is busy", None)], [])[1][0], 503)
        self.assertEqual(turn([("Generation failed", None)], [])[1][0], 422)


if __name__ == "__main__":
    unittest.main()
