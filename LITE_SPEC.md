# fastsh-lite（macOS 用・小さい版）仕様

## 何を作るか
fastsh（MIT ライセンス）から、Mac でも効果が見込める機能だけを取り出した、小さな MCP サーバー。

- 言語は Rust。fastsh を fork したリポジトリの中に、別のクレート `lite/` として作る。
- fastsh の `src/web.rs`、`src/digest.rs`、`src/output.rs` をできるだけそのまま使う。この3つには Windows 専用のコードがない。ただし fastsh 内部の次のモジュールを参照しているので、必要な関数だけを小さく持ってくるか、置き換える。
  - `shell`（`check_path_within_root` など）
  - `atomic_fs`
  - `builtins_code`
- 流用したファイルの先頭に、出典（fastsh、MIT）を書く。LICENSE も残す。

## MCP ツール（3つだけ）
| ツール | 中身 |
| --- | --- |
| `fetch` | URL を取得し、行番号付きの構造マップ（`L...`）を返す。1時間キャッシュする。`query` / `section` / `find` / `lines`（A-B）で、必要な部分だけを返す。SSRF ガード（社内ネットワークやクラウドのメタデータ用 IP への接続を防ぐ仕組み）と、サイズの上限は fastsh と同じにする |
| `digest` | ローカルの長いファイル（ビルドログ、テスト出力など）に同じ要約をかけ、`find` / `lines` で部分取得できるようにする。読めるのは `--root` の中だけ |
| `run_batch` | 互いに関係のないコマンドを、`/bin/zsh -c` で並列に実行し、結果をまとめて返す。全体の上限は 8,800 バイトで、超えた分は一時ファイルに書き出してパスを返す。コマンドごとのタイムアウトを設け、時間切れにはプロセスグループごと停止する |

## 作らないもの
- fastsh の内蔵コマンド（`rg`、`awk`、`jq` など50個以上）
- 独自のシェル処理（deno_task_shell）
- ファイル監視のキャッシュ
- ダッシュボード画面（UI）
- 利用状況の記録（metrics）
- `install` / `hook` コマンド（AI ツールの設定ファイルを書き換える機能）

AI ツールへの登録手順は `lite/README.md` に書く。測定では、リポジトリ内の設定か実行時の指定だけで登録し、ユーザー全体の設定は変えない。

## 守ること
- テレメトリ（利用状況の自動送信）は入れない。外部への通信は `fetch` のときだけにする。
- キャッシュは `~/Library/Caches/fastsh-lite/`、一時ファイルは `std::env::temp_dir()` に置く。
- `cargo build --release --locked`、`cargo test --locked`、`cargo clippy --all-targets -- -D warnings` がすべて通ること。
- 新しい依存クレートを足すときは、理由を書く。
- 実際の `~/.claude.json` などの設定ファイルには触らない。push、PR、マージは ORCA_WORKFLOW.md の「git の運用」に従い、AI が自分で進める。

## 完成の条件
- 上の3つのビルドとテストのコマンドがすべて通る
- Claude Code、Codex、Antigravity（agy）の3つで、MCP として登録して呼び出せる（登録手順は `lite/README.md` に書く）
- 「作る前の測定」と同じ課題を、fastsh-lite ありで測り直した結果が `bench/results.md` にある
