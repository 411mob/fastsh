#!/usr/bin/env python3
"""Summarize benchmark result JSON files and parse CLI output."""
import argparse
import json
import math
import pathlib
import statistics
import sys


def parse_result(args):
    warnings = []
    turns = calls = reported = None
    tokens = {"input": None, "output": None, "cache_read": None, "cache_write": None, "input_total": None}
    cli_error = False
    try:
        if args.tool == "claude":
            result = json.loads(pathlib.Path(args.raw).read_text())
            if not isinstance(result, dict):
                raise TypeError("Claude result is not a JSON object")
            turns = result.get("num_turns")
            cli_error = result.get("is_error") is True
            usage = result.get("modelUsage")
            if isinstance(usage, dict):
                reported = ",".join(usage)
                vals = [v for v in usage.values() if isinstance(v, dict)]
                def total(key):
                    xs = [v[key] for v in vals if isinstance(v.get(key), (int, float))]
                    return sum(xs) if xs else None
                tokens["input"] = total("inputTokens")
                tokens["output"] = total("outputTokens")
                tokens["cache_read"] = total("cacheReadInputTokens")
                tokens["cache_write"] = total("cacheCreationInputTokens")
            else:
                u = result.get("usage") or {}
                tokens.update(input=u.get("input_tokens"), output=u.get("output_tokens"), cache_read=u.get("cache_read_input_tokens"), cache_write=u.get("cache_creation_input_tokens"))
            calls = None
        else:
            events = []
            invalid_lines = 0
            for line in pathlib.Path(args.raw).read_text().splitlines():
                if not line.strip():
                    continue
                try:
                    event = json.loads(line)
                    if isinstance(event, dict):
                        events.append(event)
                    else:
                        invalid_lines += 1
                except json.JSONDecodeError:
                    invalid_lines += 1
            if invalid_lines:
                warnings.append(f"skipped {invalid_lines} invalid JSON line(s)")
            call_list = [e for e in events if e.get("type") == "item.completed" and (e.get("item") or {}).get("type") not in ("agent_message", "reasoning")]
            calls = len(call_list)
            usage_events = [e["usage"] for e in events if e.get("type") == "turn.completed" and isinstance(e.get("usage"), dict)]
            turns = calls + 1 if any(e.get("type") == "turn.completed" for e in events) else None
            if not usage_events: warnings.append("no turn.completed usage events")
            for key, src in (("input_total", "input_tokens"), ("cache_read", "cached_input_tokens"), ("output", "output_tokens")):
                vals = [u[src] for u in usage_events if isinstance(u.get(src), (int, float))]
                tokens[key] = sum(vals) if vals else None
            if tokens["input_total"] is not None and tokens["cache_read"] is not None:
                tokens["input"] = tokens["input_total"] - tokens["cache_read"]
            cache_write_values = [u["cache_write_input_tokens"] for u in usage_events if isinstance(u.get("cache_write_input_tokens"), (int, float))]
            tokens["cache_write"] = sum(cache_write_values) if cache_write_values else None
            if calls == 0 and not any(e.get("type") == "item.completed" for e in events): warnings.append("no item.completed events")
    except (ValueError, OSError, TypeError, AttributeError) as exc:
        warnings.append("parse failed: " + str(exc))
    if tokens["input_total"] is None and tokens["input"] is not None and tokens["cache_read"] is not None and tokens["cache_write"] is not None:
        tokens["input_total"] = tokens["input"] + tokens["cache_read"] + tokens["cache_write"]
    permission_denials = None
    if args.tool == "claude" and isinstance(locals().get("result"), dict):
        denials = result.get("permission_denials")
        if isinstance(denials, list):
            permission_denials = len(denials)
    grade = json.loads(args.grade)
    try:
        osinfo = pathlib.Path("/usr/bin/sw_vers")
        import subprocess
        version = subprocess.check_output([str(osinfo), "-productVersion"], text=True).strip()
    except Exception:
        version = sys.platform
    obj = {"label": args.label, "tool": args.tool, "task": args.task, "trial": int(args.trial), "base_commit": args.base, "runner_commit": args.runner,
           "cli_version": None if args.dry_run == "1" else (args.version or None), "model_requested": args.model, "model_reported": reported,
           "permission_mode": args.permission_mode, "permission_denials": permission_denials,
           "started_at": args.started, "ended_at": args.ended, "elapsed_s": float(args.elapsed), "exit_code": int(args.exit_code), "timed_out": args.timed_out == "1",
           "turns": turns, "tool_calls": calls, "tokens": tokens, "grade": grade, "pass": bool(grade.get("pass", False)), "os": version + " " + __import__("platform").machine(), "parse_warnings": warnings}
    if cli_error: obj["cli_error"] = True
    if float(args.wall_end) - float(args.wall_start) - float(args.elapsed) >= 60: obj["slept"] = True
    if args.dry_run == "1": obj["command"] = args.command
    pathlib.Path(args.out).write_text(json.dumps(obj, ensure_ascii=False, indent=2) + "\n")


def fmt(x):
    return "—" if x is None else str(x)


def metric_fmt(x):
    return "—" if x is None else f"{float(x):.1f}"


def summarize(label, discarded):
    files = sorted((pathlib.Path(__file__).resolve().parent / "results" / label).glob("*.json"))
    rows = [json.loads(p.read_text()) for p in files]
    print("| ツール | 課題 | 試行 | 所要時間(s) | ターン数 | ツール呼び出し | 入力 | 出力 | キャッシュ読み | キャッシュ書き | 入力合計 | 正誤(score/max) | 終了コード | 備考 |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---|")
    for r in rows:
        g=r.get("grade",{}); t=r.get("tokens",{}); notes=[]
        for k in ("timed_out","slept","cli_error"):
            if r.get(k): notes.append(k)
        if isinstance(r.get("permission_denials"), int) and r["permission_denials"] > 0: notes.append(f"denied={r['permission_denials']}")
        if r.get("parse_warnings"): notes.extend(r["parse_warnings"])
        score=g.get("score"); maximum=g.get("max")
        print("| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}/{} | {} | {} |".format(r.get("tool"),r.get("task"),r.get("trial"),fmt(r.get("elapsed_s")),fmt(r.get("turns")),fmt(r.get("tool_calls")),fmt(t.get("input")),fmt(t.get("output")),fmt(t.get("cache_read")),fmt(t.get("cache_write")),fmt(t.get("input_total")),fmt(score),fmt(maximum),fmt(r.get("exit_code")),", ".join(notes)))
    measures=[("所要時間(s)",lambda r:r.get("elapsed_s")),("ターン数",lambda r:r.get("turns")),("入力合計",lambda r:r.get("tokens",{}).get("input_total")),("出力",lambda r:r.get("tokens",{}).get("output"))]
    for title, subset in (("集計表（全回）",rows),("集計表（正解回のみ）",[r for r in rows if r.get("pass")])):
        print("\n### "+title+"\n")
        print("| ツール | 課題 | n | 正解数 | "+" | ".join(x+"中央値 | "+x+"平均" for x,_ in measures)+" |")
        print("|---|---|---:|---:|"+"---:|"*(len(measures)*2)+"---:|")
        for tool in ("claude","codex"):
            for task in "ABC":
                group=[r for r in subset if r.get("tool")==tool and r.get("task")==task]
                if not group: continue
                vals=[]
                for _,getter in measures:
                    nums=[float(x) for r in group if (x:=getter(r)) is not None]
                    vals += ([metric_fmt(statistics.median(nums)),metric_fmt(sum(nums)/len(nums))] if nums else ["—","—"])
                correct=sum(bool(r.get("pass")) for r in [x for x in rows if x.get("tool")==tool and x.get("task")==task])
                print("| {} | {} | {} | {} | {} |".format(tool,task,len(group),correct," | ".join(vals)))
    print("\n### 不正解・失敗の内訳\n")
    print("| ツール | 課題 | 試行 | score/max | 落ちた項目 id | 終了コード | timed_out |\n|---|---|---:|---|---|---:|---|")
    for r in rows:
        if r.get("pass"): continue
        g=r.get("grade",{}); failed=[item.get("id") for item in g.get("items",[]) if isinstance(item,dict) and item.get("ok") is False]
        if g.get("error") is not None: failed.append("error="+str(g["error"]))
        print("| {} | {} | {} | {}/{} | {} | {} | {} |".format(r.get("tool"),r.get("task"),r.get("trial"),fmt(g.get("score")),fmt(g.get("max")),", ".join(map(str,failed or [])),fmt(r.get("exit_code")),r.get("timed_out",False)))
    if discarded:
        n=len(pathlib.Path(discarded).read_text().splitlines())
        print("\n捨てて取り直した回: {} 件".format(n))


def main():
    if len(sys.argv)>1 and sys.argv[1]=="parse":
        p=argparse.ArgumentParser();
        for name in ("raw","out","grade","tool","task","trial","label","base","runner","model","version","permission-mode","started","ended","elapsed","exit-code","timed-out","dry-run","command","wall-start","wall-end"):
            p.add_argument("--"+name,required=True)
        parse_result(p.parse_args(sys.argv[2:])); return
    p=argparse.ArgumentParser(); p.add_argument("label"); p.add_argument("--discarded"); a=p.parse_args(); summarize(a.label,a.discarded)

if __name__=="__main__": main()
