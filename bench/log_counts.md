# 1-a 過去の作業ログ集計（直近 30 日）

- **対象期間**: 2026-11-09 〜 2026-12-09（基準時刻 `2026-12-09T09:11:07Z`）
- **集計スクリプト**: `bench/count_logs.py`（標準ライブラリのみ、読み取りのみ）。合成ログによる再現テストは `bench/tests/test_count_logs.py`
- **再現コマンド**: `python3 -I bench/count_logs.py --days 30 --now 2026-12-09T09:11:07Z --format md`
  - ログは今も増え続けているため、`--now` を同じにしても、基準時刻より後に追記されたレコードによって数値がわずかに変わることがある（例: 初版と再集計で③の Claude Code が 237 → 235）。期間内のレコード数は R001 時点と同じ（Claude Code 126,313、Codex 5,409）。下の数値は R002 修正後のスクリプトで 2026-12-09 に再集計したもの。
- **プライバシー**: 件数と統計値だけを載せている。会話本文、プロンプト、コマンド文字列、URL、ファイルパス、セッション ID、プロジェクト名は含まない。
- **レビューによる修正**: R001 で ②（S-02）、①の表記（S-05）、④の Codex 表記（S-06）を直し、R002 で ②の観測順と重複除去（S-02）、① Codex の Web 分類と同一 `exec` 内の複数コマンド（S-05）、④ Codex の引数の読み取りと背景セッションの紐付け（S-06）を直した。違いは下の「修正前との違い」を参照。

## 要約（opus）

| 項目 | Claude Code | Codex | Antigravity（Orca 経由） |
| --- | ---: | ---: | ---: |
| ① Web 関連呼び出しの合計（検索を含む） | 99 | 54 | 0 |
| ① うちページ取得だけ | 73 | 24 | 0 |
| ① うち検索だけ | 26 | 16 | 0 |
| ① うちページ取得と検索の併用 | 0 | 9 | 0 |
| ① うち区別できない | 0 | 5 | 0 |
| ② 大きすぎてファイルに保存された回数 | 67 | 7 | 0 |
| ② 保存のあとに、同じセッションでそのファイルを読み直した回数 | 29 | 1 | 0 |
| ③ 読み取り系を別々のメッセージで続けて実行したターン数 | 235 | 4 | 2 |
| ④ 背景実行の開始 | 213 | 22 | 0 |
| ④ 背景処理への確認・入力の呼び出し | 出力確認 30 | `write_stdin` / `wait` 46 | 0 |
| ④ 強制終了 | 19 | 0 | 0 |

① の 1 回あたりの大きさ（ログに残った結果テキストのバイト数）:

| ツール | 区分 | 回数 | 中央値 | 平均 | 最大 |
| --- | --- | ---: | ---: | ---: | ---: |
| Claude Code | ページ取得（WebFetch 34、curl 38、その他のシェル 1） | 73 | 1,535 | 6,725 | 46,708 |
| Claude Code | 　うち WebFetch | 34 | 11,118 | 13,361 | 46,708 |
| Claude Code | 　うち curl | 38 | 345 | 952 | 7,714 |
| Claude Code | 検索（WebSearch） | 26 | 3,526 | 3,621 | 5,545 |
| Codex | ページ取得だけ（`open` / `find` / `click`） | 24 | 20,316 | 25,326 | 40,155 |
| Codex | 検索だけ（`search_query`） | 16 | 21,867 | 26,210 | 40,155 |
| Codex | ページ取得と検索の併用 | 9 | 30,520 | 29,043 | 40,154 |
| Codex | 区別できない（引数が変数などで読めない） | 5 | 239 | 202 | 350 |

Codex の背景処理への呼び出し 46 件の内訳: 空入力の `write_stdin` 29 件、文字を送った `write_stdin` 0 件、入力が読めない（文字列でない式を渡した）`write_stdin` 6 件、`wait` 11 件。このうち 17 件は、引数の `session_id` が同じファイル内で先に開始した背景セッションの ID と一致した。残りは、`session_id` が変数などで読めないもの、開始が集計期間より前のもの、`wait`（`session_id` ではなく別の識別子を使う）など。

### 読み取り方

- **① Web**: 30 日で Claude Code 99 回、Codex 54 回の Web 関連の呼び出しがあった（合計 153 回、1 日あたり約 5 回）。この合計には検索が含まれる。**ページを取得したことが確かな回数** は Claude Code 73 回（うち WebFetch 34 回、curl 38 回）と Codex 24 回で、Codex にはこのほかに 1 回の呼び出しでページ取得と検索を両方した回が 9 回ある。Claude の WebFetch は 1 回あたり中央値 約 11 KB、curl は中央値 345 バイトで、API の応答やヘッダー確認など小さな取得が中心と見られる。Codex のページ取得は 1 回あたり中央値 約 20 KB と大きい。Web 取得は「月に数回」ではなく日常的に起きている。
- **② 出力のファイル保存と読み直し**: Claude Code で 67 回保存され、そのあと同じセッションで読み直したのは 29 回（約 43%）。Codex は 7 回保存、読み直しは 1 回。
- **③ まとめられた可能性**: Claude Code で 235 ターン。これは「連続した読み取り系のコマンドがあった」という機会の数で、本当に互いに独立だったか（並列にできたか）はログからは分からない。上限の目安として読む。
- **④ 背景実行**: Claude Code は 213 回の背景実行に対し、出力確認 30 回、強制終了 19 回。Codex は背景開始 22 回（セッション ID の数）に対し、背景処理への `write_stdin` / `wait` の呼び出しが 46 回。文字入力は 0 件なので、紐付けできた 17 件は開始済みのセッションへの空入力（または入力不明）の `write_stdin` で、背景処理の出力の確認に使われたと見られる。紐付けできない残りについては、どの背景処理に対するものかは言えない。
- **Antigravity**: Orca 経由のログは 1 会話（集計期間内 174 レコード）だけで、おそらくこの計画の司令役（neon）自身の会話。サンプルとして小さすぎるため、判断材料には使わない。

### 修正前との違い（R002）

| 項目 | R001 版 | R002 版 | 理由 |
| --- | ---: | ---: | --- |
| ② Claude Code の読み直し | 31 | 29（重複除去前 30） | 保存先は、結果のレコード自身の位置と期間で登録するようにした。期間外（開始前）の保存結果を期間内の読み取りに結び付けていた 1 件が外れて 30。そのうち 1 件は同じ読み取り呼び出し（同じ呼び出し ID）が 2 回記録されていたもので、呼び出し単位で重複を除いて 29（S-02。sol の独立集計 30 / 29 と一致） |
| ② Codex の読み直し | 0 | 1 | 同じ `exec` 内の 2 本目以降のシェル呼び出しが重複扱いで落ちていたのを直した（S-05）ため、読み取りとして見えるようになった |
| ① Codex の内訳 | 検索 26、区別できない 28 | ページ取得 24、検索 16、併用 9、区別できない 5 | `tools.web__run(...)` に渡したオブジェクトの最上位のキー（`open` / `find` / `click` とその他、`search_query`）で分類するようにした（S-05）。sol の独立集計（ページ操作のみ 25、併用 8、検索のみ 16、引数なし 5）との差 1 件は、1 つの `exec` の中で `web__run` を 2 回（ページを開く 1 回と検索 1 回）呼んだもので、本集計は `exec` 単位で「併用」に数えている |
| ① Codex のシェル経由の curl / wget | 0 | 0 | 同じ `exec` 内の 2 本目以降（例: `pwd` の後の `curl`）も数えるようにした（S-05）が、対象期間の実ログでは 0 件のまま |
| ④ Codex の開始 | 6 | 22 | 開始の判定を、実行結果の封筒（`wall_time_seconds` の次に `exit_code` ではなく `session_id` が来る＝実行中）にし、新しいセッション ID ごとに 1 回と数えるようにした。以前はコマンド本文に `yield_time_ms` があるものだけを見ていた（S-06） |
| ④ Codex の `write_stdin` / `wait` | 44（空入力 33、`wait` 11） | 46（空入力 29、文字入力 0、入力不明 6、`wait` 11） | 1 つの `exec` 内の `write_stdin` を 1 件ずつ数え、引数（`chars`、`session_id`）を読むようにした。以前は引数を読まずに空入力とみなしていた（S-06） |
| ④ 紐付け | なし（「識別子が残っていない」と記載） | 17 件 | 引数の `session_id` を読み、先に開始したセッションの ID と照合した（S-06）。R001 版の「引数に識別子が残っていない」は誤りで、実際は集計が引数を読めていなかった |

R001 での変更（② 39 → 31、③ 237 → 235、① の表記を「Web 関連呼び出し（検索を含む）」に変更、④ Codex を「終了確認」ではなく「`write_stdin` / `wait` の呼び出し」と表記）は git の履歴（0ea20b8）を参照。

### 注意（数字の偏り）

- 期間には、この fastsh-lite 計画そのものの作業（2026-12-09）が含まれる。量は全体のごく一部だが、③④の一部はこの作業由来。段階 1 の測定（`claude -p` / `codex exec`）は、セッションを保存しない指定で実行したので集計に入っていない。
- Claude Code にはサブエージェントのログも含めている。サブエージェントの呼び出しも 1 回として数えている。
- セッション数・ファイル数は、基準時刻より後に作られたファイル（期間外のレコードだけを持つもの）も数えるため、再集計のたびに増える（Codex は初版 43 → R001 58 → R002 67）。期間内のレコード数は変わっていない。

## 数え方のルール

1. **Web**: Claude Code は `WebFetch`（ページ取得）と `WebSearch`（検索）のツール名。Codex は `exec` ツールの入力内の `tools.web__run(...)` に渡したオブジェクトの最上位のキーで分ける。`open` / `find` / `click` / `screenshot` があれば「ページ取得」、`search_query` / `image_query` があれば「検索」、両方なら「併用」、どちらも無い・引数が変数などで読めないものは「区別できない」。1 つの `exec` の中に複数の `web__run` があれば、キーを合わせて 1 回と数える。シェルのコマンド（Claude の Bash、Codex の `exec_command`、Antigravity の `run_command`）は、`cmd` の引用符の有無や `bash -lc` / `zsh -lc` の中身まで取り出し、同じ `exec` 内のすべてのシェル呼び出しを 1 件ずつ見て、curl / wget / `fastsh fetch` をページ取得として数える。大きさは、ログに残った結果テキストの UTF-8 バイト数（ネットワークで転送したバイト数ではない）。
2. **ファイルに保存された出力**: ツール結果に「出力が大きすぎる」「ファイルに保存した」「persisted-output」などの印がある回。保存先は、その結果が記録されたレコードの位置で、そのレコードが期間内のときだけ登録する（呼び出し ID で先の結果を先取りしない）。**読み直し** は、期間内の読み取りのうち、それより前のレコードで登録された保存先を参照したもの。同じ読み取り呼び出し（ツール名・呼び出し ID・`exec` 内の位置が同じ）が複数回記録されていても 1 回と数え、重複除去前の件数も併記する。印の文言が違う場合は数え漏れ、広い文言は誤検出の可能性がある。
3. **まとめられた可能性がある回**: 1 ターン（ユーザー入力から次のユーザー入力まで）の中に、読み取り系の呼び出しを含むアシスタントのメッセージが **別々に連続して** 2 つ以上あったターン。同じメッセージ内の並列呼び出しは数えない。読み取り系は `Read` / `Grep` / `Glob`、Antigravity の `read_file`、シェルの ls / cat / head / tail / sed / grep / rg / find / wc / stat / pwd / file と、読み取りだけの git（status / log / diff / show / rev-parse / branch）。Codex の `exec` 1 回は、中に複数のシェル呼び出しがあっても 1 回と数える。
4. **背景実行**: 開始は Claude の `run_in_background`、Antigravity の `WaitMsBeforeAsync`、Codex は `exec` の実行結果が「実行中」を示すもの（`wall_time_seconds` の次が `exit_code` ではなく `session_id`）で、新しいセッション ID ごとに 1 回。Claude の確認は BashOutput / TaskOutput / Monitor。Codex は `write_stdin` を引数 `chars` で「空入力」「文字入力」「入力不明（文字列でない式）」に分け、`wait` と合わせてそのまま数える（終了確認かどうかは判定しない）。引数の `session_id` が文字どおりの値で、先に開始したセッションの ID と一致したものを「紐付いた呼び出し」とする。強制終了は KillShell / TaskStop / kill / terminate 系の名前。
5. **期間**: レコードのタイムスタンプで判定し、無ければファイルの更新時刻を使う。

## 付録: スクリプトの出力（基準時刻 `2026-12-09T09:11:07Z`、R002 修正後の実行結果そのまま。見出しの階層だけ 2 段下げた）

### Local assistant log counts

- Run time: `2026-12-09T12:28:40.654345+00:00`
- Reference time: `2026-12-09T09:11:07+00:00`
- Command: `python3 -I <script> --days 30 --format md`
- Period: 2026-11-09 through 2026-12-09 (timestamp when present; file modification time otherwise)
- Claude Code includes all nested project JSONL files, including subagent files. Session counts use unique recorded session IDs when present, plus one fallback per file with no ID; if no IDs are present they equal the file count.
- Privacy: this report contains counts, byte statistics, reason categories, and placeholder-only structure descriptions; it contains no transcript content, prompts, commands, URLs, domains, local paths, IDs, or project names.

#### Files and sessions

| Source | Sessions | JSONL files | Parsed records | Records in period |
| --- | ---: | ---: | ---: | ---: |
| Claude Code | 121 | 200 | 137187 | 126313 |
| Codex | 69 | 69 | 9597 | 5409 |
| Antigravity (Orca) | 1 | 1 | 337 | 174 |

#### Web retrievals

Calls count tool invocations. Result byte sizes use logged result text encoded as UTF-8; rows with no recorded result have no size sample.

##### Claude Code

| Retrieval type | Calls | Size samples | Median bytes | Mean bytes | Maximum bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Web 関連呼び出し合計 | 99 | 99 | 2973 | 5909.55 | 46708 |
| ページ取得 | 73 | 73 | 1535 | 6724.63 | 46708 |
| 検索 | 26 | 26 | 3525.5 | 3621.04 | 5545 |
| ページ取得＋検索（併用） | 0 | 0 | — | — | — |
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
| ページ取得 | 24 | 24 | 20316.0 | 25326.42 | 40155 |
| 検索 | 16 | 16 | 21867.0 | 26209.56 | 40155 |
| ページ取得＋検索（併用） | 9 | 9 | 30520 | 29042.89 | 40154 |
| 区別不能 | 5 | 5 | 239 | 202.2 | 350 |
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
| ページ取得＋検索（併用） | 0 | 0 | — | — | — |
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
| Claude Code | 67 | 29 | 235 | 213 | 30 | 19 |
| Codex | 7 | 1 | 4 | 22 | 46 | 0 |
| Antigravity (Orca) | 0 | 0 | 2 | 0 | 0 | 0 |

Claude Code raw reread events before deduplication: 30.

Codex: 背景セッションへの write_stdin / wait 呼び出しの内訳

| 空入力の write_stdin | 文字を送った write_stdin | 入力不明の write_stdin | wait | 背景開始セッションに紐付いた呼び出し |
| ---: | ---: | ---: | ---: | ---: |
| 29 | 0 | 6 | 11 | 17 |

#### Source read reasons

| Source | Reason categories and counts |
| --- | --- |
| Claude Code | no_records_in_period: 1 |
| Codex | no_records_in_period: 26 |
| Antigravity (Orca) | no_matching_web_calls: 1 |

#### Antigravity structure

- Expected placeholder path structure: `<hash>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl; each line: <object> with placeholder fields only`
- Observed placeholder-only record shapes: `<object>{<field>: <array>[<object>], <field>: <array>[<string>], <field>: <number>, <field>: <string>}; <object>{<field>: <array>[<object>], <field>: <number>, <field>: <string>}; <object>{<field>: <array>[<string>], <field>: <number>, <field>: <string>}; <object>{<field>: <number>, <field>: <string>}`
- Reason counts are categories only and never identify an affected file.

#### Counting rules and limits

1. Web calls are classified from Claude tool names, Codex `exec` inputs containing `tools.web__run(...)`, and Antigravity `run_command` shell input; shell command tokens identify curl, wget, and `fastsh fetch`. Sizes are UTF-8 bytes from linked logged result text, including Codex custom-tool output. Results may be absent or truncated, so size samples can be fewer than calls; these counts do not measure bytes transferred on the network. Codex web calls are grouped by the top-level keys of every tools.web__run object in one exec: open/find/click/screenshot = page, search_query/image_query = search, both = page+search, neither or unreadable = unknown. Every exec_command and write_stdin inside one exec is counted separately.
2. A saved output is counted when a tool result contains an output-too-large, saved-output, or persisted-output marker. Saved paths are registered at the line and period of the result event itself (standalone result records or results embedded in the call); a read call counts as a reread only if a saved path was registered on an earlier record. Each read call (name, call ID, position in the exec) is counted once; the raw event count before this deduplication is shown separately. Exporters that omit the marker or path can cause undercounts; broad marker wording can cause false positives.
3. A mergeable turn has at least one pair of adjacent assistant messages in one user turn, each with a recognized read call. Read tools include `Read`/`Grep`/`Glob`, Antigravity `read_file`, and Codex shell calls found inside one `exec`; a Codex `exec` is one assistant invocation even if it contains several shell calls. Shell reads are limited to ls/cat/head/tail/sed/grep/rg/find/wc/stat/pwd/file and read-only git status/log/diff/show/rev-parse/branch. The logs do not prove independence, so this remains an opportunity heuristic.
4. Background starts use Claude `run_in_background`, Antigravity `WaitMsBeforeAsync`, or a Codex exec whose result envelope reports a running session (wall_time_seconds followed by session_id instead of exit_code); each new Codex session ID counts once. Codex write_stdin calls are split into empty input, text input, and unknown input (an argument that is not a literal string); write_stdin and wait calls are linked when their literal session_id matches a prior start. Polls use BashOutput/TaskOutput/Monitor, Codex write_stdin and wait, and Antigravity polling tools. Stops use KillShell/TaskStop/kill/terminate-style names. Other exporter-specific names may be missed.
5. Time filtering uses a record timestamp when recognized and otherwise the containing file modification time. Subagent files are included as independent Claude JSONL files. Missing or unreadable sources stay at zero and carry only a reason category.

#### Execution

- Command used for the saved report: `python3 -I <script> --days 30 --format md`
- Reference time: `2026-12-09T09:11:07+00:00`
- Execution time: `2026-12-09T12:28:40.654345+00:00`
- Date range: `2026-11-09` to `2026-12-09`
