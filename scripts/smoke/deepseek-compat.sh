#!/usr/bin/env bash
# Local acceptance only. Requires openai for python3 and node, codex and claude.
set -euo pipefail
export RUST_MIN_STACK="${RUST_MIN_STACK:-67108864}"
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
server_pid=
cleanup() {
    if [[ -n "$server_pid" ]]; then
        kill "$server_pid" 2>/dev/null || true
        wait "$server_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT
binary=${DEEPSEEK_TEST_BINARY:-}
if [[ -z "$binary" ]]; then
    binary=$(cargo test --locked --lib --no-run --message-format=json | python3 -c '
import json,sys
for x in map(json.loads, sys.stdin):
    if x.get("executable") and x["target"]["name"]=="tokenswitch_client":
        print(x["executable"])')
fi
: >"$tmp/server"
"$binary" deepseek_sdk_loopback --ignored --nocapture >"$tmp/server" 2>&1 &
server_pid=$!
for _ in {1..150}; do
    if grep -q '^DEEPSEEK_LOCAL=' "$tmp/server"; then break; fi
    if ! kill -0 "$server_pid" 2>/dev/null; then cat "$tmp/server"; exit 1; fi
    sleep 0.1
done
base=$(sed -n 's/^DEEPSEEK_LOCAL=//p' "$tmp/server")
[[ "$base" =~ ^http://127\.0\.0\.1:[0-9]+/v1$ ]] || exit 1
export DEEPSEEK_LOCAL="$base" NO_PROXY=127.0.0.1
python3 - <<'PY'
import asyncio, os
from openai import OpenAI, AsyncOpenAI, NotFoundError
cfg=dict(base_url=os.environ['DEEPSEEK_LOCAL'],api_key='fixture',max_retries=0,timeout=15)
model='deepseek-v4-pro'
with OpenAI(**cfg) as api:
    first=api.responses.create(model=model,input='sdk root')
    assert 'answer' in first.output_text
    assert api.responses.retrieve(first.id).id==first.id
    with api.responses.stream(model=model,input='child',previous_response_id=first.id) as stream:
        child=stream.get_final_response()
        assert child.previous_response_id==first.id and 'answer' in child.output_text
    api.responses.delete(first.id)
    try: api.responses.retrieve(first.id)
    except NotFoundError: pass
    else: raise AssertionError('deleted response was still accessible')
async def check():
    async with AsyncOpenAI(**cfg) as api:
        async with api.responses.stream(model=model,input='async',store=False) as stream:
            answer=await stream.get_final_response()
            assert answer.status=='completed' and 'answer' in answer.output_text
            try: await api.responses.retrieve(answer.id)
            except NotFoundError: pass
            else: raise AssertionError('store=false produced a retrievable response')
asyncio.run(check())
print('Python sync and async SDK passed')
PY
node <<'JS'
const {OpenAI}=require("openai")
const assert=require("node:assert/strict")
const client=new OpenAI({baseURL:process.env.DEEPSEEK_LOCAL,apiKey:"fixture",maxRetries:0,timeout:15000})
;(async()=>{
    const model="deepseek-v4-pro"
    const root=await client.responses.create({model,input:"sdk"})
    const stream=client.responses.stream({model,input:"branch",previous_response_id:root.id})
    const result=await stream.finalResponse()
    assert.equal(result.status,"completed")
    assert.match(result.output_text,/answer/)
    assert.equal((await client.responses.retrieve(result.id)).id,result.id)
    const chat=await client.chat.completions.create({model,messages:[{role:"user",content:"hello"}]})
    assert.match(chat.choices[0].message.content,/answer/)
    console.log("JavaScript SDK passed")
})().catch(error=>{console.error(error);process.exitCode=1})
JS
mkdir "$tmp/home" "$tmp/codex" "$tmp/project"
cd "$tmp/project"
local_env=(env -i PATH="$PATH" HOME="$tmp/home" NO_PROXY=127.0.0.1 HTTPS_PROXY=http://127.0.0.1:1 HTTP_PROXY=http://127.0.0.1:1)
"${local_env[@]}" CODEX_HOME="$tmp/codex" DS_LOCAL_KEY=fixture timeout 35 codex exec --skip-git-repo-check --ephemeral --sandbox read-only \
    -c 'model_provider="fixture"' -c 'model_providers.fixture.name="fixture"' \
    -c "model_providers.fixture.base_url=\"$base\"" -c 'model_providers.fixture.env_key="DS_LOCAL_KEY"' \
    -c 'model_providers.fixture.wire_api="responses"' -m deepseek-v4-pro \
    -o "$tmp/codex-result" "Reply with answer only" >"$tmp/codex-log" 2>&1 || { tail -30 "$tmp/codex-log"; exit 1; }
grep -q answer "$tmp/codex-result"
echo 'Codex CLI passed'
"${local_env[@]}" ANTHROPIC_BASE_URL="${base%/v1}" ANTHROPIC_API_KEY=fixture CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
    timeout 35 claude -p 'Reply with answer only' --model deepseek-v4-pro --tools '' --no-session-persistence >"$tmp/claude-result" 2>&1 || { tail -30 "$tmp/claude-result"; exit 1; }
grep -q answer "$tmp/claude-result"
echo 'Claude Code passed'
