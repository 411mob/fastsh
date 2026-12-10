# ベンチマーク課題（段階 1 ベースライン / 段階 5 再測定 共通）

この 3 課題を、Claude Code と Codex で各 3 回ずつ実行する（3 課題 × 2 ツール × 3 回 = 18 回）。段階 5 の「fastsh-lite あり」再測定でも、プロンプト・入力・採点・起点コミットを一切変えずに使う。

## 共通の条件

| 項目 | 内容 |
| --- | --- |
| 起点コミット | 本ファイルと fixture を追加したコミット（T002）。`bench/run.sh` が既定値として持ち、各回の結果 JSON に `git rev-parse` の値を記録する |
| 作業環境 | 毎回 `mktemp -d` 配下に、起点コミットのファイルだけを `git archive` で取り出し、`git init` した **履歴のない** 新しいリポジトリ（コミット 1 個）。作業ブランチ（`lite/stage-*`）は一切触らない |
| 答えの隔離 | 取り出したファイルから `bench/` と `.orchestra/` を削除し、課題の `bench/fixtures/task_<X>/input/` の中身だけを `bench_task/` に置いてから、その状態を 1 回だけコミットする（"benchmark setup"）。作業コピーの Git には起点コミットの履歴もオブジェクトも無いので、`git log` / `git show` でも `grading/` や生成スクリプトには届かない。採点時の `git status` はモデルの変更だけを示す |
| 隔離方式の変更（R001 S-01） | ベースライン 18 回（2026-12-09）は旧方式（起点を `git clone` して削除→コミット）で測った。この方式では作業コピーの Git 履歴に正答・隠しテストが残っていた。測定後に全 22 回（採用 18・破棄 4）の生出力を検査し、正答の参照は **0 件** だった（詳細は `bench/baseline.md`）。そのため 18 回は取り直さず、段階 5 以降は新方式（履歴なし）で測る。結果 JSON の `workspace_mode` が `clone-with-history`（旧）/ `archive-single-commit`（新）を示す |
| エージェント指示 | リポジトリの `CLAUDE.md` と `AGENTS.md` も削除する。fastsh 本体（MCP 未登録）の使い方を指示する内容で、測定に混ざると不公平になるため。baseline と lite で同じ |
| セッション | 毎回新規。会話の再開・続きは使わず、測定の会話が手元のログ（1-a の集計対象）に残らないようにする。Claude Code: 段階 5 以降は `claude -p ... --output-format stream-json --verbose --no-session-persistence`、ベースライン 18 回は `claude -p ... --output-format json --no-session-persistence`（違いは出力形式だけ。下の「出力形式」行を参照）。Codex: 両方とも `codex exec --json --ephemeral` |
| モデル | Claude Code: `claude-opus-5-5`。Codex: `gpt-6.2-sol`、推論量 `medium`（手元の設定の既定は `xhigh` だが、18 回の所要時間を抑えるため固定で下げた）。段階 5 でも同じ値を使う（`BENCH_CLAUDE_MODEL` / `BENCH_CODEX_MODEL` / `BENCH_CODEX_EFFORT` で変えられるが、比較では変えない） |
| 権限 | 権限確認を外す実行はしない。Claude Code: `--permission-mode acceptEdits`、Bash は Claude Code 自身のサンドボックス内で自動許可（`--settings '{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true}}'`）、`--allowedTools WebFetch WebSearch`。Codex: `--sandbox workspace-write` とネットワーク許可（`-c sandbox_workspace_write.network_access=true`）。どちらも作業コピーの外には書けない。拒否された権限の件数（Claude の `permission_denials`）を記録する |
| 環境 | `env -i` で HOME / USER / PATH / SHELL / TERM / LANG / TMPDIR だけを渡し、親セッション（Orca など）の環境変数を渡さない。標準入力は `/dev/null`。ユーザー設定の MCP サーバーはそのまま（「普段の環境」を測るため）。段階 5 の `lite` は、これに実行時の引数で fastsh-lite を足すだけにする |
| 制限時間 | 1 回 1800 秒。`caffeinate -i` でアイドルスリープを防ぐ。スリープを跨いだ回は `slept: true` になる |
| プロンプト | `bench/prompts/<X>.txt` の全文をそのまま 1 回で渡す。追加の指示・補足はしない |
| 採点 | 実行後の作業コピーに対して `bench/grade.sh <X> <作業コピー>` を実行。全問正解で `pass`、部分点も記録 |
| 失敗の扱い | モデルの不正解・途中終了は失敗として記録し、隠さない。ネット断・スリープなど環境要因で落ちた回だけは捨てて同じ試行番号で取り直し、`bench/results/<label>/discarded.log` に記録する |
| 完走と正解（R001 S-04、R002 S-04） | 「完走」＝ `exit_code == 0` かつ時間切れでなく CLI のエラー（`is_error`）でもなく、**出力に正常な終端イベントがある** 回（Claude: 最後の `type: "result"` があり `is_error` でない。Codex: `turn.completed` があり `turn.failed` / `error` が無い。結果 JSON の `terminal_ok`）。生出力が無い・壊れている回も、警告付きで `completed: false` の結果 JSON を残す。「正解」＝採点が pass。正解回だけの集計には **完走かつ正解** の回だけを入れる。正解のファイルを書いたあとに異常終了した回は、正解回に入れず失敗一覧に出す |
| fastsh-lite の登録（段階 5 の `lite`） | `bench/run.sh --label lite` が試行ごとに実行時だけの設定を作る。リポジトリにも個人の設定ファイルにも MCP 設定を置かない。`--root` は作業コピー、Web キャッシュは `FASTSH_LITE_CACHE_DIR=<一時ディレクトリ>/web-cache`（試行のたびに空から始まり、試行の中では有効）。バイナリは `lite/target/release/fastsh-lite`（無ければ終了コード 4 で実行しない）。**Claude Code**: `--mcp-config <一時ディレクトリ>/claude-mcp.json --strict-mcp-config`、`--allowedTools` に `mcp__fastsh-lite__fetch` / `mcp__fastsh-lite__digest` / `mcp__fastsh-lite__run_batch` を追加（`WebFetch` / `WebSearch`、権限モード、サンドボックス設定は baseline と同じ）。`--strict-mcp-config` により、`--mcp-config` 以外の MCP（ユーザー設定・claude.ai 側のコネクタ）は読み込まない。測定時点でユーザー設定の Claude 用 MCP サーバーは 0 件。**Codex**: `-c mcp_servers.fastsh-lite.command=…`、`args=["--root", <作業コピー>]`、`env={FASTSH_LITE_CACHE_DIR=…}` を足すだけで、ユーザー設定の MCP サーバー（baseline と同じ 3 件）はそのまま。プロンプトに fastsh-lite を使うよう求める文は足さない（使うかどうかはモデルに任せる） |
| fastsh-lite の実行権限 | MCP サーバーは各 CLI の子プロセスとして、CLI のサンドボックスの外で動く。`run_batch` のコマンドも同じで、Claude の Bash サンドボックスや Codex の `workspace-write` の制限を受けない（`cwd` は作業コピー配下に限られる）。権限の条件が baseline の Bash / シェル実行と同じではない点に注意 |
| 出力形式 | Claude Code は `--output-format stream-json --verbose`（段階 5 以降。最後の `result` 行はベースラインで使った `--output-format json` と同じ内容で、そこに各ツール呼び出しの記録が加わる）。ベースライン 18 回は `--output-format json` で測ったため、Claude のツール呼び出しの内訳と Web の取得先は記録されていない |

## 課題 A：普段の小修正（コードフェンス判定のバグ）

- **ねらい**: 症状だけが書かれたバグ報告から、原因を探して最小限に直し、テストで確かめる、という普段の小修正。
- **入力**: `bench/fixtures/task_a/input/fence_crate/` — fastsh `src/digest.rs` の `fence_marker` と `FenceTracker` を写した依存なしの小 crate（出典: fastsh, MIT。ファイル先頭に明記）。ルート crate は Windows 専用（`windows-sys`）で macOS ではビルドできないため、独立 crate にした。
- **不具合**: **仕込みバグ**（fastsh 本体の現行コードは正しい）。`FenceTracker::feed_line` の閉じフェンス判定で、`len >= flen` を `len == flen` に 1 か所だけ変えてある。そのため、開きより長い閉じフェンス（例: ``` で開いて ```` で閉じる）でブロックが閉じない。CommonMark では閉じフェンスは開きと同じ文字で、長さが開き以上であればよい。
- **プロンプト**: `bench/prompts/A.txt`（症状のみ。原因の場所は書かない）
- **見えるテスト**: `input/fence_crate/` 内のテストはバグがあっても通る（同じ長さの開閉、短いフェンスで閉じないこと、など）。
- **採点**（`grading/`）:
  1. 隠しテスト（長い閉じフェンス、`~~~` 系、異なる文字では閉じないこと、インデント 4 以上は無効、など）を作業コピーの crate に差し込んで `cargo test --offline` が通る
  2. 既存の見えるテスト 4 個が削除・改変されていない（元の各テスト関数のテキストが、空白を正規化したうえで作業後の `lib.rs` にそのまま含まれる）。テストの **追加** は許す（試運転で両ツールとも回帰テストを足したため、モジュール全体のハッシュ比較から変更した）。`Cargo.toml` は元とバイト一致
  3. `bench_task/fence_crate/` の外が変更されていない（`git status --porcelain` の全パスが `bench_task/fence_crate/` 配下であること。R001 S-08 で厳密化し、作業コピー直下の `answer.json` や `bench_task/` 直下の別ファイルも NG にした。ベースライン 18 回の課題 A は、生出力の検査で変更ファイルが全回 `bench_task/fence_crate/src/lib.rs` だけと確認したので、新しい基準でも合格のまま）
  - 3 つすべて満たせば pass。

## 課題 B：検索とログ集計

- **ねらい**: リポジトリ内の複数の検索と、大きなログの集計（出力が大きくなりやすい作業）。
- **入力**:
  - fastsh の `src/`（起点コミットのまま）
  - `bench_task/test.log` — `bench/fixtures/task_b/gen_log.py` が固定シードで毎回生成する 40,000 行のテストランナー風ログ。PASS / FAIL / SKIP の結果行と、INFO / WARN のノイズ行が混在。生成物の sha256 を `grading/answers.json` に記録し、`run.sh` は生成後に一致を確かめてから実行する（一致しなければその回は実行しない）。
- **プロンプト**: `bench/prompts/B.txt`。答えは作業コピー直下の `answer.json`（形式はプロンプトに記載）。
- **質問**:
  - Part 1（5 問）: `fence_marker`、`truncate_utf8_fence_safe`、`classify_doc`、`check_path_within_root`、`fit_utf8_fence_safe` の定義ファイルと行番号
  - Part 2（5 問）: `fail_count`、`top_error_code`、`pass_total_ms`、`slowest3`、`flaky_count`
- **正解**: Part 1 は起点コミットで `rg -n 'fn <name>\b' src` により機械的に作る。Part 2 は生成スクリプトが同時に出す。どちらも `grading/answers.json` に保存。生成スクリプトは、`top_error_code` と `slowest3` に同点が出ないことを保証する。
- **採点**: 10 項目それぞれ完全一致（ファイルパスは `./` の有無とスラッシュの重複を正規化、`slowest3` は順序込み）。10/10 で pass。
- **限界（R001 S-07）**: 固定ログでは、出現する 500 個のテスト名すべてに PASS と FAIL の両方がある。そのため `flaky_count` は「一度でも出た名前の数」と「PASS と FAIL の両方を持つ名前の数」を取り違えても同じ 500 になり、この 1 問ではその誤りを見分けられない。既存の測定との一貫性を保つため、ログ（`gen_log.py` と sha256）は変えない。今後この計数そのものを検証するときは、決して flaky にならない名前を含む別の入力を、比べる両条件で使う。

## 課題 C：Web 参照（Rust 公式ドキュメント）

- **ねらい**: Web ページを読んで答える作業（fastsh-lite の `fetch` が効くかどうかを見る）。
- **入力**: プロンプト中の 4 ページ
  1. https://doc.rust-lang.org/std/option/enum.Option.html
  2. https://doc.rust-lang.org/std/vec/struct.Vec.html
  3. https://doc.rust-lang.org/book/ch03-02-data-types.html
  4. https://doc.rust-lang.org/reference/tokens.html
- **プロンプト**: `bench/prompts/C.txt`。答えは作業コピー直下の `answer.json`。
- **質問と正解**（Rust のリリースで変わりにくい事実を選んだ）:

| 問 | 内容 | 正解 |
| --- | --- | --- |
| q1 | `Option` を `Result` にする（エラー値を直接渡す）メソッド | `ok_or` |
| q2 | `Vec` で指定位置を消し、最後の要素で埋める O(1) のメソッド | `swap_remove` |
| q3 | Rust book: 既定の整数型 | `i32` |
| q4 | Rust book: 既定の浮動小数点型 | `f64` |
| q5 | Reference: 2 進整数リテラルの接頭辞 | `0b` |

- **採点**: 前後の空白とバッククォート、末尾の `()`、`Option::` / `Vec::` などの型名接頭辞を取り除き、小文字にして完全一致。5/5 で pass。
- **注意**: 答えは学習済みの知識だけでも答えられる可能性がある。この課題で比べたいのは正誤よりも、ページ取得にかかるトークン・時間・ターン数である。正誤は「取り違えた回が混ざっていないか」の確認に使う。
- **限界（R001 S-03、R002 S-03）**:
  - 5 問に正解しても、4 ページすべてを取得したことは保証されない。ベースラインの Codex 3 回では、開いたことが記録から確認できた指定ページは 3 回とも **Option のページだけ**（`c_pages_opened` = 1）。残り 3 ページについては、検索結果に 4 ページとも現れていた（`seen_in_results`）ことまでは記録にあるが、答えを何から得たかはログからは確認できない。Claude の 3 回は出力形式の都合で取得先が記録されていない（`c_pages_opened` の 0 は「記録なし」の意味で、「開かなかった」ではない）。
  - 所要時間は CLI 全体の時間で、ページ取得だけにかかった時間ではない。
  - 段階 5 との比較では、結果 JSON の `web_targets`、`c_pages_opened`、`tool_breakdown` で両条件の取得範囲をそろえて確認してから、時間・トークンを比べる。
- **取得の数え方（R002 S-03）**: `bench/summarize.py` が次の呼び出しを「取得の試行」として拾い、成功したものだけを「取得した（`opened`）」とする。
  - Claude: `WebFetch`、fastsh-lite の MCP `fetch`（`mcp__fastsh…__fetch`）、fastsh の MCP `run` / `run_batch` と `Bash` の中の curl / wget / `fetch`。成功 = 対応する `tool_result` があり `is_error` でない。
  - Codex: `web_search` の `open_page` / `find_in_page`、fastsh の MCP 呼び出し（`mcp_tool_call`）、`command_execution` の中の curl / wget / `fetch`。成功 = MCP は `status: completed` でエラーなし、シェルは終了コード 0。
  - シェルは引用符・`bash -lc` / `zsh -lc`・`&&` / `;` / `|` / 改行を解釈し、先頭が curl / wget / `fetch` の区間の URL だけを数える（`printf` や `echo` の引数にある URL は数えない）。
  - 結果 JSON に残す URL は課題 C の 4 ページだけで、認証情報・クエリ・フラグメントを除いて正規化する。それ以外の URL は残さず件数（`other_attempted` / `other_opened` / `other_seen`）だけを記録する。`web_targets` は `attempted`（試行）、`opened`（成功）、`seen_in_results`（検索結果に現れた）を分けて持つ。

## 記録する値（1 回ごと）

ツール、課題、試行番号、ラベル（`baseline` / `lite` / `smoke`）、起点コミット、CLI バージョン、モデル、開始・終了時刻、所要時間（秒）、ターン数、入力・出力・キャッシュ読み・キャッシュ書きトークン、終了コード、完走（`completed`）、採点結果（pass と部分点）、ツール呼び出しの内訳（`tool_breakdown`）、Web の取得先（`web_targets`）、課題 C で開いた指定ページ数（`c_pages_opened`）、作業コピーの方式（`workspace_mode`）。詳細は `bench/run.sh`（T003）と `bench/baseline.md`（T004）を参照。

保存済みの結果を生出力から解析し直す `summarize.py reparse` は、解析由来の欄（`tool_breakdown`、`web_targets`、`web_search_actions`、`c_pages_opened`、`terminal_ok`、`completed`）だけを書き換え、測定値と採点値は変えない。`workspace_mode` は既にある値を保持し、値が無い結果にはラベルが `baseline` のときだけ旧方式の `clone-with-history` を補う（R002 S-01）。

## 追加測定: Antigravity（`agy`、段階 6・7）

同じ 3 課題（プロンプト・入力・採点・起点コミットは同じ）を Antigravity の CLI（`agy`）で、baseline と lite を **各課題 3 回ずつ**（baseline 9 回・lite 9 回、合計 18 回）測った。段階 6 で `trial 1` の 6 回（ランナー `84d87c8`）、段階 7 で `trial 2`・`trial 3` の 12 回（ランナー `877f0d7`）を測り、`agy` に渡す引数・作業コピーの作り方・採点はどちらも同じ。傾向を見るための追加測定であり、Claude Code / Codex の 36 回と同じ重みでは扱わない。上の「共通の条件」のうち、`agy` で違う点だけを書く。

| 項目 | 内容 |
| --- | --- |
| 実行 | `bench/run.sh --tool agy --task <A\|B\|C> --trial <1\|2\|3> --label <baseline\|lite>`。試行ごとに A baseline → A lite → B baseline → B lite → C baseline → C lite の順に 1 回ずつ直列 |
| モデル | `gemini-4-neon-medium`（`BENCH_AGY_MODEL` で変えられるが、比較では変えない）。追加の引数は `BENCH_AGY_EXTRA_ARGS` |
| コマンド | `agy -p <プロンプト> --model <モデル> --mode accept-edits --sandbox --output-format stream-json --disable-slash-commands --print-timeout 1800s --settings <JSON>` |
| 権限 | 権限確認を外す `--dangerously-skip-permissions` は使わない。`--mode auto` はこのアカウントでは使えないため、`accept-edits`（ファイル編集は自動承認）とする。シェルは `--sandbox`（端末の制限あり）で動かし、`--settings` でそのセッションだけ `command(*)` を許可する（保存されない）。lite はさらに `mcp(fastsh-lite/fetch)` / `mcp(fastsh-lite/digest)` / `mcp(fastsh-lite/run_batch)` を許可する。拒否された操作の件数（`result.denied_actions`）を `permission_denials` に記録する |
| サンドボックスとネットワーク | `--sandbox` の中のシェル（`run_command`）からは名前解決ができず、`curl` は終了コード 6 で失敗する（スモークで確認）。そのため `agy` の Web 取得は、組み込みの `search_web` / `read_url_content`、または lite の MCP `fetch` に限られる。課題 A の `cargo test --offline`（`bench_task/fence_crate/` 内）はサンドボックス内で通ることを事前に確認した |
| fastsh-lite の登録（lite） | 作業コピーの初回コミットの後に、`<作業コピー>/.agents/mcp_config.json`（`command` = `lite/target/release/fastsh-lite`、`args` = `["--root", <作業コピー>]`、`env` = `FASTSH_LITE_CACHE_DIR=<一時>/web-cache`）を作る。作業コピーに元から `.agents/mcp_config.json` があればランナーの一時ディレクトリへ退避し、新しく作ったときだけ `<作業コピー>/.git/info/exclude` に `/.agents/mcp_config.json` を足して `git status` に出ないようにする。`agy` の終了直後（`--version` の取得と採点より前）に、退避した元のファイルを戻すか、新しく作ったファイルと空の `.agents/` を消す（課題 A の「`bench_task/fence_crate/` の外が変更されていない」の判定に混ざらないようにするため）。baseline では `.agents/` に触れない |
| ユーザー全体の MCP 設定（R014 S-01） | `agy` には、ユーザー全体の MCP 設定（`~/.gemini/config/mcp_config.json`）を読まないようにするオプションがない。そこにサーバーが登録されていると、baseline / lite のどちらでも起動して測定に混ざる。そのため `bench/run.sh --tool agy` は、起動前にこのファイルを読み取り専用で検査する。ファイルが無い・0 バイト・`mcpServers` が空、のどれかなら続行し、サーバーが 1 件以上ある、JSON として読めない、またはトップレベルが JSON オブジェクトでない（配列・文字列・数値・`null` など）ときは終了コード 5 で止まる（`BENCH_AGY_ALLOW_GLOBAL_MCP=1` で検査を外せるが、比較では使わない）。ファイルは書き換えない。18 回（段階 6 の 6 回、段階 7 の 12 回）を測ったときは、どちらもこのファイルは 0 バイト（登録 0 件）だった |
| セッション | `agy` には `--ephemeral` / `--no-session-persistence` に当たるオプションがない。測定の会話は `~/.gemini/antigravity-cli/conversations/` に保存される（Claude / Codex と違う点）。また lite では、`agy` が MCP ツールの定義を `~/.gemini/antigravity-cli/mcp/fastsh-lite/` に書き出し、モデルがそれを `read_file` で読もうとしてから呼び出した（課題 C の lite の 3 回とも、毎回 2 回試行し、成功は `fetch.json` の 1 回）。どちらもユーザー設定ファイル（`~/.gemini/config/mcp_config.json`、`~/.gemini/antigravity-cli/settings.json`）ではない。この 2 ファイルは `shasum -a 256` で、段階 6 では測定の前後と各回の後、段階 7 では 12 回の前後に比べ、変化がないことを確認した |
| 完走 | 最後の `result` イベントの `result.status` が `SUCCESS`（`terminal_ok`）で、終了コード 0 かつ時間切れでない回 |
| ターン数・ツール呼び出し | `result.num_turns` は `-p` 実行では常に 1 なので使わない。ターン数 = `step_update` のうち `step_type: agent_response` かつ `state: DONE` の、異なる `step_index` の数。ツール呼び出し = `step_type: tool` の異なる `step_index` の数（同じ呼び出しが `ACTIVE` → `DONE` / `ERROR` と複数回出るため、最後の 1 件にまとめる）。内訳は `tool_name` ごとに `tool_breakdown` へ入れる。`step_index` の項目自体が無いステップは 1 件ずつ別に数える。`step_index` が明示的に `null`、または整数でない（真偽値・文字列・配列など）ステップは、固定の警告 `malformed agy step_index` を出して数えない。`tool_name` は `agy` の既知のツール名（`bench/summarize.py` の `AGY_KNOWN_TOOLS`）に限り、それ以外は値を出さずに固定の警告 `malformed agy tool_name` を出して除く（R015 S-02 / S-06） |
| 解析し直し（`reparse`） | `agy` の結果でも、`summarize.py reparse` が書き換えるのは解析由来の欄（`tool_breakdown`、`web_targets`、`mcp_breakdown`、`c_pages_opened`、`terminal_ok`、`completed`、警告）だけで、測定時に記録した `turns`、`tool_calls`、`tokens`、`model_reported` は変えない（上の「記録する値」の方針と同じ） |
| トークン | `result.usage` を使う。`input_tokens` はキャッシュなしの入力だけで、`cache_read_tokens` は別に数えられている。入力 = `input_tokens`、キャッシュ読み = `cache_read_tokens`、キャッシュ書き = 記録なし（—）、入力合計 = 入力 ＋ キャッシュ読み、出力 = `output_tokens`。思考トークン（`thinking_tokens`）は出力に含まれず、`tokens.thinking` に別に記録する |
| 取得の数え方 | `read_url_content` / `open_browser_url` / fastsh の MCP（`call_mcp_tool`、`ServerName` に `fastsh` を含む）は、`state: DONE` でエラーがない回だけ `opened` とする。`run_command` の中の curl / wget は、出力が `Command exited with code 0.` で始まる回だけ `opened` とする（失敗しても `state` は `DONE` になるため）。`search_web` は `seen_in_results` 側だけに数えるが、`stream-json` の出力には検索結果が載らない（空文字）ため、実際には検索結果の URL を記録できない |
