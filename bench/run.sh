#!/usr/bin/env bash
set -euo pipefail

usage() { echo "usage: bench/run.sh --tool claude|codex|agy --task A|B|C --trial N [--label baseline|lite|smoke] [--base <commit>] [--dry-run] [--keep]" >&2; exit 2; }
TOOL= TASK= TRIAL= LABEL=smoke BASE=0a86c95dd3e59c4781b5206eeb4077822f6051f4 DRY=0 KEEP=0
while (($#)); do
  case "$1" in
    --tool) (($# >= 2)) || usage; TOOL=$2; shift 2;;
    --task) (($# >= 2)) || usage; TASK=$2; shift 2;;
    --trial) (($# >= 2)) || usage; TRIAL=$2; shift 2;;
    --label) (($# >= 2)) || usage; LABEL=$2; shift 2;;
    --base) (($# >= 2)) || usage; BASE=$2; shift 2;;
    --dry-run) DRY=1; shift;;
    --keep) KEEP=1; shift;;
    *) usage;;
  esac
done
[[ $TOOL == claude || $TOOL == codex || $TOOL == agy ]] || usage
[[ $TASK == A || $TASK == B || $TASK == C ]] || usage
[[ $TRIAL =~ ^[0-9]+$ ]] || usage
[[ $LABEL == baseline || $LABEL == lite || $LABEL == smoke ]] || usage
if [[ $TOOL == agy && ${BENCH_AGY_ALLOW_GLOBAL_MCP:-0} != 1 ]]; then
  GLOBAL_MCP_CONFIG="$HOME/.gemini/config/mcp_config.json"
  if ! python3 -I -c 'import json,os,sys; p=sys.argv[1]; ok=not os.path.exists(p) or os.path.getsize(p)==0
if not ok:
 try:
  d=json.load(open(p)); ok=isinstance(d,dict) and ("mcpServers" not in d or d["mcpServers"]=={})
 except Exception: ok=False
sys.exit(0 if ok else 1)' "$GLOBAL_MCP_CONFIG"; then
    echo "agy: global MCP config is not empty; set BENCH_AGY_ALLOW_GLOBAL_MCP=1 to override" >&2
    exit 5
  fi
fi
ROOT=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
RUNNER_COMMIT=$(git -C "$ROOT" rev-parse HEAD)
TMPROOT=$(mktemp -d "${TMPDIR:-/tmp}/fastsh-bench.XXXXXX")
TMPROOT=$(cd "$TMPROOT" && pwd -P)
WS="$TMPROOT/ws"
cleanup() { if ((KEEP)); then echo "kept workspace: $WS" >&2; else rm -rf "$TMPROOT"; fi; }
trap cleanup EXIT
mkdir -p "$WS"
git -C "$ROOT" archive --format=tar "$BASE" | tar -x -C "$WS"
rm -rf "$WS/bench" "$WS/CLAUDE.md" "$WS/AGENTS.md" "$WS/.orchestra"
mkdir -p "$WS/bench_task"
cp -R "$ROOT/bench/fixtures/task_$(printf '%s' "$TASK" | tr '[:upper:]' '[:lower:]')/input/." "$WS/bench_task/"
find "$WS/bench_task" -name .keep -delete
if [[ $TASK == B ]]; then
  python3 -I "$ROOT/bench/fixtures/task_b/gen_log.py" --out "$WS/bench_task/test.log"
  EXPECTED=$(python3 -I -c 'import json,sys;print(json.load(open(sys.argv[1]))["sha256"])' "$ROOT/bench/fixtures/task_b/grading/answers.json")
  ACTUAL=$(shasum -a 256 "$WS/bench_task/test.log" | awk '{print $1}')
  [[ $ACTUAL == "$EXPECTED" ]] || { echo "fixture sha256 mismatch: $ACTUAL" >&2; exit 3; }
fi
git -C "$WS" init -q
git -C "$WS" add -A
GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z git -C "$WS" -c user.name=bench -c user.email=bench@localhost commit --quiet -m "benchmark setup"
PROMPT=$(<"$ROOT/bench/prompts/$TASK.txt")
ARGS=()
if [[ $TOOL == claude ]]; then
  MODEL=${BENCH_CLAUDE_MODEL:-claude-opus-5-5}
  PERMISSION_MODE=acceptEdits+sandbox
  ARGS=(claude -p "$PROMPT" --output-format stream-json --verbose --model "$MODEL" --no-session-persistence --permission-mode acceptEdits --settings '{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true}}' --allowedTools WebFetch WebSearch)
  [[ -z ${BENCH_CLAUDE_EXTRA_ARGS:-} ]] || read -r -a EXTRA <<<"$BENCH_CLAUDE_EXTRA_ARGS"
elif [[ $TOOL == codex ]]; then
  MODEL=${BENCH_CODEX_MODEL:-gpt-6.2-sol}
  PERMISSION_MODE=workspace-write+network
  ARGS=(codex exec --json --ephemeral --skip-git-repo-check -m "$MODEL" -c "model_reasoning_effort=${BENCH_CODEX_EFFORT:-medium}" --sandbox workspace-write -c sandbox_workspace_write.network_access=true -C "$WS")
  [[ -z ${BENCH_CODEX_EXTRA_ARGS:-} ]] || read -r -a EXTRA <<<"$BENCH_CODEX_EXTRA_ARGS"
else
  MODEL=${BENCH_AGY_MODEL:-gemini-4-neon-medium}
  PERMISSION_MODE=accept-edits+sandbox
  AGY_ALLOW='"command(*)"'
  if [[ $LABEL == lite ]]; then AGY_ALLOW+=',"mcp(fastsh-lite/fetch)","mcp(fastsh-lite/digest)","mcp(fastsh-lite/run_batch)"'; fi
  ARGS=(agy -p "$PROMPT" --model "$MODEL" --mode accept-edits --sandbox --output-format stream-json --disable-slash-commands --print-timeout 1800s --settings "{\"permissions\":{\"allow\":[$AGY_ALLOW]}}")
  [[ -z ${BENCH_AGY_EXTRA_ARGS:-} ]] || read -r -a EXTRA <<<"$BENCH_AGY_EXTRA_ARGS"
fi
if [[ $LABEL == lite ]]; then
  BIN="${BENCH_LITE_BIN:-$ROOT/lite/target/release/fastsh-lite}"
  if ((!DRY)); then [[ -x $BIN ]] || { echo "build lite first" >&2; exit 4; }; fi
  mkdir -p "$TMPROOT/web-cache"
  if [[ $TOOL == claude ]]; then
    python3 -I -c 'import json,sys; json.dump({"mcpServers":{"fastsh-lite":{"type":"stdio","command":sys.argv[1],"args":["--root",sys.argv[2]],"env":{"FASTSH_LITE_CACHE_DIR":sys.argv[3]}}}},open(sys.argv[4],"w"))' "$BIN" "$WS" "$TMPROOT/web-cache" "$TMPROOT/claude-mcp.json"
    ARGS+=(mcp__fastsh-lite__fetch mcp__fastsh-lite__digest mcp__fastsh-lite__run_batch)
    ARGS+=(--mcp-config "$TMPROOT/claude-mcp.json" --strict-mcp-config)
  elif [[ $TOOL == codex ]]; then
    toml() { python3 -I "$ROOT/bench/toml_str.py" "$1"; }
    ARGS+=(-c "mcp_servers.fastsh-lite.command=$(toml "$BIN")")
    ARGS+=(-c "mcp_servers.fastsh-lite.args=[\"--root\",$(toml "$WS")]")
    ARGS+=(-c "mcp_servers.fastsh-lite.env={FASTSH_LITE_CACHE_DIR=$(toml "$TMPROOT/web-cache")}")
  else
    AGY_NEW_DIR=0 AGY_NEW_CFG=0
    [[ -d $WS/.agents ]] || AGY_NEW_DIR=1
    C="$WS/.agents/mcp_config.json"
    [[ -e $C || -L $C ]] || AGY_NEW_CFG=1
    if (( ! AGY_NEW_CFG )); then mv "$C" "$TMPROOT/orig-mcp-config.json"; fi
    mkdir -p "$WS/.agents"
    python3 -I -c 'import json,sys; json.dump({"mcpServers":{"fastsh-lite":{"command":sys.argv[1],"args":["--root",sys.argv[2]],"env":{"FASTSH_LITE_CACHE_DIR":sys.argv[3]}}}},open(sys.argv[4],"w"))' "$BIN" "$WS" "$TMPROOT/web-cache" "$WS/.agents/mcp_config.json"
    if ((AGY_NEW_CFG)); then printf '/.agents/mcp_config.json\n' >> "$WS/.git/info/exclude"; fi
  fi
fi
if [[ $TOOL == codex ]]; then
  if [[ -n ${EXTRA+x} ]]; then ARGS+=("${EXTRA[@]}"); fi
  ARGS+=("$PROMPT")
elif [[ -n ${EXTRA+x} ]]; then
  ARGS+=("${EXTRA[@]}")
fi
CMD=();
if [[ $TOOL == claude ]]; then CMD=("${ARGS[@]}"); fi
if [[ $TOOL == codex ]]; then CMD=("${ARGS[@]}"); fi
if [[ $TOOL == agy ]]; then CMD=("${ARGS[@]}"); fi
if ((DRY)); then
  DISPLAY_CMD=()
  for arg in "${CMD[@]}"; do
    if [[ $arg == "$PROMPT" ]]; then DISPLAY_CMD+=("<prompt:$TASK>"); else DISPLAY_CMD+=("$arg"); fi
  done
  COMMAND_TEXT=$(printf '%q ' env -i "HOME=$HOME" "USER=${USER:-}" "LOGNAME=${LOGNAME:-}" "PATH=$PATH" "SHELL=${SHELL:-}" "TERM=${TERM:-xterm-256color}" "LANG=${LANG:-en_US.UTF-8}" "TMPDIR=${TMPDIR:-/tmp}" "${DISPLAY_CMD[@]}")
else
  COMMAND_TEXT=
fi
OUTDIR="${BENCH_OUT_DIR:-$ROOT/bench/results/$LABEL}"
mkdir -p "$OUTDIR/raw"
RAW="$OUTDIR/raw/$TOOL-$TASK-$TRIAL.jsonl"
ERR="$OUTDIR/raw/$TOOL-$TASK-$TRIAL.stderr"
STARTED=$(date -u +%Y-%m-%dT%H:%M:%SZ)
WALL_START=$(python3 -c 'import time;print(time.time())')
MONO_START=$(python3 -c 'import time;print(time.monotonic())')
EXIT=0 TIMED=0
if ((DRY)); then
  printf '%s\n' '{"dry_run":true}' >"$RAW"
  : >"$ERR"
else
  WRAP=(perl -e 'alarm shift; exec @ARGV' 1800)
  command -v caffeinate >/dev/null 2>&1 && WRAP=(caffeinate -i "${WRAP[@]}")
  (cd "$WS" && env -i "HOME=$HOME" "USER=${USER:-}" "LOGNAME=${LOGNAME:-}" "PATH=$PATH" "SHELL=${SHELL:-}" "TERM=${TERM:-xterm-256color}" "LANG=${LANG:-en_US.UTF-8}" "TMPDIR=${TMPDIR:-/tmp}" "${WRAP[@]}" "${CMD[@]}") </dev/null >"$RAW" 2>"$ERR" || EXIT=$?
  [[ $EXIT != 142 && $EXIT != 13 ]] || TIMED=1
fi
ENDED=$(date -u +%Y-%m-%dT%H:%M:%SZ)
WALL_END=$(python3 -c 'import time;print(time.time())')
MONO_END=$(python3 -c 'import time;print(time.monotonic())')
ELAPSED=$(python3 -c 'import sys;print(f"{float(sys.argv[2])-float(sys.argv[1]):.1f}")' "$MONO_START" "$MONO_END")
if [[ $TOOL == agy && $LABEL == lite ]]; then
  if [[ -e $TMPROOT/orig-mcp-config.json || -L $TMPROOT/orig-mcp-config.json ]]; then rm -f "$C" && mv "$TMPROOT/orig-mcp-config.json" "$C"
  else rm -f "$C"; if ((AGY_NEW_DIR)); then rmdir "$WS/.agents" 2>/dev/null || true; fi
  fi
fi
CLI_VERSION=null
if ! ((DRY)); then
  if [[ $TOOL == agy ]]; then CLI_VERSION=$(cd "$WS" && "$TOOL" --version 2>/dev/null | head -n 1 || true)
  else CLI_VERSION=$("$TOOL" --version 2>/dev/null | head -n 1 || true)
  fi
fi
GRADE=$("$ROOT/bench/grade.sh" "$TASK" "$WS")
python3 -I "$ROOT/bench/summarize.py" parse --raw "$RAW" --out "$OUTDIR/$TOOL-$TASK-$TRIAL.json" --grade "$GRADE" --tool "$TOOL" --task "$TASK" --trial "$TRIAL" --label "$LABEL" --base "$BASE" --runner "$RUNNER_COMMIT" --model "$MODEL" --version "$CLI_VERSION" --permission-mode "$PERMISSION_MODE" --started "$STARTED" --ended "$ENDED" --elapsed "$ELAPSED" --exit-code "$EXIT" --timed-out "$TIMED" --dry-run "$DRY" --command "${COMMAND_TEXT:-}" --wall-start "$WALL_START" --wall-end "$WALL_END" --workspace-mode archive-single-commit
