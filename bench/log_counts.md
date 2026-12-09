# 1-a 過去の作業ログ集計（直近 30 日）

- **対象期間**: 2026-11-09 〜 2026-12-09（基準時刻 `2026-12-09T09:11:07Z`）
- **集計スクリプト**: `bench/count_logs.py`（標準ライブラリのみ、読み取りのみ）
- **再現コマンド**: `python3 -I bench/count_logs.py --days 30 --now 2026-12-09T09:11:07Z --format md`
  - ログは今も増え続けているため、`--now` を同じにしても、基準時刻より後に追記されたレコードや同じファイル内の新しい行によって、数値がわずかに変わる（例: 同じ `--now` で再実行すると③の Claude Code が 237 → 236）。下の数値は上記時刻のスナップショット。
- **プライバシー**: 件数と統計値だけを載せている。会話本文、プロンプト、コマンド文字列、URL、ファイルパス、セッション ID、プロジェクト名は含まない。

## 要約（opus）

| 項目 | Claude Code | Codex | Antigravity（Orca 経由） |
| --- | ---: | ---: | ---: |
| セッション数 / ファイル数 | 120 / 199 | 43 / 43 | 1 / 1 |
| ① Web 取得の回数 | 99 | 54 | 0 |
| ① 1 回あたりの大きさ（中央値 / 平均 / 最大、バイト） | 種類別（下表） | 20,204 / 23,881 / 40,155 | — |
| ② 大きすぎてファイルに保存された回数 | 67 | 7 | 0 |
| ② そのファイルを同じセッションで読み直した回数 | 39 | 0 | 0 |
| ③ 読み取り系を別々のメッセージで続けて実行したターン数 | 237 | 4 | 2 |
| ④ 背景実行の開始 / 終了確認（ポーリング） / 強制終了 | 213 / 30 / 19 | 6 / 44 / 0 | 0 / 0 / 0 |

Claude Code の Web 取得の内訳:

| 種類 | 回数 | 中央値（バイト） | 平均（バイト） | 最大（バイト） |
| --- | ---: | ---: | ---: | ---: |
| WebFetch | 34 | 11,118 | 13,361 | 46,708 |
| WebSearch | 26 | 3,526 | 3,621 | 5,545 |
| シェルの curl | 38 | 345 | 952 | 7,714 |
| その他のシェル経由 | 1 | 443 | 443 | 443 |

### 読み取り方

- **① Web 取得**: 30 日で Claude Code 99 回、Codex 54 回（合計 153 回、1 日あたり約 5 回）。1 回の結果は、Claude の WebFetch で中央値 約 11 KB、Codex の web で中央値 約 20 KB。どちらも平均が中央値より大きく、少数の大きなページが平均を押し上げている。curl は中央値 345 バイトで、API の応答やヘッダー確認など小さな取得が中心と見られる。Web 取得は「月に数回」ではなく、日常的に起きている。
- **② 出力のファイル保存と読み直し**: Claude Code で 67 回保存され、39 回（約 6 割）読み直されている。Codex は 7 回保存、読み直しは 0 回。
- **③ まとめられた可能性**: Claude Code で 237 ターン。ただしこれは「連続した読み取り系コマンドがあった」という機会の数で、本当に互いに独立だったか（並列にできたか）はログからは分からない。上限の目安として読む。
- **④ 背景実行**: Claude Code で 213 回の背景実行に対し、終了確認 30 回、強制終了 19 回。Codex は背景実行 6 回に対しポーリング 44 回で、1 回の背景処理につき何度も確認している。
- **Antigravity**: Orca 経由のログは 1 会話（174 レコード）だけで、おそらくこの計画の司令役（neon）自身の会話。サンプルとして小さすぎるため、判断材料には使わない。

### 注意（数字の偏り）

- 期間には、この fastsh-lite 計画そのものの作業（2026-12-09）が含まれる。量は全体のごく一部だが、③④の一部はこの作業由来。
- Claude Code にはサブエージェントのログも含めている。サブエージェントの呼び出しも 1 回として数えている。
- Codex の「web」（`tools.web__run`）は、ページ取得と検索の両方を含み、区別していない。
- Codex でシェル経由の curl / wget は 0 回と出たが、ログ全体を単語で探すと数回は現れる（コマンド以外の文中に出たものか、分類の漏れかは未確認）。

## 数え方のルール

1. **Web 取得**: Claude Code は `WebFetch` / `WebSearch` のツール名、Codex は `exec` ツールの入力内の `tools.web__run(...)`、Antigravity は `run_command` のコマンド。シェルのコマンドは先頭のトークンで curl / wget / `fastsh fetch` / その他を区別する。大きさは、ログに残った結果テキストの UTF-8 バイト数（ネットワークで転送したバイト数ではない）。結果が記録されていない呼び出しは大きさの標本に含めない。
2. **ファイルに保存された出力**: ツール結果に「出力が大きすぎる」「ファイルに保存した」「persisted-output」などの印がある回。**読み直し**は、同じセッションのその後の読み取り呼び出しが、保存されたファイル名を参照した回。印の文言が違う場合は数え漏れ、広い文言は誤検出の可能性がある。
3. **まとめられた可能性がある回**: 1 ターン（ユーザー入力から次のユーザー入力まで）の中に、読み取り系の呼び出しを含むアシスタントのメッセージが **別々に連続して** 2 つ以上あったターン。同じメッセージ内の並列呼び出しは数えない。読み取り系は `Read` / `Grep` / `Glob`、Antigravity の `read_file`、シェルの ls / cat / head / tail / sed / grep / rg / find / wc / stat / pwd / file と、読み取りだけの git（status / log / diff / show / rev-parse / branch）。Codex の `exec` 1 回は、中に複数のシェル呼び出しがあっても 1 回と数える。
4. **背景実行**: 開始は Claude の `run_in_background`、Antigravity の `WaitMsBeforeAsync`、Codex の `yield_time_ms` 付き `exec_command` のうち結果が「実行中のまま」だったもの。終了確認は BashOutput / TaskOutput / Monitor、Codex の `write_stdin` と `wait`。強制終了は KillShell / TaskStop / kill / terminate 系の名前。
5. **期間**: レコードのタイムスタンプで判定し、無ければファイルの更新時刻を使う。

## 付録: スクリプトの出力（基準時刻 `2026-12-09T09:11:07Z` の実行結果そのまま）

### Local assistant log counts

- Run time: `2026-12-09T09:11:07.746618+00:00`
- Reference time: `2026-12-09T09:11:07.745974+00:00`
- Command: `python3 -I <script> --days 30 --format md`
- Period: 2026-11-09 through 2026-12-09 (timestamp when present; file modification time otherwise)
- Claude Code includes all nested project JSONL files, including subagent files. Session counts use unique recorded session IDs when present, plus one fallback per file with no ID; if no IDs are present they equal the file count.
- Privacy: this report contains counts, byte statistics, reason categories, and placeholder-only structure descriptions; it contains no transcript content, prompts, commands, URLs, domains, local paths, IDs, or project names.

#### Files and sessions

| Source | Sessions | JSONL files | Parsed records | Records in period |
| --- | ---: | ---: | ---: | ---: |
| Claude Code | 120 | 199 | 132614 | 128366 |
| Codex | 43 | 43 | 5411 | 5410 |
| Antigravity (Orca) | 1 | 1 | 174 | 174 |

#### Web retrievals

Calls count tool invocations. Result byte sizes use logged result text encoded as UTF-8; rows with no recorded result have no size sample.

##### Claude Code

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

##### Codex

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

##### Antigravity (Orca)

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

#### Saved output, read batching, and background work

| Source | Saved as too large | Same-session rereads | Turns with separate consecutive read messages | Background starts | Output polls | Forced stops |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Claude Code | 67 | 39 | 237 | 213 | 30 | 19 |
| Codex | 7 | 0 | 4 | 6 | 44 | 0 |
| Antigravity (Orca) | 0 | 0 | 2 | 0 | 0 | 0 |

#### Source read reasons

| Source | Reason categories and counts |
| --- | --- |
| Claude Code | none |
| Codex | none |
| Antigravity (Orca) | no_matching_web_calls: 1 |

#### Antigravity structure

- Expected placeholder path structure: `<hash>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl; each line: <object> with placeholder fields only`
- Observed placeholder-only record shapes: `<object>{<field>: <array>[<object>], <field>: <array>[<string>], <field>: <number>, <field>: <string>}; <object>{<field>: <array>[<object>], <field>: <number>, <field>: <string>}; <object>{<field>: <array>[<string>], <field>: <number>, <field>: <string>}; <object>{<field>: <number>, <field>: <string>}`
- Reason counts are categories only and never identify an affected file.

#### Counting rules and limits

1. Web calls are classified from Claude tool names, Codex `exec` inputs containing `tools.web__run(...)`, and Antigravity `run_command` shell input; shell command tokens identify curl, wget, and `fastsh fetch`. Sizes are UTF-8 bytes from linked logged result text, including Codex custom-tool output. Results may be absent or truncated, so size samples can be fewer than calls; these counts do not measure bytes transferred on the network.
2. A saved output is counted when a tool result contains an output-too-large, saved-output, or persisted-output marker. A reread is counted only when a later recognized read call in the same JSONL file refers to an extracted saved artifact name. Exporters that omit the marker or path can cause undercounts; broad marker wording can cause false positives.
3. A mergeable turn has at least one pair of adjacent assistant messages in one user turn, each with a recognized read call. Read tools include `Read`/`Grep`/`Glob`, Antigravity `read_file`, and Codex shell calls found inside one `exec`; a Codex `exec` is one assistant invocation even if it contains several shell calls. Shell reads are limited to ls/cat/head/tail/sed/grep/rg/find/wc/stat/pwd/file and read-only git status/log/diff/show/rev-parse/branch. The logs do not prove independence, so this remains an opportunity heuristic.
4. Background starts use Claude `run_in_background`, Antigravity `WaitMsBeforeAsync`, or Codex `exec_command` calls with `yield_time_ms` whose linked result indicates a continuing session. Polls use BashOutput/TaskOutput/Monitor, Codex `write_stdin` and `wait`, and Antigravity polling tools. Stops use KillShell/TaskStop/kill/terminate-style names. Other exporter-specific names may be missed.
5. Time filtering uses a record timestamp when recognized and otherwise the containing file modification time. Subagent files are included as independent Claude JSONL files. Missing or unreadable sources stay at zero and carry only a reason category.

#### Execution

- Command used for the saved report: `python3 -I <script> --days 30 --format md`
- Reference time: `2026-12-09T09:11:07.745974+00:00`
- Execution time: `2026-12-09T09:11:07.746618+00:00`
- Date range: `2026-11-09` to `2026-12-09`
