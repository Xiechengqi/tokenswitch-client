"""Local subprocess peer for testing Rust job ownership, cancellation and recovery."""
import json
import sys

def emit(**fields):
    print(json.dumps(fields), flush=True)

request = json.loads(sys.stdin.readline())
action = request["action"]
assert request["cookie"].startswith("hatch_sess=")
if action == "quota":
    emit(result={"plan": "Pro plan", "weeklyUsedPercent": 0})
elif action == "text":
    emit(result={"text": "fixture answer"})
elif action == "cancel":
    emit(result={})
else:
    if request.get("thread"):
        assert "prompt" not in request and request["thread"] == "fixture-thread"
    else:
        emit(submitting=True)
        emit(thread="fixture-thread")
    if "hold" in request.get("prompt", ""):
        assert sys.stdin.readline().strip() == "cancel"
        emit(error="Muse media task cancelled", status=409)
    else:
        emit(result={"mime": "video/mp4" if action == "video" else "image/png", "data": "Zml4dHVyZQ=="})
emit(session={"cookie": "hatch_sess=rotated", "expiresAt": 0})
