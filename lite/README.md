# fastsh-lite

macOS 向けの小さな MCP サーバーです。[fastsh](../README.md)（MIT）から、Mac でも効果が見込める 3 つの機能だけを取り出しました。

| ツール | 役割 |
| --- | --- |
| `fetch` | Web ページを取得し、行番号付きの構造マップ（`L...`）に要約して返す。1 時間キャッシュし、`query` / `section` / `find` / `lines` で必要な部分だけを取り直せる |
| `digest` | `--root` 配下のローカルの長いファイル（ビルドログ、テスト出力など）に同じ要約をかけ、`find` / `lines` で部分取得する |
| `run_batch` | 互いに関係のないシェルコマンドを `/bin/zsh -c` で最大 4 並列に実行し、結果を 1 つの応答（上限 8,800 B）にまとめる |

fastsh 本体にある内蔵コマンド（`rg` / `jq` など）、独自シェル、ファイル監視キャッシュ、ダッシュボード、利用状況の記録、AI ツールの設定を書き換える `install` / `hook` は含みません。テレメトリはなく、外部への通信は `fetch` を呼んだときだけです。

流用したファイルの先頭に出典（fastsh、MIT）を書いています。ライセンスは [`LICENSE`](LICENSE) を参照してください。

## ビルド

Rust のツールチェーンはリポジトリ直下の `rust-toolchain.toml`（`1.100.1`）で固定しています。

```sh
cd <path-to-repo>/lite
cargo build --release --locked
# できあがるバイナリ
ls target/release/fastsh-lite
```

開発時の確認コマンド（すべて `lite/` で実行）:

```sh
cargo test --locked
cargo clippy --all-targets -- -D warnings
cargo +1.100.1 fmt --check
```

## 起動と設定

`fastsh-lite` は標準入出力（stdio）で MCP を話すサーバーです。人が直接起動するものではなく、AI ツールに登録して子プロセスとして起動させます。

```sh
fastsh-lite [--root <dir>]
```

| 項目 | 指定方法 | 既定値 | 内容 |
| --- | --- | --- | --- |
| ルート | `--root <dir>`、なければ環境変数 `FASTSH_ROOT` | 起動時のカレントディレクトリ | `digest` が読めるファイルと、`run_batch` の `cwd` に指定できる場所の範囲。起動時に実在するディレクトリへ正規化する。空文字列はエラー（終了コード 2） |
| Web キャッシュ | 環境変数 `FASTSH_LITE_CACHE_DIR` | `~/Library/Caches/fastsh-lite/web`（`HOME` が無ければ一時ディレクトリ配下） | `fetch` のディスクキャッシュ。24 時間より古いもの、または合計 64 MiB を超えた分は自動で消す |
| 出力上限 | 環境変数 `FASTSH_MAX_OUTPUT_BYTES` | `fetch` / `digest`: 16,384 B、`run_batch`: 8,800 B | 1 回の応答のバイト数の上限。`run_batch` は 8,800 B より大きくはできない（`0` や大きな値も 8,800 B 扱い） |
| 一時ファイル | — | `std::env::temp_dir()`（macOS では `$TMPDIR`） | `run_batch` の上限を超えた出力の全文。6 時間より古いもの、または 256 個を超えた分は自動で消す |

## ツールの仕様

引数はすべて JSON（MCP の `tools/call`）で渡します。必須でない引数は省略できます。

### `fetch`

| 引数 | 型 | 内容 |
| --- | --- | --- |
| `url` | string（必須） | 取得する URL（http / https） |
| `query` | string | 語で関連する部分を探して返す |
| `section` | string | 見出しを指定して、その節だけを返す |
| `find` | string | 文字列・正規表現に一致する行の周辺を返す |
| `lines` | string | `A-B` 形式（1 始まり、`A <= B`）で行範囲を返す |
| `fresh` | bool | `true` でキャッシュを使わずに取り直す |
| `max_chars` | integer | 本文の文字数上限（既定 24,000）。超えるページは構造マップに要約する |

- 最初の呼び出しで構造マップ（見出しと行番号）を受け取り、2 回目以降に `section` や `lines` で必要な部分だけを読む、という使い方を想定しています。2 回目以降は 1 時間のキャッシュから返します。
- **SSRF ガード**: プライベートアドレス、リンクローカル（クラウドのメタデータ `169.254.169.254` を含む）などへの接続を拒否します。リダイレクト先も検査します。最初の URL に直接ループバック（`localhost`）を指定した場合だけ許可します。
- **上限**: 接続 3 秒・全体 8 秒でタイムアウト。テキスト本文は 2 MiB まで読みます。

### `digest`

| 引数 | 型 | 内容 |
| --- | --- | --- |
| `path` | string（必須） | ルートからの相対パス、またはルート配下の絶対パス |
| `find` | string | 一致する行の周辺を返す |
| `lines` | string | `A-B` 形式で行範囲を返す |
| `max_chars` | integer | 文字数上限（既定 24,000）。超えると構造マップに要約する |

- ルートの外を指すパス（`..` やシンボリックリンクでの脱出を含む）は `[blocked by --root: path escapes allowed root]` で拒否します。
- 8 MiB を超えるファイル、通常ファイル以外（FIFO など）は読みません。

### `run_batch`

| 引数 | 型 | 内容 |
| --- | --- | --- |
| `cmds` | string の配列（必須） | 実行するコマンド。各要素を `/bin/zsh -c` に 1 つずつ渡す。空の配列や空文字列の要素はエラー |
| `cwd` | string | 実行ディレクトリ。ルートからの相対パス、またはルート配下の絶対パス（既定はルート） |
| `timeout_ms` | integer | コマンドごとの制限時間（既定 30,000 ms、`0` はエラー） |
| `max_output_bytes` | integer | 応答の上限（既定・最大とも 8,800 B） |

- コマンドは最大 4 個まで同時に動きます（サーバー全体で 4）。標準入力は `/dev/null` です。
- 各コマンドは自分のプロセスグループで動き、時間切れになるとグループごと `SIGTERM`、約 100 ms 後に `SIGKILL` で止め、終了コード `124` を返します。
- 応答には、コマンドごとの見出し・終了コード・出力を並べます。上限を超えた場合は、出力の先頭と末尾だけを残し、全文を一時ファイルに書いてそのパスを示します。コードフェンスが途中で切れないように閉じます。
- **注意**: `run_batch` はサンドボックスではありません。`cwd` はルート配下に限りますが、コマンド自体はサーバーを起動したユーザーの権限でそのまま動き、ルートの外も読み書きできます。AI ツール側のサンドボックス（例: Claude Code の Bash サンドボックス、Codex の `workspace-write`）の対象にもなりません。信頼できる作業ディレクトリでだけ使ってください。

## AI ツールへの登録

どの例でも `<path-to-repo>` はこのリポジトリを置いた場所、`<project-dir>` は AI に作業させるディレクトリに置き換えてください。サーバー名は `fastsh-lite` にしています。名前を変えるとツール名も変わります。

ユーザー全体の設定を変えずに試すには、Claude Code と Codex では「実行時の指定」、Antigravity では「ワークスペース単位の設定」を使ってください。常用するときだけ、恒久的な登録を使います。

### Claude Code

**実行時の指定（設定ファイルを変えない）**: MCP 設定を JSON ファイルに書き、`--mcp-config` で渡します。

```json
{
  "mcpServers": {
    "fastsh-lite": {
      "type": "stdio",
      "command": "<path-to-repo>/lite/target/release/fastsh-lite",
      "args": ["--root", "<project-dir>"]
    }
  }
}
```

```sh
claude --mcp-config /path/to/fastsh-lite-mcp.json
# 非対話モードで、確認なしにツールを使わせる例
claude -p "..." --mcp-config /path/to/fastsh-lite-mcp.json \
  --allowedTools mcp__fastsh-lite__fetch mcp__fastsh-lite__digest mcp__fastsh-lite__run_batch
```

- ツール名は `mcp__fastsh-lite__fetch`、`mcp__fastsh-lite__digest`、`mcp__fastsh-lite__run_batch` です。
- `--strict-mcp-config` を足すと、`--mcp-config` で渡したサーバー以外（ユーザー設定・プロジェクト設定の MCP）を読み込みません。
- 起動中の確認は対話モードの `/mcp` で行えます。

**プロジェクト単位の登録**: `<project-dir>/.mcp.json` に上と同じ内容を置くと、そのディレクトリで起動した Claude Code が読み込みます（初回に利用の承認を求められます）。この場合 `--root` は省略してもかまいません（カレントディレクトリがルートになります）。

**ユーザー全体の登録**（`~/.claude.json` を書き換えます）:

```sh
claude mcp add --scope user fastsh-lite -- <path-to-repo>/lite/target/release/fastsh-lite
claude mcp remove --scope user fastsh-lite   # 取り消し
```

### Codex CLI

**実行時の指定（設定ファイルを変えない）**: `-c` で `mcp_servers` を渡します。値は TOML として解釈されるので、文字列は `"` で囲みます。

```sh
codex -c 'mcp_servers.fastsh-lite.command="<path-to-repo>/lite/target/release/fastsh-lite"' \
      -c 'mcp_servers.fastsh-lite.args=["--root", "<project-dir>"]'
# 非対話モード
codex exec -c 'mcp_servers.fastsh-lite.command="..."' -c 'mcp_servers.fastsh-lite.args=["--root", "..."]' "..."
```

- 環境変数を渡すときは `-c 'mcp_servers.fastsh-lite.env={FASTSH_LITE_CACHE_DIR="/path/to/cache"}'` のように書きます。
- 呼び出しは `--json` の出力で `type: "mcp_tool_call"`、`server: "fastsh-lite"`、`tool: "fetch"` などとして記録されます。
- 起動中の確認は対話モードの `/mcp` で行えます。

**ユーザー全体の登録**（`~/.codex/config.toml` を書き換えます）:

```toml
[mcp_servers.fastsh-lite]
command = "<path-to-repo>/lite/target/release/fastsh-lite"
args = ["--root", "<project-dir>"]
```

または `codex mcp add fastsh-lite -- <path-to-repo>/lite/target/release/fastsh-lite --root <project-dir>`。取り消しは `codex mcp remove fastsh-lite` です。

### Antigravity（`agy`）

**ワークスペース単位の設定（推奨）**: プロジェクトのディレクトリに `.agents/mcp_config.json` を置くと、そのディレクトリで起動した `agy` だけが読み込みます。ユーザー全体の設定は変わりません。

```json
{
  "mcpServers": {
    "fastsh-lite": {
      "command": "<path-to-repo>/lite/target/release/fastsh-lite",
      "args": ["--root", "<project-dir>"]
    }
  }
}
```

非対話モード（`agy -p`）では、MCP ツールの利用許可を確認できないため、そのままでは呼び出しが自動で拒否されます。`--settings` で、そのセッションだけの許可を渡してください（`--settings` の内容は保存されません）。

```sh
cd <project-dir>
agy -p "..." --settings '{"permissions":{"allow":["mcp(fastsh-lite/fetch)","mcp(fastsh-lite/digest)","mcp(fastsh-lite/run_batch)"]}}'
```

- 呼び出しは `--output-format stream-json` の出力で、`tool_name: "call_mcp_tool"`、`ServerName: "fastsh-lite"`、`ToolName: "digest"` などとして記録されます。

**ユーザー全体の登録（任意）**（`~/.gemini/config/mcp_config.json` を書き換えます）: すべてのワークスペースで使いたい場合だけ行います。

```sh
agy mcp add fastsh-lite -- <path-to-repo>/lite/target/release/fastsh-lite --root <project-dir>
agy mcp list                  # 登録の確認
agy mcp remove fastsh-lite    # 取り消し
```

`agy mcp add` は `~/.gemini/config/mcp_config.json` に上と同じ形の内容を書きます。`--root` に特定のディレクトリを書くと、どのプロジェクトで開いても `digest` と `run_batch` はそのディレクトリに限られます。プロジェクトごとに範囲を変えたい場合は、ワークスペース単位の設定を使うか、`--root` を外して起動時のカレントディレクトリをルートにしてください。

## 実機での確認範囲

2026-12-10 時点で、各ツールについて実際に確認したのは次の範囲です。どれもユーザー全体の設定は変えずに確認しました。

| ツール | 確認した登録方法 | 確認した内容 | 結果 |
| --- | --- | --- | --- |
| Claude Code 2.1.340 | 実行時の指定（`--mcp-config` ＋ `--strict-mcp-config`） | 段階 5 の再測定 9 回。`fetch` と `run_batch` の呼び出し | 呼び出し成功（課題 C で `fetch` を 3 回とも使用）。`digest` は測定中に呼ばれていない。プロジェクト単位（`.mcp.json`）とユーザー全体の登録は未確認 |
| Codex CLI 0.175.0 | 実行時の指定（`-c mcp_servers.fastsh-lite.*`） | `codex mcp list` への表示と、依頼文でツールを指定した `codex exec` | `fetch` と `run_batch` の呼び出し成功。再測定 9 回では自分から呼ぶことはなかった。`digest` の呼び出しとユーザー全体の登録は未確認 |
| Antigravity `agy` 1.5.27 | ワークスペース単位の設定（作業コピーの `.agents/mcp_config.json` だけ） | `agy -p` で `digest` を 1 回呼ぶ。段階 6・7 の測定 18 回（baseline 9 回・lite 9 回、各課題 3 回。`--mode accept-edits --sandbox`、`--settings` で 3 ツールを許可） | 許可なしでは `mcp(fastsh-lite/digest)` が自動拒否（設定自体は読み込まれ、呼び出しまで進んだ）。`--settings` で許可すると `digest` と `fetch` の呼び出しが成功した。測定では課題 C の lite 3 回で `fetch` を計 13 回（4・4・5 回）使い、3 回とも指定の 4 ページすべてを取得した（18 回とも完走・正解）。課題 A / B の lite 6 回では自分から呼ばなかった。`agy` は MCP ツールの定義を `~/.gemini/antigravity-cli/mcp/fastsh-lite/` に書き出す。ユーザー設定ファイル（`~/.gemini/config/mcp_config.json`、`~/.gemini/antigravity-cli/settings.json`）は前後で変化なし。`run_batch` の呼び出しと `agy mcp add` による全体登録は未確認 |

## 測定での使い方

`bench/run.sh --label lite` は、上の「実行時の指定」だけで fastsh-lite を登録します。試行ごとに一時ディレクトリへ MCP 設定（Claude）、`-c` 引数（Codex）、または作業コピーの `.agents/mcp_config.json`（Antigravity。元のファイルは退避し、`agy` の終了直後に元へ戻すか削除。ユーザー全体の MCP 設定にサーバーがあると起動前に止まる）を作り、`--root` に作業コピー、`FASTSH_LITE_CACHE_DIR` に試行専用のキャッシュを指定します。ユーザー全体の設定には触れません。結果は [`bench/results.md`](../bench/results.md) にあります。
