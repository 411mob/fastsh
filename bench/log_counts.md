# Local assistant log counts

- Run time: `2026-12-09T09:11:07.746618+00:00`
- Reference time: `2026-12-09T09:11:07.745974+00:00`
- Command: `python3 -I <script> --days 30 --format md`
- Period: 2026-11-09 through 2026-12-09 (timestamp when present; file modification time otherwise)
- Claude Code includes all nested project JSONL files, including subagent files. Session counts use unique recorded session IDs when present, plus one fallback per file with no ID; if no IDs are present they equal the file count.
- Privacy: this report contains counts, byte statistics, reason categories, and placeholder-only structure descriptions; it contains no transcript content, prompts, commands, URLs, domains, local paths, IDs, or project names.

## Files and sessions

| Source | Sessions | JSONL files | Parsed records | Records in period |
| --- | ---: | ---: | ---: | ---: |
| Claude Code | 120 | 199 | 132614 | 128366 |
| Codex | 43 | 43 | 5411 | 5410 |
| Antigravity (Orca) | 1 | 1 | 174 | 174 |

## Web retrievals

Calls count tool invocations. Result byte sizes use logged result text encoded as UTF-8; rows with no recorded result have no size sample.

### Claude Code

| Retrieval type | Calls | Size samples | Median bytes | Mean bytes | Maximum bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Antigravity web | 0 | 0 | — | — | — |
| Codex web | 0 | 0 | — | — | — |
| WebFetch | 34 | 34 | 11118.0 | 13361.0 | 46708 |
| WebSearch | 26 | 26 | 3525.5 | 3621.04 | 5545 |
| shell curl | 38 | 38 | 345.0 | 952.13 | 7714 |
| shell fastsh fetch | 0 | 0 | — | — | — |
| shell other web | 1 | 1 | 443 | 443.0 | 443 |
| shell wget | 0 | 0 | — | — | — |

### Codex

| Retrieval type | Calls | Size samples | Median bytes | Mean bytes | Maximum bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Antigravity web | 0 | 0 | — | — | — |
| Codex web | 54 | 54 | 20203.5 | 23881.19 | 40155 |
| WebFetch | 0 | 0 | — | — | — |
| WebSearch | 0 | 0 | — | — | — |
| shell curl | 0 | 0 | — | — | — |
| shell fastsh fetch | 0 | 0 | — | — | — |
| shell other web | 0 | 0 | — | — | — |
| shell wget | 0 | 0 | — | — | — |

### Antigravity (Orca)

| Retrieval type | Calls | Size samples | Median bytes | Mean bytes | Maximum bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Antigravity web | 0 | 0 | — | — | — |
| Codex web | 0 | 0 | — | — | — |
| WebFetch | 0 | 0 | — | — | — |
| WebSearch | 0 | 0 | — | — | — |
| shell curl | 0 | 0 | — | — | — |
| shell fastsh fetch | 0 | 0 | — | — | — |
| shell other web | 0 | 0 | — | — | — |
| shell wget | 0 | 0 | — | — | — |

## Saved output, read batching, and background work

| Source | Saved as too large | Same-session rereads | Turns with separate consecutive read messages | Background starts | Output polls | Forced stops |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Claude Code | 67 | 39 | 237 | 213 | 30 | 19 |
| Codex | 7 | 0 | 4 | 6 | 44 | 0 |
| Antigravity (Orca) | 0 | 0 | 2 | 0 | 0 | 0 |

## Source read reasons

| Source | Reason categories and counts |
| --- | --- |
| Claude Code | none |
| Codex | none |
| Antigravity (Orca) | no_matching_web_calls: 1 |

## Antigravity structure

- Expected placeholder path structure: `<hash>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl; each line: <object> with placeholder fields only`
- Observed placeholder-only record shapes: `<object>{<field>: <array>[<object>], <field>: <array>[<string>], <field>: <number>, <field>: <string>}; <object>{<field>: <array>[<object>], <field>: <number>, <field>: <string>}; <object>{<field>: <array>[<string>], <field>: <number>, <field>: <string>}; <object>{<field>: <number>, <field>: <string>}`
- Reason counts are categories only and never identify an affected file.

## Counting rules and limits

1. Web calls are classified from Claude tool names, Codex `exec` inputs containing `tools.web__run(...)`, and Antigravity `run_command` shell input; shell command tokens identify curl, wget, and `fastsh fetch`. Sizes are UTF-8 bytes from linked logged result text, including Codex custom-tool output. Results may be absent or truncated, so size samples can be fewer than calls; these counts do not measure bytes transferred on the network.
2. A saved output is counted when a tool result contains an output-too-large, saved-output, or persisted-output marker. A reread is counted only when a later recognized read call in the same JSONL file refers to an extracted saved artifact name. Exporters that omit the marker or path can cause undercounts; broad marker wording can cause false positives.
3. A mergeable turn has at least one pair of adjacent assistant messages in one user turn, each with a recognized read call. Read tools include `Read`/`Grep`/`Glob`, Antigravity `read_file`, and Codex shell calls found inside one `exec`; a Codex `exec` is one assistant invocation even if it contains several shell calls. Shell reads are limited to ls/cat/head/tail/sed/grep/rg/find/wc/stat/pwd/file and read-only git status/log/diff/show/rev-parse/branch. The logs do not prove independence, so this remains an opportunity heuristic.
4. Background starts use Claude `run_in_background`, Antigravity `WaitMsBeforeAsync`, or Codex `exec_command` calls with `yield_time_ms` whose linked result indicates a continuing session. Polls use BashOutput/TaskOutput/Monitor, Codex `write_stdin` and `wait`, and Antigravity polling tools. Stops use KillShell/TaskStop/kill/terminate-style names. Other exporter-specific names may be missed.
5. Time filtering uses a record timestamp when recognized and otherwise the containing file modification time. Subagent files are included as independent Claude JSONL files. Missing or unreadable sources stay at zero and carry only a reason category.

## Execution

- Command used for the saved report: `python3 -I <script> --days 30 --format md`
- Reference time: `2026-12-09T09:11:07.745974+00:00`
- Execution time: `2026-12-09T09:11:07.746618+00:00`
- Date range: `2026-11-09` to `2026-12-09`
