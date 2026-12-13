"""Local subprocess peer for testing Rust job ownership, cancellation and recovery."""
import json
import sys

def emit(**fields):
    print(json.dumps(fields), flush=True)

request = json.loads(sys.stdin.readline())
action = request["action"]
assert request["cookie"].startswith("hatch_sess=")
if action == "quota":
    emit(result={"plan": "Pro plan", "weeklyUsedPercent": 0, "extraUsedPercent": 7.25,
                 "resetText": "10月30日", "balance": "剩餘 20 億個憑證"})
elif action == "text":
    if request.get("stream"):
        import time
        emit(sequence=1,delta="fixture ")
        time.sleep(0.4)
        emit(sequence=2,delta="answer")
    emit(result={"text": "fixture answer"})
elif action == "cancel":
    emit(result={})
else:
    if request.get("thread"):
        assert "prompt" not in request and request["thread"] == "fixture-thread"
    else:
        emit(submitting=True,baseline={"prompt":"fixture"})
        assert sys.stdin.readline().strip()=="submit"
        emit(thread="fixture-thread")
    if "recoverable" in request.get("prompt", ""):
        emit(error="read timeout after submission", status=504)
    elif "hold" in request.get("prompt", ""):
        assert sys.stdin.readline().strip() == "cancel"
        emit(error="Muse media task cancelled", status=409)
    else:
        emit(result={"mime": "video/mp4" if action == "video" else "image/png", "data": "MDAwMGZ0eXBmaXh0dXJl" if action=="video" else "iVBORw0KGgpmaXh0dXJl", "durationMs":3750})
emit(session={"cookie": "hatch_sess=rotated", "expiresAt": 0})
