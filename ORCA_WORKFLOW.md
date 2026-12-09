# fastsh-lite：作る前の測定から実装まで（Orca 版）

仕様は [LITE_SPEC.md](LITE_SPEC.md) を見てください。

## 体制
```
neon  …… Antigravity（Neon）            最上位の司令役：計画、判断、人への報告
 ├─ opus …… Claude Code（Opus 5.5）      右腕：設計、タスクの細かい指示、文書、結果の解釈、マージ
 │   └─ luna ×N …… Codex（gpt-6-luna）   手足：コードを書く・コマンドを実行する、だけ
 └─ sol  …… Codex（gpt-6.2-sol）         左腕：レビューと検証（リポジトリは変更しない）
     └─ luna ×N …… Codex（gpt-6-luna）   手足：sol に頼まれたテストや再現の実行
```
neon が頭、opus と sol が両腕、luna が手足です。

### luna の仕事の範囲（手足に徹する）
- **やる**：指示どおりにコードとテストを書く、コマンドを実行する、ビルド・テスト・測定を回す、出た結果をそのまま報告する、指示されたコミットと push
- **やらない**：設計や方針を決めること、判断基準を決めること、結果を解釈して結論を書くこと、説明文書（`*.md` の本文）を書くこと
- そのため、opus と sol は luna に渡す指示を、**迷わずに手を動かせる細かさ**で書きます。ファイル名、関数の形、入出力の例、完了条件のコマンドまで書きます。文書や結果の解釈は opus（または sol）が自分で書きます。

### luna の並列実行
- opus も sol も、luna を**同時に最大3つ**まで動かしてよいです（利用枠と速度のバランスのため）。
- 並列にする luna は、**触るファイルが重ならない**ように分けます。
- 並列の luna は、それぞれ `--worktree new-child` で自分用のブランチ（`lite/stage-N-T00X`）を持ち、そこにコミットして push します。それを段階のブランチ（`lite/stage-N`）にマージするのは opus です（マージはコードを書く作業ではありません）。
- **時間を測る測定は並列にしません。** 同時に動かすと、お互いの負荷で数字が狂うからです。測定の実行は1つずつ順番に行います。
- sol の下の luna は、テストや再現用のコマンドを実行するだけです。リポジトリへのコミットや push はしません。使い捨てのコードを書く場合は、一時ディレクトリに置きます。

### 効率と使用量の方針
luna（gpt-6-luna）の使用量はわずかです。一方、neon、opus、sol と、測定で動かす Claude や Codex の本体は使用量が大きくなります。なので、**手を動かす作業は luna に寄せて並列で速くし、頭を使う役の使用量は増やさない**ようにします。
- **luna に寄せる**：ビルド、テスト、clippy、測定の実行、ファイルの検索や件数の確認、ログの抽出、diff の要約づくりなど、手を動かす作業はすべて luna に任せます。
- **opus と sol は読む量を絞る**：
  - リポジトリ全体やログ全文を読みません。`git diff --stat` と、変更のあった部分だけを読みます。
  - 長い出力は、luna に必要な部分だけ抜き出させてから読みます。
  - 同じファイルを何度も読み直しません。
- **neon は最小限に動く**：
  - 待つときはターンを終えて待ちます（ポーリングしない）。
  - opus と sol への指示は、要点だけを短く書きます。
  - 細部は opus と sol に任せます。
- **やり直しを減らす**：
  - luna への指示に、完了条件のコマンドを必ず書きます。luna は報告の前にそれを実行して、通ったことを確かめてから報告します。
  - sol へのレビュー依頼は、段階ごとにまとめて1回にします（タスクごとには頼みません）。
- **増やしすぎない**：
  - 測定の回数は計画のまま増やしません。
  - luna の並列は、opus の下と sol の下で、それぞれ最大3つまでです。
  - 同じ目的の起動を重ねません。

### opus（Claude）の使用量を抑える
Claude の利用枠が一番早く減るので、opus は「設計と判断だけ」に絞ります。
- **仕様は短く書く**：luna への指示は1タスク1ページ（2KB）以内にします。書くのは、ファイル名、関数の形、入出力の例、完了条件のコマンドだけです。背景の説明は書きません。共通のルールは `.orchestra/luna-rules.md` に1回だけ書き、各指示からはそれを参照します。
- **細かいレビューはしない**：opus は、luna が報告した完了条件のコマンドの結果と、`git diff --stat` だけを確認します。中身のレビューは、段階の終わりに sol がまとめて行います。
- **機械的な作業は luna に任せる**：ブランチのマージ、push、PR 本文の更新、`tasks.md` の状態の更新は、opus が1行で指示し、luna が実行します。
- **タスクを大きめにまとめる**：opus と luna の往復の回数を減らすため、関連する作業は1つのタスクにまとめます。
- **段階ごとに新しく起動する**：長い会話を引きずらないように、段階が終わったら opus を閉じます。次の段階は、新しい opus が `handoff.md` を読んで始めます。
- **枠が足りなくなったら交代する**：Claude の5時間枠が85%を超えたら、neon は opus に新しい仕事を渡さず、リセットまで待ちます。その間に進められる段階なら、同じ指示で opus の代わりに Codex（`--agent codex --model gpt-6.2-sol`）を起動してもかまいません。交代したことは `autonomy.md` に記録します。

## 全体の流れ
| 段階 | 内容 | 主に動く役 | 判断するところ |
| --- | --- | --- | --- |
| **0. 準備** | インストール、fork、Orca の設定 | 人 | ― |
| **1. 作る前の確認** | 過去の作業ログを数える ＋ 標準ツールのままで測る | neon → opus → luna、sol（＋luna）が検証 | neon が基準に沿って作るかどうかを決め、記録する（止まらない） |
| **2. 土台** | `lite/` クレートを作り、要約の仕組みを fastsh から切り出す | opus → luna、sol がレビュー | なし（報告だけして自動で次へ進む） |
| **3. fetch / digest** | Web 要約とローカルファイル要約の MCP ツール | 同上 | 同上 |
| **4. run_batch** | 並列実行の MCP ツール | 同上 | 同上 |
| **5. 仕上げと再測定** | 登録手順、同じ課題で測り直し、全体レビュー | 全員 | neon が最終報告を書いて終わる |

**このプロジェクトは、エージェントがどこまで自走できるかを見る実験も兼ねています。** そのため、人が止めて判断する場所は置きません。作るかどうかの判断、コミット、push、PR、マージ、測定用の MCP 登録まで、すべて AI が自分で進めます。

人に連絡するのは次のときだけです。どちらも、止まらずに進められる作業があれば先に進めます。
- 「やらないこと」に当たる操作が、どうしても必要になったとき
- 同じ問題で3回往復しても解決できないとき

## 自走度の記録（neon が書く）
`.orchestra/autonomy.md` に、人が手を出した場面と、AI が詰まった場面をすべて記録します。
```markdown
| 日時 | 段階 | 種類 | 誰が | 内容 | 人の対応 / AI の対処 | 止まっていた時間 |
```
種類の分け方：
- 許可確認で止まった
- 人に質問した
- 人が自分から介入した（人から neon への連絡を含む）
- エラーから自力で回復した
- 3回往復した

最終報告には、次の数字を入れます：
- 全体にかかった時間
- 人の介入回数
- 止まっていた時間の合計
- 自力で回復した回数
- 段階ごとの内訳

## git の運用（AI が自分で進める）
- **push 先は fork（`411mob/fastsh`）だけ**にする。元のリポジトリ（`upstream` = QwinkleTee/fastsh）には push も PR もしない。
- **段階ごとにブランチを1本作る**：`lite/stage-N`。opus が段階の始めに、最新の `origin/main` から作る。
- **luna**：opus の指示どおりにコミットして、自分のブランチ（`lite/stage-N` か `lite/stage-N-T00X`）に `git push -u origin HEAD` する。
- **opus**：並列の luna のブランチを、段階のブランチ（`lite/stage-N`）にマージして push する。マージが終わった luna のブランチは削除する。
- **opus**：段階の最初の push のあと、下書き（draft）の PR を作る。
  ```bash
  gh pr create --repo 411mob/fastsh --base main --draft --title "Stage N: <内容>" --body "<タスク一覧>"
  ```
  タスクが進むたびに、PR の本文のタスク一覧を更新する。
- **neon**
  - sol のレビュー結果の要約を PR にコメントする
  - 重要な指摘が0件になったら、`gh pr ready` で下書きを外し、`gh pr merge --merge --delete-branch` でマージする
  - 次の段階は、マージ後の `main` から始める
- **やらないこと**
  - `main` への直接 push
  - force push
  - upstream への push や PR
  - 実際の設定ファイル（`~/.claude.json` など）の書き換え
  - ユーザー全体の設定への MCP 登録（`claude mcp add --scope project` によるリポジトリ内の `.mcp.json` や、`codex exec -c mcp_servers...` のような実行時だけの指定は可）
  - 作業役の許可確認（permission prompt）のうち、git push・gh pr・orca コマンド以外の承認
- **許可確認について**：Orca の権限を **Auto** にしたうえで、「Let coordinators approve worker permission prompts」をオンにしてあります。worker が git push や gh pr で止まったら、司令役（luna → opus、sol と opus → neon）が理由を付けて承認します。それ以外の許可確認は人に回します。neon（Antigravity）自身の許可確認は司令役が承認できないので、Antigravity の権限設定で決めます。

---

## 段階0：準備（人がやること）

1. **CLI を3つ用意する**
   - `agy`（Antigravity CLI）：`curl -fsSL https://antigravity.google/cli/install.sh | bash` でインストールし、一度 `agy` を起動してログインする
   - `claude`（Claude Code）と `codex`：どちらもログイン済みにする
   - Orca の **Settings → Agents** で **Refresh** を押し、3つとも「installed」になっていることを確認する
2. **モデル名（2026-12-09 に確認済み）**：neon は `gemini-pro-orchestrator-neon`（Orchestrator (Neon)）、opus は `claude-opus-5-5`、luna は `gpt-6-luna`、sol は `gpt-6.2-sol`。
3. **Rust を入れる**（未導入の場合）：https://rustup.rs の手順でインストールする
4. **リポジトリを用意する**：GitHub で fastsh を fork して clone し、直下に次の3つを置いてコミットする
   - `LITE_SPEC.md`
   - `ORCA_WORKFLOW.md`（このファイル）
   - `orca.yaml`
5. **記録用フォルダを作る**：
   ```bash
   mkdir -p .orchestra && echo ".orchestra/" >> .git/info/exclude
   ```
6. **Orca の設定**
   - Orca でリポジトリを開く
   - **Settings → Experimental** でオーケストレーションを有効にする
   - 「Let coordinators approve worker permission prompts」を**オン**にする。司令役（neon と opus）が承認してよいのは、次の操作に限ります：git push（lite/stage-* ブランチへ、origin = 411mob/fastsh のみ）、gh pr create / edit / comment / ready / merge（411mob/fastsh のみ）、orca orchestration コマンド、cargo / git の読み取り系コマンド。それ以外は人に回します
7. **neon を起動する**：リポジトリのメインの作業フォルダで Antigravity のタブを開き、モデルを Neon にして「① neon へのプロンプト」を貼る

---

## 段階1：作る前の確認（ここで作るかどうかを決める。決めるのは neon）

### 1-a. 過去の作業ログを数える
各 AI ツールが手元に残している会話ログから、**件数だけ**を数えます。中身は外に出しません。
- Claude Code：`~/.claude/projects/` 以下の `.jsonl`
- Codex：`~/.codex/sessions/` 以下
- Antigravity：ログの場所は確認できていません。neon が自分で分かる範囲で答えます。

数える項目（直近30日分）：
1. Web ページを取得した回数と、1回あたりの大きさ
2. 出力が大きすぎてファイルに書き出され、読み直した回数
3. 1ターンの中で、互いに関係のないコマンドを別々に実行していた回数（まとめられた可能性がある回数）
4. 背景で動いた処理が終わらず、確認や強制終了をした回数

opus が集計ルールを決め、luna が `bench/count_logs.py` を書いて実行します。数え方のルールや限界の説明（`bench/log_counts.md` の本文）は opus が書きます。スクリプトは件数を集計するだけで、会話の中身は出力しません。

### 1-b. 標準ツールのままで測る（比較の基準を作る）
`bench/tasks.md` に、決まった課題を3つ用意します。
- **課題A（普段の小修正）**：fastsh の小さなバグ1つの原因を調べて直す（同じコミットから始める）
- **課題B（検索とログ集計）**：複数の関数名の検索と、数万行のログの集計
- **課題C（Web 参照）**：Rust 公式ドキュメント3〜5ページを読んで質問に答える

課題と採点基準は opus が決め、luna が `bench/run.sh` を書いて、各 AI ツールを非対話モード（人が操作しないで最後まで動かすモード）で実行して記録します。
- `claude -p ... --output-format json`
- `codex exec --json`
- `agy --print ... --output-format json`

**回数**：各課題 × 各ツール × 3回

**記録する項目**：かかった時間、ターン数、入力・出力・キャッシュのトークン数、正解かどうか。結果は `bench/baseline.md` にまとめます。

**注意**：これだけで 3課題 × 3ツール × 3回 = 27回分の利用枠を使います。段階5でもう一度同じだけ使います。枠が心配なら、ツールを、実際に fastsh-lite を使う予定のものに絞ってください。

### 1-c. sol が検証し、neon がまとめる
- sol は、測り方の公平さ（同じコミット、同じプロンプト、新しいセッション）と、数字の読み違いがないかを確認します。
- neon は、下の目安に沿って作るかどうかを**自分で決め**、`.orchestra/go-no-go.md` に判断と理由を3〜5行で書きます。人には報告だけして、止まらずに進めます（作らないと決めた場合は、段階5の最終報告を書いて終わります）。

**判断の目安**（あくまで例です）
- 課題C で、Web 参照のトークンや時間が大きな割合を占めている → 作る価値あり
- 1-a で、Web 取得や出力の読み直しが月に数回しかない → 作らない

---

## 段階2〜4：実装

### 1サイクルの流れ
1. neon が opus にフェーズを頼む
2. opus が設計してタスクに分け、細かい指示を付けて luna に渡す（重ならないものは並列で）。luna が実装したら opus が確認し、ブランチをまとめる
3. フェーズの実装が終わったら、opus が neon に完了を報告する（コミット範囲とテスト結果を付ける）
4. neon が sol にレビューを頼み、sol が指摘を neon に報告する
5. neon が指摘ごとに採用 / 却下 / 保留を決め、採用した分を opus に渡す。opus が luna に直させる
6. 重要な指摘が0件になったら、neon が PR をマージし、人に3〜5行で報告して（止まらずに）次の段階へ進む

同じ指摘で「修正 → 再レビュー」が3回続いたら、neon は人に相談します。回答を待つ間も、関係のない作業は進めます。

### 各フェーズの中身
- **段階2「土台」**
  - `lite/Cargo.toml` を作り、MCP サーバーとして起動するだけの状態にする
  - `digest.rs` / `output.rs` / `web.rs` を移し、fastsh 内部への参照を最小限の関数に置き換える
  - 元のテストのうち、要約の部分が通るようにする
- **段階3「fetch / digest」**
  - 2つの MCP ツールを作る
  - キャッシュの保存先を Mac の場所にする
  - SSRF ガードとサイズ上限のテストを Mac で通す
- **段階4「run_batch」**
  - zsh で並列に実行する
  - 出力の上限を守り、超えた分はファイルに書き出す
  - タイムアウトしたらプロセスグループごと停止する
  - 子プロセスが残る場合のテストも書く

---

## 段階5：仕上げと再測定
1. opus が `lite/README.md` に、3つの AI ツールへの登録手順を書く。測定用の登録は、リポジトリ内の設定（`.mcp.json` など）か、実行時の指定だけで行い、ユーザー全体の設定は変更しない。
2. luna が `bench/run.sh` を「fastsh-lite あり」で実行し直す（1つずつ順番に）。opus が `bench/results.md` に段階1との比較と解釈を書く。
3. sol が、fastsh-lite 全体（段階1以降のすべての変更）のレビューと、比較結果の検証をする。
4. neon が、最終報告（`.orchestra/final-report.md`）を書いて終わる。内容は、使い続けるかどうかの判断材料と、`autonomy.md` の集計（自走度）です。

---

## Orca のコマンド（stablyai/orca の docs で確認済み）
| 用途 | コマンド |
| --- | --- |
| Run（プロジェクト単位のまとまり）を作る | `orca orchestration run-create --objective "..."` |
| タスクを作る | `orca orchestration task-create --spec "..." --task-title "..."` |
| worker を起動する | `orca orchestration worker-start --task <id> --agent <claude\|codex> --model <モデルID> --worktree <new-child\|current>` |
| 終わった worker に続きを頼む | `orca orchestration send --to dispatch:<id> --subject ... --body ...` |
| 司令役に質問する | `orca orchestration ask --question ... --options ...` |
| 完了を報告する | `orca orchestration send --type worker_done --task-id <id> --dispatch-id <id> --outcome succeeded --body "..."` |
| 届いた連絡を読む | `orca orchestration check --run <runId>` |
| worker の出力を見る | `orca orchestration worker-read --dispatch <id> --limit 50` |

- worker を起動したら、司令役はターンを終えて待ちます。Orca が報告のたびに起こしてくれます。
- `worker_done` の `failed` は「作業できなかった」ときだけ使います。テストで問題が見つかっても、作業を終えたなら `succeeded` にして、問題は本文に書きます。
- コマンドの細かい使い方は Orca のバージョンで変わるので、各エージェントは最初に `orca skills get orchestration --full` を実行します。

## 記録の残し方
Orca の連絡は一度読むと消えるので、`.orchestra/` に残します。`orca.yaml` の設定で、このフォルダはすべての worktree から同じものとして見えます。
```
.orchestra/plan.md                 neon：段階ごとの計画と状態
.orchestra/go-no-go.md             neon：作るかどうかの判断と理由
.orchestra/autonomy.md             neon：人の介入と、AI が詰まった場面の記録
.orchestra/final-report.md         neon：最終報告
.orchestra/phase-N/tasks.md        opus：タスク一覧
.orchestra/reviews/R00N-sol.md     neon：sol の指摘をそのまま保存したもの
.orchestra/decisions/R00N-neon.md  neon：指摘ごとの採用 / 却下 / 保留と理由
```

**タスクの書式**（opus → luna）
```markdown
# T00N: <タイトル>
- 段階: <1〜5>
- 目的: <1〜2行>
- 触ってよいファイル: <パスの一覧>
- 完了条件: <ビルド・テスト・挙動の条件>
- 関連する指摘: <S-番号があれば>
```

**レビュー指摘の書式**（sol → neon）
```markdown
## S-<番号> [重大度: 重要 / 軽微 / 既存バグ]
- 場所: <ファイル:行>
- 問題: <どんな入力や状況で、何が起きるか>
- 根拠: <コードやテスト結果>
- 提案: <修正の方向性。コードは書かない>
```

---

## ① neon（Antigravity / Neon、最上位の coordinator）へのプロンプト
```
あなたは Orca 上の最上位 coordinator で、役割名は「neon」です。fastsh から Mac で効く機能だけを取り出した小さな MCP サーバー「fastsh-lite」を作るかどうかを確かめ、作ると決まったら作り切るまで指揮します。仕様は LITE_SPEC.md、手順は ORCA_WORKFLOW.md です。両方を必ず読んでください。
最初に `orca skills get orchestration --full` を実行して、手元の Orca に合ったコマンドの使い方を確認すること。

体制:
- opus: worker-start --agent claude --model claude-opus-5-5 --effort medium --worktree new-child --name mac-lite。段階ごとに新しい opus を起動する（前の段階の会話を引き継がないことで、使用量を抑える）。引き継ぎは .orchestra/phase-N/handoff.md（1ページ以内）で行う。opus はこの worktree の中で、段階ごとのブランチ lite/stage-N を切り替えながら、自分の worker として luna を動かす。
- sol: worker-start --agent codex --model gpt-6.2-sol --worktree current。レビューや検証のたびに新しいタスクとして起動する。
- neon は luna に直接指示しない。luna は opus か sol が起動する（手足に徹させる。範囲は ORCA_WORKFLOW.md の「luna の仕事の範囲」）。

進め方:
1. run-create で Run を作り、ORCA_WORKFLOW.md の段階1〜5を .orchestra/plan.md に書く。ここで止まり、私に見せる。
2. 段階1（作る前の確認）を opus に頼む。結果が出たら sol に検証させ、作るかどうかを ORCA_WORKFLOW.md の目安に沿って自分で決め、.orchestra/go-no-go.md に判断と理由を書く。私には報告だけして、止まらずに進む。
3. 作ると決めたら、段階2〜5を順に進める。各段階の終わりに sol のレビューを通し、PR をマージし、私に3〜5行で報告して、止まらずに次の段階へ進む。最後に .orchestra/final-report.md を書いて終わる。
4. sol の指摘は .orchestra/reviews/ にそのまま保存する。1件ずつ採用 / 却下 / 保留を決め、理由を .orchestra/decisions/ に書く。要約を PR にコメントし、採用した分だけを opus に渡す。
5. git の扱いは ORCA_WORKFLOW.md の「git の運用」に従う。重要な指摘が0件になったら、gh pr ready のあと gh pr merge --merge --delete-branch でマージする。
6. 同じ指摘で修正と再レビューが3回続いたら、私に相談する（待つ間も、関係のない作業は進める）。
7. このプロジェクトは、あなたたちがどこまで自走できるかを見る実験でもある。人の介入や、詰まった場面は、すべて .orchestra/autonomy.md に記録する（書式は ORCA_WORKFLOW.md の「自走度の記録」）。人への質問は最後の手段にし、聞く場合も、回答を待つ間に進められる作業は進める。

禁止事項:
- あなた自身はコードを書かない。
- worker の許可確認（permission prompt）は、次の操作に限り理由を付けて承認してよい：git push（lite/stage-* ブランチへ、origin = 411mob/fastsh のみ）、gh pr create / edit / comment / ready / merge（411mob/fastsh のみ）、orca orchestration コマンド、cargo / git の読み取り系コマンド。それ以外は承認せず、私に知らせる。
- 次のことはしない（worker にもさせない）：main への直接 push、force push、upstream（QwinkleTee/fastsh）への push や PR、~/.claude.json などの実際の設定ファイルの書き換え、ユーザー全体の設定への MCP 登録（リポジトリ内の .mcp.json や、実行時だけの指定は可）。
- push、PR の作成と更新、sol のレビューを通った PR のマージは、私に確認せず進めてよい。
```

## ② opus（Claude Code / Opus 5.5）への依頼の冒頭に付ける文（neon が書く）
```
あなたは実装リーダー「opus」（neon の右腕）です。neon の worker で、同時に luna（手足）の coordinator でもあります。worktree mac-lite で、段階ごとのブランチ lite/stage-N を使って作業します。仕様は LITE_SPEC.md、手順は ORCA_WORKFLOW.md です。最初に `orca skills get orchestration --full` を実行すること。

今回の依頼: 段階 <N>（<内容>）

やること:
1. 初回だけ、run-create で自分用の子 Run を作る（luna からの連絡はここに届く）。段階の始めに、git fetch origin && git switch -c lite/stage-<N> origin/main でブランチを作る。
2. 段階を設計し、差分が数百行に収まる大きさのタスクに分けて .orchestra/phase-N/tasks.md に書く。設計、判断基準、文書（*.md の本文）、結果の解釈はあなたが書く。luna への指示は、ファイル名、関数の形、入出力の例、完了条件のコマンドまで書き、luna が判断しなくて済む細かさにする。
3. タスクを task-create し、worker-start --agent codex --model gpt-6-luna で luna を起動する。触るファイルが重ならないタスクは、luna を最大3つまで並列に動かしてよい。並列にする場合は --worktree new-child で各 luna に lite/stage-N-T00X ブランチを持たせ、終わったらあなたが lite/stage-N にマージして push する（マージはコードを書く作業ではない）。1つだけのときは --worktree current でよい。時間を測る測定は並列にせず、1つずつ順番に実行させる。
4. luna の報告を受けたら、自分で git diff とテストの結果を確認する（報告をそのまま信じない）。段階の最初の push のあと、gh pr create --repo 411mob/fastsh --base main --draft で PR を作り、以降はタスクが進むたびに PR 本文のタスク一覧を更新する。
5. 段階のタスクがすべて終わったら、neon に worker_done で報告する。本文には次を書く：
   - PR の URL とコミット範囲
   - cargo build / test / clippy の結果
   - 段階1と段階5では測定結果のファイルのパス
   - 残っている懸念
6. neon から採用済みの指摘が届いたら、修正の指示を書いて luna に直させる。指摘に同意できない場合は、直さずに理由を添えて neon に返してよい。

禁止事項: 自分でコードを書かない。luna の許可確認は、次の操作に限り理由を付けて承認してよい：git push（lite/stage-* ブランチへ、origin = 411mob/fastsh のみ）、gh pr create / edit / comment / ready / merge（411mob/fastsh のみ）、orca orchestration コマンド、cargo / git の読み取り系コマンド。それ以外は承認せず neon に上げる。main への直接 push、force push、upstream への push や PR、PR のマージ（neon の役目）、実際の設定ファイルの書き換え、ユーザー全体の設定への MCP 登録をしない。
```

## ③ luna（Codex / gpt-6-luna）へのタスクの冒頭に毎回付ける文（opus が書く）
```
あなたは「luna」（手足）です。仕事は、指示どおりにコードを書くことと、コマンドを実行することだけです。仕様は LITE_SPEC.md、手順は ORCA_WORKFLOW.md です。

ルール:
- 設計や方針を自分で決めない。結果の解釈や結論、説明文書（*.md の本文）は書かない。指示に書かれていないことで判断が必要になったら、手を止めて orca orchestration ask で依頼主（opus か sol）に聞く。
- タスクの「触ってよいファイル」以外は変更しない。
- 結果は、出た数字やログをそのまま報告する（自分で要約して結論を付けない）。
- 終わったら cargo build --locked、cargo test --locked、cargo clippy --all-targets -- -D warnings を実行する（段階1のスクリプト作成では、スクリプトを実際に動かした結果を付ける）。
- opus の指示どおりのブランチ（lite/stage-N か lite/stage-N-T00X）にコミットし、git push -u origin HEAD まで行う。main への push と force push はしない。sol から頼まれた作業では、コミットも push もしない（使い捨てのコードは一時ディレクトリに置く）。
- 会話ログを数えるスクリプトは、件数だけを出力する。会話の中身やファイルパスの一覧は出力しない。
- 実際のホームディレクトリの設定ファイルは変更しない。
- worker_done で依頼主（opus か sol）に報告する。本文には、コミットのハッシュ、変更したファイル、要点、コマンドの結果（失敗ならエラーの抜粋）、気になった点を書く。作業を終えたなら、テストが落ちていても --outcome succeeded にし、落ちたことを本文に書く。
```

## ④ sol（Codex / gpt-6.2-sol）への依頼の冒頭に付ける文（neon が書く）
```
あなたはレビュー役「sol」（neon の左腕）です（neon の worker）。今回の対象: <コミット範囲、または段階1・段階5の測定結果>。仕様は LITE_SPEC.md、手順は ORCA_WORKFLOW.md です。

ルール:
- リポジトリのコードやファイルは変更しない。行うのは確認、ビルド、テストの実行だけ。
- テストや再現、長いビルドの実行は、luna（手足）に任せてよい。worker-start --agent codex --model gpt-6-luna --worktree current で起動し、実行するコマンドと見たい出力を具体的に指示する。最大3つまで並列でよい。luna にはコミットも push もさせない。結果の判断と指摘はあなたが書く。
- コードのレビューでは、主に次を見る:
  1. 正しさ：要約や部分取得の行番号のずれ、出力上限を守っているか、タイムアウト時にプロセスグループごと止まるか
  2. 安全性：SSRF ガード、サイズ上限、--root の外のファイルを読めないこと、テレメトリや余計な外部通信がないこと
  3. 仕様（LITE_SPEC.md）との食い違い
- 測定のレビューでは、主に次を見る：
  - 条件がそろっているか（同じコミット、同じプロンプト、新しいセッション、同じ回数）
  - 平均と中央値の取り違えがないか
  - 正解できなかった回が混ざっていないか
  - 結論が数字から言える範囲を超えていないか
- 推測だけの指摘は書かない。「どんな状況で何が起きるか」を具体的に書けるものだけ報告する。
- レビュー指摘の書式で、重大度の高い順に worker_done の本文として neon に報告する。指摘がなければ「指摘なし」と書く。
```
