# fastsh Benchmarks

Reproducible Windows 11 benchmarks comparing stock AI agent tooling against `fastsh`, plus `smart_digest` web distillation and local microbenchmarks.

- **Machine:** Windows 11 (`x86_64`, build `26300`), AMD Ryzen 9 9950X3D (`16C/32T`), statically linked release build (`+crt-static`).
- **Defaults:** `run` cap `16,384 B`, `run_batch` cap `8,800 B`. Run `fastsh doctor` locally to compare against PowerShell 5.1 on your own machine.

---

## 1. End-to-End AI Agent Benchmark (3 Tracks, 22 Graded Checks)

Each run executes the same read-only 14-item prompt inside an isolated workspace and is graded programmatically against `ground_truth.json` (`22` binary checks):

1. **Track 1 — Large Repo Search (`django/django` shallow clone):** Exact file counts (`3,690` / `2,597`), top 3 `.py` files by line count (`query.py`: `3,145`, `fields/__init__.py`: `2,978`, `options.py`: `2,952`), short commit hash (`6627fe5`), and exact line counts for 6 symbols (`7`, `1`, `1`, `6`, `5`, `32`).
2. **Track 2 — 60,000-Line Logs + Orphan-Pipe Stall:** Count `status=500` (`1,906`), top 3 IPs, top 2 paths across 24 logs, and run `worker_boot.py` (prints readiness immediately, then sleeps 25 s in a child keeping stdout/stderr open).
3. **Track 3 — 8 Live HTTPS Docs (`doc.rust-lang.org`):** Concise purpose for `OnceLock`, `Arc`, `Mutex`, `RwLock`, `AtomicUsize`, `mpsc::channel`, `Command`, and `HashMap`.

| Agent | Mode | Wall Time | Tool Exec | Turns / Calls | Accuracy | Notes / API Cost |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| **Antigravity IDE** | Stock Windows (`run_command` + web) | 61.53 s | 38.0 s | 3 / 12 | 22/22 | Serial shell + web calls |
| **Antigravity IDE** | **`fastsh`** | **20.90 s (`2.94×`)** | **1.0 s (`38.0×`)**\*\* | **2 / 1** | **22/22**\* | `4,120 B` inline (`28.7 s` / `2.0 s` in recorded video) |
| **Claude Code CLI** | Stock Windows (`Bash` + `WebFetch`) | 39.06 s | 25.21 s | 4 / 11 | 22/22 | `$0.4292` |
| **Claude Code CLI** | **`fastsh`** | **21.32 s (`1.83×`)** | **0.75 s (`33.8×`)** | **3 / 2** | **22/22**\* | **`$0.2217` (`-48.3%`)**; recorded `0.45 s` / `$0.2485` |
| **Claude Desktop** | Stock Windows (`Bash`) | 31.64 s | 12.63 s | 5 / 6 | 22/22 | Recorded run: `32.7 s` wall / `12.5 s` tools |
| **Claude Desktop** | **`fastsh`** | **18.93 s (`1.67×`)** | **0.72 s (`17.5×`)** | **3 / 2** | **22/22**\* | `1` batch of `17` cmds; recorded run `19.6 s` |

*\*See [Caveats & Reproduction Notes](#caveats--reproduction-notes). \*\*Antigravity logs tool durations at 1-second resolution.*

> Once tool execution drops from `12.6–38.0 s` to `0.45–1.0 s`, over **95%** of the remaining wall time (`~18–20 s`) is LLM reasoning and token streaming. Consolidating 6–12 calls into 1 compact batch eliminates repeated prompt replay, reducing Claude Code API cost by **42–48%**.

---

## 2. Smart Web Distillation (`fetch` + `smart_digest`, `8,800 B` Cap)

First `fetch <url>` retrieves live HTTPS (SChannel TLS) and caches distilled Markdown for 1 hour in `%LOCALAPPDATA%\fastsh\cache\web\` plus a 64-entry memory map. Follow-up `--query`, `--section`, `--find`, and `--lines A-B` lookups read from cache in milliseconds (`--fresh` bypasses cache).

| Target | Raw Size | Distilled Output | Compression | Cold / Warm Map | Warm `--query` | Recall |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **4-site parallel `run_batch`** | 402.8 KB | **6,840 B** inline | **58.9×** | **488 ms** cold | **23.3 ms** | All 4 fit inline |
| **arXiv `2405.07987` (HTML)** | 132.5 KB | **8,389 B** | **15.8×** | **1.5 ms** warm | **4.6 ms** | **4/4** buried facts vs `0/4` blind head+tail |
| **Rust `std::String` docs (HTML)** | 146.8 KB | **2,488 B** | **59.0×** | **3.5 ms** warm | **9.5 ms** | Full heading map (`L5–L6058`) |
| **GitHub Releases API (JSON)** | 106.7 KB | **1,496 B** | **71.3×** | **1.5 ms** warm | — | Schema + indexed entries |
| **Cloudflare `llms.txt` (Markdown)** | 16.8 KB | **1,543 B** | **10.9×** | **0.7 ms** warm | — | Full link-hub map |

---

## 3. Local Microbenchmarks & Quick Check

| Workload | `fastsh` | Baseline | Result |
| --- | ---: | ---: | --- |
| Tiny command (`echo ok`, median of 5) | **0.09 – 0.11 ms** | PowerShell 5.1 `-NoProfile`: 145.1 – 151.5 ms | **~1,400× – 1,700× faster** |
| 6x parallel `rg` (cold → warm RAM cache) | **289 – 299 ms → 89 – 98 ms** | — | **~3× warm cache speedup** |
| Multi-pattern `rg --counts` (`7,105` files) | **119 ms** | 6 separate grep passes | Single Aho-Corasick walk |
| Largest `.py` scan (`fd \| xargs wc -l`) | **89 ms** | Process-spawning shell pipelines | Zero child spawns |
| 60k-line log analytics (`awk`, 24 files) | **38.5 ms** | Python subprocess | Zero interpreter startup |
| 8-job batch + `worker_boot.py` pipe stall | **198 ms** | 25 s – 60 s pipe-EOF stall | Zero hangs (150 ms pipe close) |
| 8 live Rust stdlib `fetch --lines 35` batch | **802 ms** (`11.7 KB`) | Sequential web calls | Parallel HTTP/2 + SChannel |

```powershell
fastsh doctor
fastsh batch "rg --counts -F -e 'fn ' -e 'struct ' src" "fd -t f . src | wc -l"
fastsh run "fetch --fresh https://doc.rust-lang.org/std/string/struct.String.html"
```

---

## Caveats & Reproduction Notes

1. **Upstream `struct.AtomicUsize.html` HTTP 404 (Track 3):** Upstream docs moved `AtomicUsize` to `type.AtomicUsize.html`; `fastsh` reported HTTP 404 instead of guessing while the substring grader still matched `"AtomicUsize"`.
2. **`xargs wc -l` batch `total` lines:** Like GNU/BSD `xargs`, `fastsh` chunks long arg lists (`16 KB` / `4,096` args). In Claude Desktop, omitting `grep -v ' total$'` let batch `total` lines hide ranks #2–#3 while #1 (`query.py`, `3,145`) passed. Always filter with `grep -v ' total$'`.
3. **Warm vs. cold cache:** Long-lived `fastsh mcp` keeps a 64 MB RAM cache (`ReadDirectoryChangesW`-invalidated) + 1-hour disk web cache; one-shot `fastsh run` starts with a cold RAM cache.
4. **Volume filesystem:** `fastsh` built-ins avoid per-spawn Windows Defender overhead on `NTFS`; `fastsh doctor` reports your active volume (`NTFS` / `ReFS`).
