#!/usr/bin/env python3
"""Summarize benchmark result JSON files and parse CLI output."""
import argparse
import json
import math
import pathlib
import statistics
import sys
import re
import shlex
from urllib.parse import urlsplit, urlunsplit

C_URLS = re.findall(r"https?://[^\s]+", (pathlib.Path(__file__).resolve().parent / "prompts/C.txt").read_text())
AGY_KNOWN_TOOLS = frozenset("""
ask_custom_permission ask_permission ask_question browser_click_element browser_drag_pixel_to_pixel browser_get_dom browser_get_network_request browser_input browser_list_network_requests browser_mouse_down browser_mouse_up browser_move_mouse browser_press_key browser_refresh_page browser_resize_window browser_scroll browser_scroll_dom browser_select_option browser_subagent call_mcp_tool capture_browser_console_logs capture_browser_screenshot click_browser_pixel command_status define_subagent delete_knowledge edit_file execute_browser_javascript find_by_name finish generate_image grep_search invoke_subagent list_browser_pages list_dir list_permissions list_plugin_accounts list_resources manage_inbox manage_subagents manage_task multi_replace_file_content notebook_edit notebook_execution open_browser_url read_browser_page read_file read_resource read_url_content replace_file_content run_command run_workflow schedule search_marketplace search_web sed_file send_command_input send_message view_file wait wait_5_seconds write_file write_to_file
""".split())

def raw_events(path):
    events=[]
    raw=pathlib.Path(path).read_text()
    try:
        obj=json.loads(raw)
        if isinstance(obj,dict):
            result=obj.get("result") if obj.get("event")=="result" else obj if obj.get("type")=="result" else None
            return [obj],result
    except json.JSONDecodeError:
        pass
    for line in raw.splitlines():
        try:
            event=json.loads(line)
            if isinstance(event,dict): events.append(event)
        except json.JSONDecodeError:
            continue
    result=next((e.get("result") for e in reversed(events) if e.get("event")=="result"),None)
    if result is None: result=next((e for e in reversed(events) if e.get("type")=="result"),None)
    return events,result

def agy_steps(events):
    agents={}; tools={}; warnings=[]; missing=0
    def warn(message):
        if message not in warnings: warnings.append(message)
    for event in events:
        step=event.get("step_update") if event.get("event")=="step_update" else None
        if not isinstance(step,dict): continue
        if "step_index" not in step:
            key=("missing",missing); missing+=1
        else:
            index=step["step_index"]
            if isinstance(index,int) and not isinstance(index,bool): key=index
            else:
                warn("malformed agy step_index"); continue
        kind=step.get("step_type")
        if kind=="agent_response": agents[key]=step
        elif kind=="tool":
            name=step.get("tool_name")
            if not isinstance(name,str) or name not in AGY_KNOWN_TOOLS:
                warn("malformed agy tool_name"); continue
            tools[key]=step
    return list(agents.values()),list(tools.values()),warnings

def agy_usage(result):
    usage=result.get("usage") if isinstance(result,dict) and isinstance(result.get("usage"),dict) else {}
    tokens={"input":None,"output":None,"cache_read":None,"cache_write":None,"input_total":None}
    warnings=[]
    for target,source in (("input","input_tokens"),("output","output_tokens"),("cache_read","cache_read_tokens"),("thinking","thinking_tokens")):
        value=usage.get(source)
        if value is None: continue
        try: valid=isinstance(value,(int,float)) and not isinstance(value,bool) and math.isfinite(value)
        except (OverflowError,TypeError): valid=False
        if valid: tokens[target]=value
        else:
            if "invalid agy usage field" not in warnings: warnings.append("invalid agy usage field")
    if tokens["input"] is not None:
        total=tokens["input"]+(tokens["cache_read"] or 0)
        try: valid=math.isfinite(total)
        except (OverflowError,TypeError): valid=False
        if valid: tokens["input_total"]=total
        elif "invalid agy usage field" not in warnings: warnings.append("invalid agy usage field")
    return tokens,warnings

def terminal_ok(tool, events, result):
    if tool=="claude": return isinstance(result,dict) and result.get("type")=="result" and result.get("is_error") is not True
    if tool=="agy": return isinstance(result,dict) and result.get("status")=="SUCCESS"
    return any(e.get("type")=="turn.completed" for e in events) and not any(e.get("type")=="turn.failed" or e.get("type")=="error" for e in events)

def extract_fields(events, result, tool, task, command=""):
    breakdown={}; opened=[]; seen=[]; actions={}; mcp_counts={}
    malformed=[]
    def warn(message):
        if message not in malformed: malformed.append(message)
    def add(target, url):
        if isinstance(url,str) and url not in target: target.append(url)
    attempted=[]; seen=[]; opened=[]
    def keep(u):
        if not isinstance(u,str): return None
        from urllib.parse import urlsplit,urlunsplit
        try:
            x=urlsplit(u); n=urlunsplit((x.scheme,x.hostname or "",x.path.rstrip("/"),"",""))
            return n if n in [keep_norm(v) for v in C_URLS] else None
        except ValueError:
            return None
    def keep_norm(u):
        from urllib.parse import urlsplit,urlunsplit
        x=urlsplit(u); return urlunsplit((x.scheme,x.hostname or "",x.path.rstrip("/"),"",""))
    def shell(cmd):
        urls=[]
        lexer=shlex.shlex(cmd or "",posix=True,punctuation_chars=';&|()\n')
        lexer.whitespace=' \t\r'
        lexer.whitespace_split=True
        try: tokens=list(lexer)
        except ValueError: return urls
        segments=[]; current=[]
        for token in tokens:
            if "\n" in token and len(current)>=2 and pathlib.Path(current[0]).name in ("bash","zsh","sh") and current[1] in ("-lc","-c"):
                current.append(token); continue
            if token in ("&&","||",";","|","&") or "\n" in token:
                if current: segments.append(current); current=[]
            else: current.append(token)
        if current: segments.append(current)
        for words in segments:
            if len(words)>=3 and pathlib.Path(words[0]).name in ("bash","zsh","sh") and words[1] in ("-lc","-c"):
                urls.extend(shell(words[2])); continue
            if words and (pathlib.Path(words[0]).name in ("curl","wget") or words[:2]==["fastsh","fetch"] or words[0]=="fetch"):
                urls += [match.group(0) for word in words for match in [re.match(r"https?://[^\s]+",word)] if match]
        return urls
    if tool=="claude":
        results={}
        for e in events:
            if e.get("type")=="user":
                message=e.get("message"); content=message.get("content",[]) if isinstance(message,dict) else []
                for x in content if isinstance(content,list) else []:
                    if isinstance(x,dict) and x.get("type")=="tool_result": results[x.get("tool_use_id")]=x.get("is_error") is not True
        for e in events:
            if e.get("type")!="assistant": continue
            msg=e.get("message"); content=msg.get("content",[]) if isinstance(msg,dict) else []
            for item in content if isinstance(content,list) else []:
                if isinstance(item,dict) and item.get("type")=="tool_use":
                    name=item.get("name")
                    if name: breakdown[name]=breakdown.get(name,0)+1
                    args=item.get("input") or {}; urls=[]
                    if item.get("input") is not None and not isinstance(item.get("input"),dict):
                        if "malformed tool_use input" not in malformed: malformed.append("malformed tool_use input")
                        args={}
                    if name=="WebFetch" or (name and name.startswith("mcp__fastsh") and name.endswith("fetch")): urls=[args.get("url")]
                    elif name=="Bash": urls=shell(args.get("command",""))
                    elif name and name.startswith("mcp__fastsh") and (name.endswith("run") or name.endswith("run_batch")):
                        cmds=[args.get(k) for k in ("cmd","command") if isinstance(args.get(k),str)]
                        cmds += [x for x in args.get("cmds",[]) if isinstance(x,str)] if isinstance(args.get("cmds"),list) else []
                        cmds += [j.get("cmd") for j in args.get("jobs",[]) if isinstance(j,dict)] if isinstance(args.get("jobs"),list) else []
                        urls=[u for c in cmds for u in shell(c)]
                    for u in urls:
                        add(attempted,u)
                        if results.get(item.get("id")): add(opened,u)
        breakdown_value=breakdown or None
        web_value=None
    elif tool == "agy":
        _, tool_steps, step_warnings=agy_steps(events)
        malformed.extend(step_warnings)
        for s in tool_steps:
            name=s.get("tool_name")
            if name: breakdown[name]=breakdown.get(name,0)+1
            ok=s.get("state")=="DONE" and not s.get("error")
            info=s.get("tool_info")
            if not isinstance(info,dict): warn("malformed agy tool_info"); continue
            p=info.get("parameters")
            if not isinstance(p,dict): warn("malformed agy tool_info"); p={}
            out=info.get("output","")
            if "output" in info and not isinstance(out,str): warn("malformed agy tool_info"); out=""
            if name=="run_command":
                cmd=p.get("CommandLine","")
                if "CommandLine" in p and not isinstance(cmd,str): warn("malformed agy tool_info"); cmd=""
                urls=shell(cmd)
                for u in urls: add(attempted,u)
                if ok and re.match(r"^Command exited with code 0\.",out):
                    for u in urls: add(opened,u)
            elif name=="search_web":
                actions["search_web"]=actions.get("search_web",0)+1
                for u in re.findall(r"https?://\S+",out): add(seen,u)
            elif name in ("read_url_content","open_browser_url"):
                u=p.get("Url") or p.get("url"); add(attempted,u)
                if ok: add(opened,u)
            elif name=="call_mcp_tool":
                server=p.get("ServerName")
                if "ServerName" in p and not isinstance(server,str): warn("malformed agy tool_info"); continue
                if not isinstance(server,str) or "fastsh" not in server: continue
                toolname=p.get("ToolName")
                if not isinstance(toolname,str): warn("malformed mcp_tool_call tool"); continue
                mcp_counts[toolname]=mcp_counts.get(toolname,0)+1
                args=p.get("Arguments"); urls=[]
                if not isinstance(args,dict):
                    if "malformed mcp_tool_call arguments" not in malformed: malformed.append("malformed mcp_tool_call arguments")
                    args={}
                if toolname=="fetch": urls=[args.get("url")]
                elif toolname in ("run","run_batch"):
                    cmds=[args.get(k) for k in ("cmd","command") if isinstance(args.get(k),str)]
                    cmds += [x for x in args.get("cmds",[]) if isinstance(x,str)] if isinstance(args.get("cmds"),list) else []
                    cmds += [j.get("cmd") for j in args.get("jobs",[]) if isinstance(j,dict)] if isinstance(args.get("jobs"),list) else []
                    urls=[u for c in cmds for u in shell(c)]
                for u in urls: add(attempted,u); add(opened,u) if ok else None
        breakdown_value=breakdown or None
        web_value=None
    else:
        for e in events:
            if e.get("type")=="item.completed":
                item=e.get("item"); item=item if isinstance(item,dict) else {}; typ=item.get("type")
                if typ and typ not in ("agent_message","reasoning"):
                    breakdown[typ]=breakdown.get(typ,0)+1
                if typ=="web_search":
                    action=item.get("action") or {}; at=action.get("type")
                    if at: actions[at]=actions.get(at,0)+1
                    if at in ("open_page","find_in_page"): add(attempted,action.get("url")); add(opened,action.get("url"))
                    for res in item.get("results",[]) or []: add(seen,res.get("url") if isinstance(res,dict) else None)
                if typ=="command_execution":
                    cmd=item.get("command") or ""
                    for url in shell(cmd): add(attempted,url)
                    if item.get("exit_code")==0 and item.get("status")!="failed":
                        for url in shell(cmd): add(opened,url)
                if typ=="mcp_tool_call" and "fastsh" in str(item.get("server","")):
                    toolname=item.get("tool"); mcp_counts[toolname]=mcp_counts.get(toolname,0)+1; args=item.get("arguments");
                    if args is not None and not isinstance(args,dict):
                        if "malformed mcp_tool_call arguments" not in malformed: malformed.append("malformed mcp_tool_call arguments")
                    args=args if isinstance(args,dict) else {}; urls=[]
                    if toolname=="fetch": urls=[args.get("url")]
                    elif toolname in ("run","run_batch"):
                        cmds=[args.get(k) for k in ("cmd","command") if isinstance(args.get(k),str)]
                        cmds += [x for x in args.get("cmds",[]) if isinstance(x,str)] if isinstance(args.get("cmds"),list) else []
                        cmds += [j.get("cmd") for j in args.get("jobs",[]) if isinstance(j,dict)] if isinstance(args.get("jobs"),list) else []
                        urls=[u for c in cmds for u in shell(c)]
                    ok=item.get("status")=="completed" and not item.get("error") and not ((item.get("result") or {}).get("is_error") or (item.get("result") or {}).get("isError"))
                    for u in urls: add(attempted,u); add(opened,u) if ok else None
        breakdown_value=breakdown or None
    def filtered(xs):
        good=[]; other=0
        for u in xs:
            v=keep(u)
            if v is None: other+=1
            elif v not in good: good.append(v)
        return good,other
    attempted,oa=filtered(attempted); opened,oo=filtered(opened); seen,os=filtered(seen)
    web_value={"attempted":attempted,"opened":opened,"seen_in_results":seen,"other_attempted":oa,"other_opened":oo,"other_seen":os} if attempted or opened or seen or oa or oo or os else None
    mcp={k:0 for k in ("fetch","digest","run_batch")}
    if tool=="claude":
        for name,count in breakdown.items():
            if name.startswith("mcp__fastsh"):
                key=name.rsplit("__",1)[-1]
                if key in mcp: mcp[key]+=count
    else:
        for key,count in mcp_counts.items():
            if key in mcp: mcp[key]+=count
    fields={"tool_breakdown":breakdown_value,"web_targets":web_value,"mcp_breakdown":mcp if any(mcp.values()) else None}
    fields["malformed_warnings"]=malformed
    if tool=="codex": fields["web_search_actions"]=actions or None
    if task=="C":
        targets=(web_value or {}).get("opened",[])
        pages=[u for u in C_URLS if keep_norm(u) in targets]
        fields["c_pages_opened"]={"count":len(pages),"urls":pages}
    return fields


def parse_result(args):
    events=[]; result=None
    warnings = []
    turns = calls = reported = None
    tokens = {"input": None, "output": None, "cache_read": None, "cache_write": None, "input_total": None}
    cli_error = False
    try:
        events, result = raw_events(args.raw)
        events=events or []
        if args.tool == "claude":
            if result is None: raise TypeError("Claude result not found")
            if not isinstance(result, dict):
                raise TypeError("Claude result is not a JSON object")
            turns = result.get("num_turns")
            cli_error = result.get("is_error") is True
            usage = result.get("modelUsage")
            if isinstance(usage, dict):
                reported = ",".join(usage)
                vals = [v for v in usage.values() if isinstance(v, dict)]
                def total(key):
                    xs = [v[key] for v in vals if isinstance(v.get(key), (int, float)) and not isinstance(v.get(key), bool)]
                    return sum(xs) if xs else None
                tokens["input"] = total("inputTokens")
                tokens["output"] = total("outputTokens")
                tokens["cache_read"] = total("cacheReadInputTokens")
                tokens["cache_write"] = total("cacheCreationInputTokens")
            else:
                u = result.get("usage") or {}
                if not isinstance(u, dict): u = {}
                for target, key in (("input", "input_tokens"), ("output", "output_tokens"), ("cache_read", "cache_read_input_tokens"), ("cache_write", "cache_creation_input_tokens")):
                    value = u.get(key)
                    if isinstance(value, (int, float)) and not isinstance(value, bool): tokens[target] = value
                    elif value is not None: warnings.append("invalid usage field: " + key)
            calls = None
        elif args.tool == "agy":
            result = result if isinstance(result, dict) else {}
            init = next((e.get("init") for e in events if e.get("event") == "init" and isinstance(e.get("init"), dict)), {})
            reported = init.get("model")
            if not isinstance(reported,str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._:-]{0,127}",reported):
                reported=None
                warnings.append("invalid agy model")
            tokens,usage_warnings=agy_usage(result)
            warnings.extend(usage_warnings)
            agent_steps, tool_steps, step_warnings=agy_steps(events)
            turns = sum(s.get("state") == "DONE" for s in agent_steps)
            calls = len(tool_steps)
            warnings.extend(w for w in step_warnings if w not in warnings)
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
                vals = [u[src] for u in usage_events if isinstance(u.get(src), (int, float)) and not isinstance(u.get(src), bool)]
                tokens[key] = sum(vals) if vals else None
            if tokens["input_total"] is not None and tokens["cache_read"] is not None:
                tokens["input"] = tokens["input_total"] - tokens["cache_read"]
            cache_write_values = [u["cache_write_input_tokens"] for u in usage_events if isinstance(u.get("cache_write_input_tokens"), (int, float)) and not isinstance(u.get("cache_write_input_tokens"), bool)]
            tokens["cache_write"] = sum(cache_write_values) if cache_write_values else None
            if calls == 0 and not any(e.get("type") == "item.completed" for e in events): warnings.append("no item.completed events")
    except (ValueError, OSError, TypeError, AttributeError) as exc:
        warnings.append("raw output missing" if isinstance(exc, FileNotFoundError) else "parse failed: " + type(exc).__name__)
    if tokens["input_total"] is None and tokens["input"] is not None and tokens["cache_read"] is not None and tokens["cache_write"] is not None:
        tokens["input_total"] = tokens["input"] + tokens["cache_read"] + tokens["cache_write"]
    permission_denials = None
    if args.tool == "agy":
        permission_denials = len(result["denied_actions"]) if isinstance(locals().get("result"), dict) and isinstance(result.get("denied_actions"), list) else 0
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
    tok=terminal_ok(args.tool,events,result)
    fields={}
    try:
        fields=extract_fields(events,result,args.tool,args.task,args.command)
        warnings.extend(w for w in fields.pop("malformed_warnings",[]) if w not in warnings)
    except Exception as exc:
        tok=False
        warnings.append("parse failed: " + type(exc).__name__)
    completed = int(args.exit_code)==0 and args.timed_out=="0" and not cli_error and tok
    obj = {"label": args.label, "tool": args.tool, "task": args.task, "trial": int(args.trial), "base_commit": args.base, "runner_commit": args.runner,
           "cli_version": None if args.dry_run == "1" else (args.version or None), "model_requested": args.model, "model_reported": reported,
           "permission_mode": args.permission_mode, "permission_denials": permission_denials,
           "started_at": args.started, "ended_at": args.ended, "elapsed_s": float(args.elapsed), "exit_code": int(args.exit_code), "timed_out": args.timed_out == "1",
           "turns": turns, "tool_calls": calls, "tokens": tokens, "grade": grade, "pass": bool(grade.get("pass", False)), "completed": completed, "terminal_ok":tok, "os": version + " " + __import__("platform").machine(), "parse_warnings": warnings}
    obj.update(fields)
    obj["workspace_mode"]=args.workspace_mode
    if cli_error: obj["cli_error"] = True
    if float(args.wall_end) - float(args.wall_start) - float(args.elapsed) >= 60: obj["slept"] = True
    if args.dry_run == "1": obj["command"] = args.command
    pathlib.Path(args.out).write_text(json.dumps(obj, ensure_ascii=False, indent=2, allow_nan=False) + "\n")


def fmt(x):
    return "—" if x is None else str(x)


def metric_fmt(x):
    return "—" if x is None else f"{float(x):.1f}"


def summarize(label, discarded, directory=None):
    files = sorted((pathlib.Path(directory) if directory else (pathlib.Path(__file__).resolve().parent / "results" / label)).glob("*.json"))
    rows = [json.loads(p.read_text()) for p in files]
    print("| ツール | 課題 | 試行 | 所要時間(s) | ターン数 | ツール呼び出し | 入力 | 出力 | キャッシュ読み | キャッシュ書き | 入力合計 | 正誤(score/max) | 完走 | 終了コード | 備考 |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---|")
    for r in rows:
        g=r.get("grade",{}); t=r.get("tokens",{}); notes=[]
        for k in ("timed_out","slept","cli_error"):
            if r.get(k): notes.append(k)
        if isinstance(r.get("permission_denials"), int) and r["permission_denials"] > 0: notes.append(f"denied={r['permission_denials']}")
        if r.get("parse_warnings"): notes.extend(r["parse_warnings"])
        score=g.get("score"); maximum=g.get("max")
        print("| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {}/{} | {} | {} | {} |".format(r.get("tool"),r.get("task"),r.get("trial"),fmt(r.get("elapsed_s")),fmt(r.get("turns")),fmt(r.get("tool_calls")),fmt(t.get("input")),fmt(t.get("output")),fmt(t.get("cache_read")),fmt(t.get("cache_write")),fmt(t.get("input_total")),fmt(score),fmt(maximum),"yes" if r.get("completed") else "no",fmt(r.get("exit_code")),", ".join(notes)))
    measures=[("所要時間(s)",lambda r:r.get("elapsed_s")),("ターン数",lambda r:r.get("turns")),("入力合計",lambda r:r.get("tokens",{}).get("input_total")),("出力",lambda r:r.get("tokens",{}).get("output"))]
    for title, subset in (("集計表（全回）",rows),("集計表（完走かつ正解の回のみ）",[r for r in rows if r.get("completed") and r.get("pass")])):
        print("\n### "+title+"\n")
        print("| ツール | 課題 | n | 正解数 | "+" | ".join(x+"中央値 | "+x+"平均" for x,_ in measures)+" |")
        print("|---|---|---:|---:|"+"---:|"*(len(measures)*2))
        for tool in ("claude","codex","agy"):
            for task in "ABC":
                group=[r for r in subset if r.get("tool")==tool and r.get("task")==task]
                if not group: continue
                vals=[]
                for _,getter in measures:
                    nums=[float(x) for r in group if (x:=getter(r)) is not None]
                    vals += ([metric_fmt(statistics.median(nums)),metric_fmt(sum(nums)/len(nums))] if nums else ["—","—"])
                correct=sum(bool(r.get("completed") and r.get("pass")) for r in [x for x in rows if x.get("tool")==tool and x.get("task")==task])
                print("| {} | {} | {} | {} | {} |".format(tool,task,len(group),correct," | ".join(vals)))
    print("\n### 不正解・失敗の内訳\n")
    print("| ツール | 課題 | 試行 | score/max | 落ちた項目 id | 完走 | 終了コード | timed_out |\n|---|---|---:|---|---|---|---:|---|")
    for r in rows:
        if r.get("completed") and r.get("pass"): continue
        g=r.get("grade",{}); failed=[item.get("id") for item in g.get("items",[]) if isinstance(item,dict) and item.get("ok") is False]
        if g.get("error") is not None: failed.append("error="+str(g["error"]))
        print("| {} | {} | {} | {}/{} | {} | {} | {} | {} |".format(r.get("tool"),r.get("task"),r.get("trial"),fmt(g.get("score")),fmt(g.get("max")),", ".join(map(str,failed or [])),"yes" if r.get("completed") else "no",fmt(r.get("exit_code")),r.get("timed_out",False)))
    print("\n### MCP ツール別呼び出し回数\n")
    print("| ツール | 課題 | 試行 | fetch | digest | run_batch |\n|---|---|---:|---:|---:|---:|")
    for r in rows:
        m=r.get("mcp_breakdown") or {}; print("| {} | {} | {} | {} | {} | {} |".format(r.get("tool"),r.get("task"),r.get("trial"),*(fmt(m.get(k)) if m else "—" for k in ("fetch","digest","run_batch"))))
    if discarded:
        n=len(pathlib.Path(discarded).read_text().splitlines())
        print("\n捨てて取り直した回: {} 件".format(n))


def main():
    if len(sys.argv)>1 and sys.argv[1]=="parse":
        p=argparse.ArgumentParser();
        for name in ("raw","out","grade","tool","task","trial","label","base","runner","model","version","permission-mode","started","ended","elapsed","exit-code","timed-out","dry-run","command","wall-start","wall-end","workspace-mode"):
            p.add_argument("--"+name,required=True)
        parse_result(p.parse_args(sys.argv[2:])); return
    if len(sys.argv)>1 and sys.argv[1]=="reparse":
        p=argparse.ArgumentParser(); p.add_argument("label"); p.add_argument("--raw-dir",required=True); p.add_argument("--results-dir"); a=p.parse_args(sys.argv[2:])
        root=pathlib.Path(a.results_dir) if a.results_dir else pathlib.Path(__file__).resolve().parent / "results" / a.label
        for path in sorted(root.glob("*.json")):
            raw=pathlib.Path(a.raw_dir)/(path.stem+".jsonl")
            if not raw.exists(): continue
            obj=None
            try:
                obj=json.loads(path.read_text()); events,result=raw_events(raw)
                ok=terminal_ok(obj.get("tool"),events,result)
                fields=extract_fields(events,result,obj.get("tool"),obj.get("task"))
                if obj.get("tool")=="agy":
                    usage_tokens,usage_warnings=agy_usage(result)
                    obj["tokens"]=usage_tokens
                    fields["malformed_warnings"].extend(w for w in usage_warnings if w not in fields["malformed_warnings"])
                for warning in fields.pop("malformed_warnings",[]):
                    if not isinstance(obj.get("parse_warnings"),list): obj["parse_warnings"]=[]
                    if warning not in obj["parse_warnings"]: obj["parse_warnings"].append(warning)
                obj.update(fields)
                obj["terminal_ok"]=ok
                obj["completed"]=obj.get("exit_code")==0 and not obj.get("timed_out",False) and not obj.get("cli_error",False) and ok
                if "workspace_mode" not in obj and a.label=="baseline": obj["workspace_mode"]="clone-with-history"
                path.write_text(json.dumps(obj,ensure_ascii=False,indent=2,allow_nan=False)+"\n")
            except Exception as exc:
                if isinstance(obj, dict):
                    if not isinstance(obj.get("parse_warnings"), list): obj["parse_warnings"] = []
                    obj["parse_warnings"].append("reparse failed: " + type(exc).__name__)
                    path.write_text(json.dumps(obj,ensure_ascii=False,indent=2,allow_nan=False)+"\n")
                continue
        return
    p=argparse.ArgumentParser(); p.add_argument("label"); p.add_argument("--discarded"); p.add_argument("--dir"); a=p.parse_args(); summarize(a.label,a.discarded,a.dir)

if __name__=="__main__": main()
