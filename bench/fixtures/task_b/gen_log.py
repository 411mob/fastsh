#!/usr/bin/env python3
import argparse, hashlib, json, random
from collections import Counter, defaultdict
from pathlib import Path

def generate(seed, lines):
    rng = random.Random(seed)
    names = [f"suite_{i//100}::mod_{i%100//10}::test_{i:03}" for i in range(500)]
    codes = [f"E{i:04}" for i in range(1001, 1008)]
    rows = []
    states = defaultdict(set)
    for i in range(lines):
        stamp = f"2026-01-01T00:{i//60000:02}:{i//1000%60:02}.{i%1000:03}Z"
        worker = f"w{i%8:02}"
        if i % 20 in (0, 1, 2):
            status = "WARN" if i % 20 == 0 else "INFO"
            rows.append(f"{stamp} [{worker}] {status} worker note {rng.randrange(10000)}")
            continue
        name = names[rng.randrange(len(names))]
        status = rng.choices(["PASS", "FAIL", "SKIP"], [72, 18, 10])[0]
        duration = 0 if status == "SKIP" else rng.randrange(1, 10000)
        suffix = ""
        if status == "FAIL":
            code = codes[rng.randrange(len(codes))]
            if i % 20 < 8: code = codes[0]
            suffix = f" error={code}"
        rows.append(f"{stamp} [{worker}] {status} {name} ({duration} ms){suffix}")
        states[name].add(status)
    # Replace deterministic result slots with ordinary seeded test names.
    records = [("FAIL", names[0], 1, codes[0]), ("PASS", names[0], 2, None),
               ("FAIL", names[1], 3, codes[0]), ("PASS", names[2], 999999, None),
               ("PASS", names[3], 999998, None), ("FAIL", names[4], 999997, codes[0]),
               ("PASS", names[5], 999996, None)]
    result_slots = [i for i, row in enumerate(rows) if any(f"] {s} " in row for s in ("PASS", "FAIL", "SKIP"))]
    for j, (st, n, d, c) in enumerate(records):
        idx = result_slots[-len(records) + j]
        stamp = f"2026-01-01T23:59:{j:02}.000Z"
        rows[idx] = f"{stamp} [w00] {st} {n} ({d} ms)" + (f" error={c}" if c else "")
    return "\n".join(rows)+"\n"

def answers(data):
    fail=Counter(); pass_total=0; states=defaultdict(set); results=[]
    for line in data.splitlines():
        parts=line.split("] ",1)
        if len(parts)<2: continue
        fields=parts[1].split()
        if not fields or fields[0] not in ("PASS","FAIL","SKIP"): continue
        status=fields[0]; name=fields[1]; dur=int(fields[2].strip("(")); states[name].add(status)
        if status=="FAIL": fail[fields[4].split("=",1)[1]]+=1
        if status=="PASS": pass_total+=dur
        results.append((dur,name))
    top=fail.most_common(2)
    slow=sorted(results,reverse=True)[:3]
    return {"sha256":hashlib.sha256(data.encode()).hexdigest(),"lines":len(data.splitlines()),"fail_count":sum(fail.values()),"top_error_code":top[0][0],"pass_total_ms":pass_total,"slowest3":[n for _,n in slow],"flaky_count":sum("PASS" in s and "FAIL" in s for s in states.values())}

def main():
    p=argparse.ArgumentParser(); p.add_argument("--out",required=True); p.add_argument("--answers"); p.add_argument("--seed",type=int,default=20261209); p.add_argument("--lines",type=int,default=40000); a=p.parse_args()
    data=generate(a.seed,a.lines); Path(a.out).write_text(data,encoding="utf-8")
    if a.answers: Path(a.answers).write_text(json.dumps(answers(data),indent=2)+"\n",encoding="utf-8")
if __name__=="__main__": main()
