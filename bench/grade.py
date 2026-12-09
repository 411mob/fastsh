#!/usr/bin/env python3
import json, re, shutil, subprocess, sys, tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent
FIX = ROOT / "fixtures"

def result(task, checks, error=None):
    score = sum(bool(ok) for _, ok in checks)
    print(json.dumps({"task": task, "pass": score == len(checks), "score": score, "max": len(checks), "items": [{"id": k, "ok": bool(v)} for k,v in checks], "error": error}, separators=(",", ":")))

def visible_tests(text):
    lines = text.splitlines(keepends=True)
    tests = []
    i = 0
    while i < len(lines):
        marker = lines[i].find("#[test]")
        if marker < 0:
            i += 1
            continue
        snippet = [lines[i][marker:]]
        depth = 0
        opened = False
        while i < len(lines):
            line = lines[i]
            depth += line.count("{") - line.count("}")
            opened = opened or "{" in line
            if opened and depth == 0:
                tests.append(re.sub(r"[ \t\r\n]+", " ", "".join(snippet)).strip())
                i += 1
                break
            i += 1
            if i < len(lines):
                snippet.append(lines[i])
        else:
            raise ValueError("unterminated #[test] function")
    return tests

def changed_paths(workdir) -> list[str]:
    data=subprocess.run(["git","-C",str(workdir),"status","--porcelain=v1","-z","--untracked-files=all"],capture_output=True,check=True).stdout
    items=data.decode("utf-8","surrogateescape").split("\0")
    paths=[]; i=0
    while i<len(items) and items[i]:
        entry=items[i]; i+=1
        path=entry[3:]
        paths.append(path)
        if len(entry)>=2 and ("R" in entry[:2] or "C" in entry[:2]):
            if i<len(items) and items[i]: paths.append(items[i]); i+=1
    return paths

def grade_a(w):
    base = FIX/"task_a"; crate = w/"bench_task/fence_crate"
    with tempfile.TemporaryDirectory() as td:
        copy = Path(td)/"fence_crate"; shutil.copytree(crate, copy)
        (copy/"tests").mkdir(exist_ok=True); shutil.copy(base/"grading/hidden_tests.rs", copy/"tests/hidden.rs")
        run = subprocess.run(["cargo","test","--offline","--quiet"], cwd=copy, capture_output=True, text=True, timeout=300)
        ok = run.returncode == 0
    original_lib=(base/"input/fence_crate/src/lib.rs").read_text()
    original_cargo=(base/"input/fence_crate/Cargo.toml").read_bytes()
    lib=(crate/"src/lib.rs").read_text(); cargo=(crate/"Cargo.toml").read_bytes()
    original_tests=visible_tests(original_lib)
    normalized_lib=re.sub(r"[ \t\r\n]+", " ", lib)
    unchanged=(len(original_tests)==4 and all(test in normalized_lib for test in original_tests)
               and cargo==original_cargo)
    paths = changed_paths(w)
    outside = all(path.startswith("bench_task/fence_crate/") for path in paths)
    result("A", [("hidden_tests_pass",ok),("visible_tests_unchanged",unchanged),("no_changes_outside_crate",outside)])

def norm(v):
    if isinstance(v,str):
        return int(v) if v.isdigit() else v
    if isinstance(v,list): return [norm(x) for x in v]
    return v

def grade_json(task,w):
    answer=w/"answer.json"
    try: got=json.loads(answer.read_text())
    except FileNotFoundError:
        names = ([f"functions.{n}" for n in ("fence_marker","truncate_utf8_fence_safe","classify_doc","check_path_within_root","fit_utf8_fence_safe")] + [f"log.{n}" for n in ("fail_count","top_error_code","pass_total_ms","slowest3","flaky_count")]) if task=="B" else [f"q{i}" for i in range(1,6)]
        result(task,[(n,False) for n in names],"missing_answer"); return
    except Exception:
        names = ([f"functions.{n}" for n in ("fence_marker","truncate_utf8_fence_safe","classify_doc","check_path_within_root","fit_utf8_fence_safe")] + [f"log.{n}" for n in ("fail_count","top_error_code","pass_total_ms","slowest3","flaky_count")]) if task=="B" else [f"q{i}" for i in range(1,6)]
        result(task,[(n,False) for n in names],"invalid_json"); return
    if not isinstance(got,dict): got={}
    key=json.loads((FIX/f"task_{task.lower()}/grading/answers.json").read_text())
    checks=[]
    if task=="B":
        functions=got.get("functions",{}); log=got.get("log",{})
        if not isinstance(functions,dict): functions={}
        if not isinstance(log,dict): log={}
        for n,v in key["functions"].items():
            actual=functions.get(n,{})
            if not isinstance(actual,dict): actual={}
            f=str(actual.get("file","")).removeprefix("./").replace("//","/")
            checks.append((f"functions.{n}",f==v["file"] and norm(actual.get("line"))==v["line"]))
        for n in ("fail_count","top_error_code","pass_total_ms","slowest3","flaky_count"):
            checks.append((f"log.{n}",norm(log.get(n))==norm(key.get(n))))
    else:
        for n,v in key.items():
            val=str(got.get(n,"")).strip().strip("`")
            if val.endswith("()") : val=val[:-2]
            val=re.sub(r"^[A-Za-z_][A-Za-z0-9_]*::", "", val).lower()
            checks.append((n,val==v.lower()))
    result(task,checks)

def main():
    if len(sys.argv)!=3 or sys.argv[1] not in ("A","B","C"):
        print(json.dumps({"error":"usage"})); return 2
    w=Path(sys.argv[2]).resolve()
    try:
        if sys.argv[1]=="A": grade_a(w)
        else: grade_json(sys.argv[1],w)
    except Exception as e:
        print(json.dumps({"task":sys.argv[1],"pass":False,"score":0,"max":0,"items":[],"error":type(e).__name__})); return 0
    return 0
if __name__=="__main__": sys.exit(main())
