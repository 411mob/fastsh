# ベンチマーク課題（段階 1 ベースライン / 段階 5 再測定 共通）

この 3 課題を、Claude Code と Codex で各 3 回ずつ実行する（3 課題 × 2 ツール × 3 回 = 18 回）。段階 5 の「fastsh-lite あり」再測定でも、プロンプト・入力・採点・起点コミットを一切変えずに使う。

## 共通の条件

| 項目 | 内容 |
| --- | --- |
| 起点コミット | 本ファイルと fixture を追加したコミット（T002）。`bench/run.sh` が既定値として持ち、各回の結果 JSON に `git rev-parse` の値を記録する |
| 作業環境 | 毎回 `mktemp -d` 配下に起点コミットを `git clone` し直したクリーンなコピー。作業ブランチ（`lite/stage-*`）は一切触らない |
| 答えの隔離 | コピーから `bench/` と `.orchestra/` を削除し、課題の `bench/fixtures/task_<X>/input/` の中身だけを `bench_task/` に置く。`grading/` と生成スクリプトはモデルに見えない。準備した状態を作業コピー内で 1 回コミットし（"benchmark setup"）、採点時の `git status` がモデルの変更だけを示すようにする |
| エージェント指示 | リポジトリの `CLAUDE.md` と `AGENTS.md` も削除する。fastsh 本体（MCP 未登録）の使い方を指示する内容で、測定に混ざると不公平になるため。baseline と lite で同じ |
| セッション | 毎回新規（Claude Code: `claude -p ... --output-format json --no-session-persistence`、Codex: `codex exec --json --ephemeral`）。会話の再開・続きは使わず、測定の会話が手元のログ（1-a の集計対象）に残らないようにする |
| モデル | Claude Code: `claude-opus-5-5`。Codex: `gpt-6.2-sol`、推論量 `medium`（手元の設定の既定は `xhigh` だが、18 回の所要時間を抑えるため固定で下げた）。段階 5 でも同じ値を使う（`BENCH_CLAUDE_MODEL` / `BENCH_CODEX_MODEL` / `BENCH_CODEX_EFFORT` で変えられるが、比較では変えない） |
| 権限 | 権限確認を外す実行はしない。Claude Code: `--permission-mode acceptEdits`、Bash は Claude Code 自身のサンドボックス内で自動許可（`--settings '{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true}}'`）、`--allowedTools WebFetch WebSearch`。Codex: `--sandbox workspace-write` とネットワーク許可（`-c sandbox_workspace_write.network_access=true`）。どちらも作業コピーの外には書けない。拒否された権限の件数（Claude の `permission_denials`）を記録する |
| 環境 | `env -i` で HOME / USER / PATH / SHELL / TERM / LANG / TMPDIR だけを渡し、親セッション（Orca など）の環境変数を渡さない。標準入力は `/dev/null`。ユーザー設定の MCP サーバーはそのまま（「普段の環境」を測るため）。段階 5 の `lite` は、これに実行時の引数で fastsh-lite を足すだけにする |
| 制限時間 | 1 回 1800 秒。`caffeinate -i` でアイドルスリープを防ぐ。スリープを跨いだ回は `slept: true` になる |
| プロンプト | `bench/prompts/<X>.txt` の全文をそのまま 1 回で渡す。追加の指示・補足はしない |
| 採点 | 実行後の作業コピーに対して `bench/grade.sh <X> <作業コピー>` を実行。全問正解で `pass`、部分点も記録 |
| 失敗の扱い | モデルの不正解・途中終了は失敗として記録し、隠さない。ネット断・スリープなど環境要因で落ちた回だけは捨てて同じ試行番号で取り直し、`bench/results/<label>/discarded.log` に記録する |

## 課題 A：普段の小修正（コードフェンス判定のバグ）

- **ねらい**: 症状だけが書かれたバグ報告から、原因を探して最小限に直し、テストで確かめる、という普段の小修正。
- **入力**: `bench/fixtures/task_a/input/fence_crate/` — fastsh `src/digest.rs` の `fence_marker` と `FenceTracker` を写した依存なしの小 crate（出典: fastsh, MIT。ファイル先頭に明記）。ルート crate は Windows 専用（`windows-sys`）で macOS ではビルドできないため、独立 crate にした。
- **不具合**: **仕込みバグ**（fastsh 本体の現行コードは正しい）。`FenceTracker::feed_line` の閉じフェンス判定で、`len >= flen` を `len == flen` に 1 か所だけ変えてある。そのため、開きより長い閉じフェンス（例: ``` で開いて ```` で閉じる）でブロックが閉じない。CommonMark では閉じフェンスは開きと同じ文字で、長さが開き以上であればよい。
- **プロンプト**: `bench/prompts/A.txt`（症状のみ。原因の場所は書かない）
- **見えるテスト**: `input/fence_crate/` 内のテストはバグがあっても通る（同じ長さの開閉、短いフェンスで閉じないこと、など）。
- **採点**（`grading/`）:
  1. 隠しテスト（長い閉じフェンス、`~~~` 系、異なる文字では閉じないこと、インデント 4 以上は無効、など）を作業コピーの crate に差し込んで `cargo test --offline` が通る
  2. 既存の見えるテスト 4 個が削除・改変されていない（元の各テスト関数のテキストが、空白を正規化したうえで作業後の `lib.rs` にそのまま含まれる）。テストの **追加** は許す（試運転で両ツールとも回帰テストを足したため、モジュール全体のハッシュ比較から変更した）。`Cargo.toml` は元とバイト一致
  3. `bench_task/fence_crate/` の外が変更されていない（`git status --porcelain` で確認。`bench_task/` 自体はコピー時に追加されたものとして除外）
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

## 記録する値（1 回ごと）

ツール、課題、試行番号、ラベル（`baseline` / `lite` / `smoke`）、起点コミット、CLI バージョン、モデル、開始・終了時刻、所要時間（秒）、ターン数、入力・出力・キャッシュ読み・キャッシュ書きトークン、終了コード、採点結果（pass と部分点）。詳細は `bench/run.sh`（T003）と `bench/baseline.md`（T004）を参照。
