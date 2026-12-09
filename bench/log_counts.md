# 1-a 過去の作業ログ集計（直近 30 日）

- **対象期間**: 2026-11-09 〜 2026-12-09（基準時刻 `2026-12-09T09:11:07Z`）
- **集計スクリプト**: `bench/count_logs.py`（標準ライブラリのみ、読み取りのみ）
- **再現コマンド**: `python3 -I bench/count_logs.py --days 30 --now 2026-12-09T09:11:07Z --format md`
  - ログは今も増え続けているため、`--now` を同じにしても、基準時刻より後に追記されたレコードによって数値がわずかに変わることがある（例: 初版と再集計で③の Claude Code が 237 → 235）。下の数値は R001 修正後のスクリプトで 2026-12-09 に再集計したもの。
- **プライバシー**: 件数と統計値だけを載せている。会話本文、プロンプト、コマンド文字列、URL、ファイルパス、セッション ID、プロジェクト名は含まない。
- **R001（sol のレビュー）による修正**: ② の読み直しの判定（S-02）、Web の数え方と表記（S-05）、Codex の `write_stdin` / `wait` の表記（S-06）を直した。修正前後の違いは下の「修正前との違い」を参照。

## 要約（opus）

| 項目 | Claude Code | Codex | Antigravity（Orca 経由） |
| --- | ---: | ---: | ---: |
| ① Web 関連呼び出しの合計（検索を含む） | 99 | 54 | 0 |
| ① うちページ取得 | 73 | 区別できず（下記） | 0 |
| ① うち検索 | 26 | 26 | 0 |
| ② 大きすぎてファイルに保存された回数 | 67 | 7 | 0 |
| ② 保存のあとに、同じセッションでそのファイルを読み直した回数 | 31 | 0 | 0 |
| ③ 読み取り系を別々のメッセージで続けて実行したターン数 | 235 | 4 | 2 |
| ④ 背景実行の開始 | 213 | 6 | 0 |
| ④ 背景処理への確認・入力の呼び出し | 出力確認 30 | `write_stdin` / `wait` 44 | 0 |
| ④ 強制終了 | 19 | 0 | 0 |

① の 1 回あたりの大きさ（ログに残った結果テキストのバイト数）:

| ツール | 区分 | 回数 | 中央値 | 平均 | 最大 |
| --- | --- | ---: | ---: | ---: | ---: |
| Claude Code | ページ取得（WebFetch 34、curl 38、その他のシェル 1） | 73 | 1,535 | 6,725 | 46,708 |
| Claude Code | 　うち WebFetch | 34 | 11,118 | 13,361 | 46,708 |
| Claude Code | 　うち curl | 38 | 345 | 952 | 7,714 |
| Claude Code | 検索（WebSearch） | 26 | 3,526 | 3,621 | 5,545 |
| Codex | 検索 | 26 | 25,030 | 27,549 | 40,155 |
| Codex | 区別できない web 呼び出し | 28 | 18,733 | 20,475 | 40,155 |

Codex の背景処理への呼び出し 44 件の内訳: 空入力の `write_stdin` 33 件、文字を送った `write_stdin` 0 件、`wait` 11 件。どの背景セッションに対する呼び出しかは、ログから紐付けられなかった（引数にセッションの識別子が残っていない）。

### 読み取り方

- **① Web**: 30 日で Claude Code 99 回、Codex 54 回の Web 関連の呼び出しがあった（合計 153 回、1 日あたり約 5 回）。ただしこの合計には検索が含まれる（Claude 26 回、Codex は少なくとも 26 回）。**ページを取得したことが確かな回数** は Claude Code の 73 回（うち WebFetch 34 回、curl 38 回）で、Codex の残り 28 回はページを開いたのか検索したのかをログから区別できない。Claude の WebFetch は 1 回あたり中央値 約 11 KB、curl は中央値 345 バイトで、API の応答やヘッダー確認など小さな取得が中心と見られる。Web 取得は「月に数回」ではなく日常的に起きている。
- **② 出力のファイル保存と読み直し**: Claude Code で 67 回保存され、そのあと同じセッションで読み直したのは 31 回（約 46%）。Codex は 7 回保存、読み直しは 0 回。
- **③ まとめられた可能性**: Claude Code で 235 ターン。これは「連続した読み取り系のコマンドがあった」という機会の数で、本当に互いに独立だったか（並列にできたか）はログからは分からない。上限の目安として読む。
- **④ 背景実行**: Claude Code は 213 回の背景実行に対し、出力確認 30 回、強制終了 19 回。Codex は背景開始 6 回に対し、背景処理への `write_stdin` / `wait` の呼び出しが 44 回（うち 33 回は空入力の `write_stdin`、11 回は `wait`）。ただし、これらがどの背景処理に対するものかは紐付けられないため、「1 つの背景処理を何度も確認した」とまでは言えない。
- **Antigravity**: Orca 経由のログは 1 会話（集計期間内 174 レコード）だけで、おそらくこの計画の司令役（neon）自身の会話。サンプルとして小さすぎるため、判断材料には使わない。

### 修正前との違い（R001）

| 項目 | 修正前 | 修正後 | 理由 |
| --- | ---: | ---: | --- |
| ② Claude Code の読み直し | 39 | 31 | 保存より前の読み取りも数えていた。保存結果を観測した後の読み取りだけにした（S-02。sol の独立集計では 30） |
| ③ Claude Code | 237 | 235 | 基準時刻より後に追記されたレコードの影響（判定方法は変えていない） |
| ① の表記 | 「Web 取得 153 回」 | 「Web 関連呼び出し 153 回（検索を含む）」とページ取得を分けて表記 | 153 回には検索が含まれていた（S-05） |
| ① Codex のシェル経由の curl / wget | 0 | 0 | `cmd` キーに引用符が付いた呼び出しも読めるように直した（S-05）が、対象期間の実ログでは 0 件のまま |
| ④ Codex の 44 件 | 「終了確認（ポーリング）」 | 「背景処理への `write_stdin` / `wait` の呼び出し」と内訳 | 背景処理に紐付けていないので終了確認とは断定できない（S-06） |

### 注意（数字の偏り）

- 期間には、この fastsh-lite 計画そのものの作業（2026-12-09）が含まれる。量は全体のごく一部だが、③④の一部はこの作業由来。段階 1 の測定（`claude -p` / `codex exec`）は、セッションを保存しない指定で実行したので集計に入っていない。
- Claude Code にはサブエージェントのログも含めている。サブエージェントの呼び出しも 1 回として数えている。
- Codex のセッション数は、基準時刻より後に作られたファイル（期間外のレコードだけを持つもの）も数えているため、初版の 43 から 58 に増えている。期間内のレコード数はほぼ同じ（5,410 → 5,409）。

## 数え方のルール

1. **Web**: Claude Code は `WebFetch`（ページ取得）と `WebSearch`（検索）のツール名。Codex は `exec` ツールの入力内の `tools.web__run(...)` で、検索のクエリだけのものを「検索」、ページを開く・ページ内検索のものを「ページ取得」、どちらとも判定できないものを「区別できない」とする。シェルのコマンド（Claude の Bash、Codex の `exec_command`、Antigravity の `run_command`）は、`cmd` の引用符の有無や `bash -lc` / `zsh -lc` の中身まで取り出してから、curl / wget / `fastsh fetch` をページ取得として数える。大きさは、ログに残った結果テキストの UTF-8 バイト数（ネットワークで転送したバイト数ではない）。
2. **ファイルに保存された出力**: ツール結果に「出力が大きすぎる」「ファイルに保存した」「persisted-output」などの印がある回。**読み直し** は、同じセッションの中で、その保存結果を観測した **後** に、保存されたファイル名を参照した読み取りの回。同じメッセージ内の読み取りは、そのメッセージの保存結果を見ていないので数えない。印の文言が違う場合は数え漏れ、広い文言は誤検出の可能性がある。
3. **まとめられた可能性がある回**: 1 ターン（ユーザー入力から次のユーザー入力まで）の中に、読み取り系の呼び出しを含むアシスタントのメッセージが **別々に連続して** 2 つ以上あったターン。同じメッセージ内の並列呼び出しは数えない。読み取り系は `Read` / `Grep` / `Glob`、Antigravity の `read_file`、シェルの ls / cat / head / tail / sed / grep / rg / find / wc / stat / pwd / file と、読み取りだけの git（status / log / diff / show / rev-parse / branch）。Codex の `exec` 1 回は、中に複数のシェル呼び出しがあっても 1 回と数える。
4. **背景実行**: 開始は Claude の `run_in_background`、Antigravity の `WaitMsBeforeAsync`、Codex の `yield_time_ms` 付き `exec_command` のうち結果が「実行中のまま」だったもの。Claude の確認は BashOutput / TaskOutput / Monitor。Codex は `write_stdin`（空入力か、文字を送ったか）と `wait` の呼び出しをそのまま数え、終了確認かどうかは判定しない。強制終了は KillShell / TaskStop / kill / terminate 系の名前。
5. **期間**: レコードのタイムスタンプで判定し、無ければファイルの更新時刻を使う。

## 付録: スクリプトの出力（基準時刻 `2026-12-09T09:11:07Z`、R001 修正後の実行結果そのまま）

### Local assistant log counts

- Run time: `2026-12-09T11:55:27.173965+00:00`
- Reference time: `2026-12-09T09:11:07+00:00`
- Command: `python3 -I <script> --days 30 --format md`
- Period: 2026-11-09 through 2026-12-09 (timestamp when present; file modification time otherwise)
- Claude Code includes all nested project JSONL files, including subagent files. Session counts use unique recorded session IDs when present, plus one fallback per file with no ID; if no IDs are present they equal the file count.
- Privacy: this report contains counts, byte statistics, reason categories, and placeholder-only structure descriptions; it contains no transcript content, prompts, commands, URLs, domains, local paths, IDs, or project names.

#### Files and sessions

| Source | Sessions | JSONL files | Parsed records | Records in period |
| --- | ---: | ---: | ---: | ---: |
| Claude Code | 120 | 199 | 135275 | 126313 |
| Codex | 58 | 58 | 7990 | 5409 |
| Antigravity (Orca) | 1 | 1 | 303 | 174 |

#### Web retrievals

Calls count tool invocations. Result byte sizes use logged result text encoded as UTF-8; rows with no recorded result have no size sample.

##### Claude Code

| Retrieval type | Calls | Size samples | Median bytes | Mean bytes | Maximum bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Web 関連呼び出し合計 | 99 | 99 | 2973 | 5909.55 | 46708 |
| ページ取得 | 73 | 73 | 1535 | 6724.63 | 46708 |
| 検索 | 26 | 26 | 3525.5 | 3621.04 | 5545 |
| 区別不能 | 0 | 0 | — | — | — |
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
| Web 関連呼び出し合計 | 54 | 54 | 20203.5 | 23881.19 | 40155 |
| ページ取得 | 0 | 0 | — | — | — |
| 検索 | 26 | 26 | 25029.5 | 27549.35 | 40155 |
| 区別不能 | 28 | 28 | 18732.5 | 20475.04 | 40155 |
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
| Web 関連呼び出し合計 | 0 | 0 | — | — | — |
| ページ取得 | 0 | 0 | — | — | — |
| 検索 | 0 | 0 | — | — | — |
| 区別不能 | 0 | 0 | — | — | — |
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
| Claude Code | 67 | 31 | 235 | 213 | 30 | 19 |
| Codex | 7 | 0 | 4 | 6 | 44 | 0 |
| Antigravity (Orca) | 0 | 0 | 2 | 0 | 0 | 0 |

Codex: 背景セッションへの write_stdin / wait 呼び出しの内訳

| 空入力の write_stdin | 文字を送った write_stdin | wait | 背景開始セッションに紐付いた呼び出し |
| ---: | ---: | ---: | ---: |
| 33 | 0 | 11 | None |

#### Source read reasons

| Source | Reason categories and counts |
| --- | --- |
| Claude Code | none |
| Codex | no_records_in_period: 15 |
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
- Reference time: `2026-12-09T09:11:07+00:00`
- Execution time: `2026-12-09T11:55:27.173965+00:00`
- Date range: `2026-11-09` to `2026-12-09`
