# 段階 5: fastsh-lite ありの再測定と比較

`bench/tasks.md` の 3 課題を、fastsh-lite を MCP として登録した状態（`--label lite`）で Claude Code と Codex に各 3 回、合計 18 回実行した。この結果を段階 1 のベースライン（`bench/baseline.md`、fastsh-lite なしの 18 回）と比べる。

## 結論（opus）

- **効果がはっきりしたのは「Claude Code × Web 参照（課題 C）」だけ。** 3 回とも組み込みの `WebFetch` を使わず、fastsh-lite の `fetch` を使った。中央値で、所要時間は 24.6 → 12.5 秒（−49%）、入力合計は 257,127 → 104,474 トークン（−59%）、出力は 4,178 → 1,185 トークン（−72%）だった。ターン数は 3 → 7 に増えた。正解は 3/3 のままで、指定の 4 ページすべての取得を 3 回とも記録から確認できた（ベースラインでは Claude の取得先は記録されていない）。
- **Codex は 9 回とも fastsh-lite を 1 度も呼ばなかった。** 実行時の登録は効いていて、`codex mcp list` に `fastsh-lite` が載る。依頼文でツールを指定した確認では、`exec` から `fetch` と `run_batch` の呼び出しに成功した。それでも課題 C では組み込みの `web_search` を使った。そのため、Codex の baseline と lite の差（例: 課題 A −23%、課題 C −16%）は fastsh-lite の効果ではない。同じ条件のままでも、3 回の中央値はこの程度動くという目安として読む。
- **課題 A / B では、Claude もほぼ fastsh-lite を使わなかった。** Claude が使ったのは課題 B の 1 回（試行 3）の `run_batch` 2 回だけで、それも Bash と Write が 7 回拒否された後の回避策だった（下記「課題」の 1）。`digest` は 18 回で 0 回。課題 A / B の差は、作業コピーの方式の違いや回ごとのばらつきの範囲と見るべきで、fastsh-lite の効果とは言えない。
- **全体として**: 「Web ページを読んで答える」作業で、Claude Code の WebFetch（内部で Haiku がページ全体を要約する）を置き換えたときに、時間・トークンとも大きく減る。ローカルの検索・集計（課題 B）や小修正（課題 A）では、今の 3 ツールの説明だけでは、どちらのモデルも標準のシェルを選び、効果は出なかった。

## 測定条件

| 項目 | baseline（段階 1） | lite（段階 5） |
| --- | --- | --- |
| 起点コミット | `0a86c95dd3e59c4781b5206eeb4077822f6051f4` | 同じ |
| ランナー（`runner_commit`） | `65c5e3b`（18 回すべて） | `8243ed7`（18 回すべて） |
| プロンプト | `bench/prompts/{A,B,C}.txt` | 同じ（fastsh-lite を使えという文は足していない） |
| 採点 | `bench/grade.sh`（`65c5e3b` 時点）。課題 A の「対象外の変更なし」は、`bench_task/` 配下か `answer.json` の変更なら可 | `bench/grade.sh`（`8243ed7` 時点）。課題 A の「対象外の変更なし」は `bench_task/fence_crate/` 配下の変更だけ可（狭い）。課題 B / C の採点は同じ |
| Claude Code | 2.1.340、`claude-opus-5-5` | 同じ |
| Codex | codex-cli 0.175.0、`gpt-6.2-sol`、推論量 `medium` | 同じ |
| 権限 | Claude: `acceptEdits` ＋ Bash サンドボックス ＋ `WebFetch` / `WebSearch` 許可。Codex: `workspace-write` ＋ ネットワーク | 同じ。Claude は `--allowedTools` に `mcp__fastsh-lite__fetch` / `digest` / `run_batch` を追加 |
| MCP | ユーザー設定のまま（Claude 0 件、Codex 3 件） | Claude: `--mcp-config <一時>/claude-mcp.json --strict-mcp-config`（fastsh-lite だけ）。Codex: ユーザー設定の 3 件 ＋ `-c mcp_servers.fastsh-lite.*` |
| fastsh-lite | — | `lite/target/release/fastsh-lite --root <作業コピー>`、`FASTSH_LITE_CACHE_DIR=<一時>/web-cache`（試行ごとに空から始まる。試行の中ではキャッシュが効く） |
| 作業コピー | `clone-with-history`（履歴あり） | `archive-single-commit`（履歴なし、コミット 1 個） |
| Claude の出力形式 | `--output-format json` | `--output-format stream-json --verbose`（ツール呼び出しと取得先が記録される） |
| 実行順 | 試行 1→2→3 × 課題 A→B→C × Claude→Codex、1 回ずつ直列 | 同じ |
| 実行日時 | 2026-12-09 09:58Z〜11:27Z | 2026-12-09 16:44Z〜16:52Z（JST 12-10 01:44〜01:52） |
| 取り直し | 環境要因で 4 回 | 0 回 |
| 再現 | `65c5e3b` のランナーで `bench/run.sh … --label baseline`（下記「baseline の再現」） | `bench/run.sh --tool <claude\|codex> --task <A\|B\|C> --trial <1-3> --label lite`、集計は `python3 -I bench/summarize.py lite` |

記録項目（所要時間・ターン数・トークン・完走）の定義は `bench/baseline.md` と同じ。

### ランナーと採点の差（比べるときの注意）

baseline と lite は別のコミットのランナーで測っている。fastsh-lite の登録以外にも、次の 4 点が違う。

1. **作業コピー**: baseline は履歴ありの clone（`clone-with-history`）、lite は起点コミット 1 個だけのアーカイブ（`archive-single-commit`）。
2. **Claude の出力形式**: baseline は `--output-format json`、lite は `--output-format stream-json --verbose`。このため Claude のツール呼び出し数と取得先は lite にしか記録がない。
3. **課題 A の採点**: lite のほうが厳しい。baseline は `bench_task/` 配下と `answer.json` の変更を許したが、lite は `bench_task/fence_crate/` 配下しか許さない。両群とも 3/3 正解だが、この満点はそれぞれのランナー（baseline は `65c5e3b`、lite は `8243ed7` 以降）の採点によるもので、baseline の成果物を lite の採点で再評価していない。このため採点差が点数に与える影響は未検証である。
4. **課題 B / C の採点**は同じ。

ここに載せた baseline の数値は、`65c5e3b` のランナーで測った保存済みの結果（`bench/results/baseline/`）そのままである。

### baseline の再現

今のランナーで `--label baseline` を実行すると、上の 1〜3 が lite の条件になり、baseline と同じ条件にはならない。baseline 当時の条件で測り直すときは、`65c5e3b` のランナーを別の作業ツリーに取り出して、そこで実行する。

```sh
git worktree add ../fastsh-baseline-runner 65c5e3b
cd ../fastsh-baseline-runner
bench/run.sh --tool <claude|codex> --task <A|B|C> --trial <1-3> --label baseline
# 終わったら、生成された結果（未追跡の bench/results/baseline/）を作業ツリーの外へ退避してから削除する
mkdir -p ../baseline-rerun-results
mv bench/results/baseline ../baseline-rerun-results/
cd - && git worktree remove ../fastsh-baseline-runner
```

`65c5e3b` のランナーは fastsh-lite を登録しない。CLI のバージョンとモデルは上の表と同じものを使う。

## 比較表（中央値、括弧内は baseline からの増減）

n = 3 なので、1 回の外れ値で平均が大きく動く。比べるときは中央値を主に使う。平均は下の「平均」列と、生データで確認できる。

| ツール | 課題 | 所要時間(s) | ターン数 | ツール呼び出し | 入力 | 出力 | キャッシュ読み | キャッシュ書き | 入力合計 | 正解 / 完走 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Claude | A | 13.3 → **11.9**（−11%） | 5 → 5 | — → 4 | 6 → 6 | 985 → 961（−2%） | 62,597 → 58,976 | 18,289 → 16,451 | 80,892 → **75,467**（−7%） | 3/3 → 3/3 |
| Claude | B | 38.1 → **28.7**（−25%） | 9 → 6 | — → 5 | 14 → 10 | 3,841 → 3,329（−13%） | 181,913 → 112,338 | 21,622 → 18,530 | 203,549 → **130,878**（−36%） | 3/3 → 3/3 |
| Claude | C | 24.6 → **12.5**（−49%） | 3 → 7 | — → 6 | 99,458 → 10 | 4,178 → 1,185（−72%） | 69,214 → 86,397 | 88,455 → 18,067 | 257,127 → **104,474**（−59%） | 3/3 → 3/3 |
| Codex | A | 31.0 → 24.0（−23%） | 10 → 6 | 9 → 5 | 10,097 → 18,488 | 749 → 623 | 149,376 → 100,736 | 0 → 0 | 169,201 → 119,092（−30%） | 3/3 → 3/3 |
| Codex | B | 26.3 → 25.7（−2%） | 5 → 5 | 4 → 4 | 10,389 → 9,312 | 827 → 855 | 61,824 → 62,592 | 0 → 0 | 72,213 → 71,846（−1%） | 3/3 → 3/3 |
| Codex | C | 21.8 → 18.4（−16%） | 5 → 3 | 4 → 2 | 18,679 → 14,673 | 374 → 384 | 100,096 → 66,944 | 0 → 0 | 119,501 → 81,361（−32%） | 3/3 → 3/3 |

- Claude のツール呼び出し数は、baseline では出力形式の都合で記録がない（—）。lite の値は `tool_breakdown` の合計。
- 平均（所要時間 / 入力合計）: Claude A 13.3 → 11.9 s / 80,337 → 84,014、Claude B 37.7 → 31.6 s / 219,049 → 200,728、Claude C 24.6 → 13.9 s / 257,076 → 122,315、Codex A 31.8 → 25.9 s / 153,467 → 136,505、Codex B 26.5 → 25.5 s / 72,150 → 71,831、Codex C 21.8 → 19.1 s / 128,689 → 93,749。
- 18 回の合計（所要時間 / 入力合計 / 出力）: Claude 226.8 → 172.1 s / 1,669,389 → 1,221,171 / 27,764 → 17,586。Codex 240.3 → 211.5 s / 1,062,918 → 906,256 / 5,957 → 5,718。Claude の合計の差は大部分が課題 C によるもの。
- **正誤と完走**: lite の 18 回もすべて完走（exit 0、時間切れなし、正常な終端イベントあり）かつ正解。そのため「全回」と「完走かつ正解の回のみ」の集計は同じ値になる。

## MCP ツール別の呼び出し回数（lite、18 回）

| ツール | 課題 | 試行 1 | 試行 2 | 試行 3 | 合計 |
| --- | --- | --- | --- | --- | --- |
| Claude | A | 0 | 0 | 0 | 0 |
| Claude | B | 0 | 0 | `run_batch` 2 | `run_batch` 2 |
| Claude | C | `fetch` 4 | `fetch` 7 | `fetch` 4 | `fetch` 15 |
| Codex | A / B / C | 0 | 0 | 0 | 0 |

- `digest` は 18 回とも 0 回。
- Claude は MCP ツールを使う前に、毎回 `ToolSearch` を 1 回呼んだ（課題 C の 3 回、課題 B 試行 3）。Claude Code は MCP ツールの定義を最初は読み込まず、必要になったときに検索して読み込むため。課題 C のターン数が 3 → 7 に増えた理由の一部はこれ（`ToolSearch` 1 ＋ ページごとに `fetch` 1 回）。

## 課題 C の取得先

| | baseline Claude | lite Claude | baseline Codex | lite Codex |
| --- | --- | --- | --- | --- |
| 取得手段 | `WebFetch`（記録なし） | fastsh-lite `fetch` | `web_search`（`find_in_page` 1〜2 件 ＋ other） | `web_search`（`find_in_page` 1〜2 件） |
| 開いたことを記録で確認できた指定ページ（`c_pages_opened`） | 記録なし（0 は「不明」の意味） | **4 / 4（3 回とも）** | 1（Option のみ、3 回とも） | 1（Option のみ、3 回とも） |
| 内部の別モデル | Haiku（WebFetch の要約、毎回キャッシュなし入力 約 9.9 万） | なし（Opus だけ） | — | — |

- **Claude の `fetch` の使い方**: 15 回すべてで `find`（例: `ok_or`、`swap_remove`、`default`、`0b`）と `max_chars`（1,500〜2,500）を指定していた。構造マップを取ってから節を選ぶ、という想定の 2 段階は使わず、最初から答えの候補の語で該当箇所だけを取りに行った。応答は 1 回 56〜2,154 B と小さい。試行 2 の 3 回は `find` が一致しなかった（56〜63 B）ため別の語で取り直し、7 回になった。同じ URL を 2 回目に取ったときは、設計上は試行内のキャッシュから返る（呼び出しごとの時間は記録していない）。
- **読み方の注意**: 課題 C の 5 問は学習済みの知識でも答えられる。上の `find` の語も、答えをすでに知ったうえでの「裏取り」に近い。そのため lite の Claude は「ページ全体を読む」コストではなく「答えの確認」のコストで済んでいる。WebFetch は毎回ページ全体を Haiku に要約させる。この差がトークン削減の主な理由である。答えを知らない問いで同じ削減幅が出るかは、この測定からは言えない。

## コスト

- baseline の結果 JSON には金額の記録がない。比べられるのはトークンの内訳だけ。Claude 課題 C では、baseline の入力合計の約 7 割（キャッシュなし入力 約 9.9 万 ＋ キャッシュ書き 約 8.8 万の大部分）が WebFetch 内部の Haiku の分だった。lite ではこれが無くなり、Opus 本体のキャッシュ読み（6.9 万 → 8.6 万）が少し増えた。キャッシュなし入力とキャッシュ書きは、キャッシュ読みより単価が高い。そのため、課題 C の 1 回あたりの金額は下がる方向と判断する（金額の差そのものは記録がないため示さない）。
- 参考: lite の Claude の CLI が出した 1 回あたりの見積額（`total_cost_usd`）は、課題 A 約 $0.16〜0.17、課題 B 約 $0.18〜0.37、課題 C 約 $0.18〜0.21。
- Codex は fastsh-lite を使っていないので、コストの増減を fastsh-lite に帰すことはできない。

## 課題・注意点（正直な評価）

1. **`run_batch` が Claude の権限確認とサンドボックスの外で動く。** Claude 課題 B 試行 3 では、Bash（引数に展開のある `python` / `awk` / `cd` の複合）と Write（作業コピー外の一時ファイル）が計 7 回拒否された。その後、モデルは `ToolSearch` で `run_batch` を見つけ、同じ集計を `run_batch` 経由で実行して正解した。`run_batch` は `--allowedTools` で許可しており、MCP サーバーは Claude の Bash サンドボックスの外で動く。そのため、Claude が Bash に課している確認を実質的に迂回できる。測定の公正さ（baseline は迂回手段がなかった）と安全性の両面で、注意点として残す。`lite/README.md` にも「サンドボックスではない」と明記した。
2. **ツールの説明が短すぎる可能性。** 3 ツールの説明は `Fetch a web page` / `Digest a local text file` / `Run shell commands in parallel` の 1 行だけで、引数にも説明がない。Codex は 9 回とも使わず、Claude も課題 A / B では使わなかった。課題 B（大きなログの集計）は `digest` や `run_batch` が想定する場面だったが、効果を測る前に「選ばれない」段階で止まった。説明文の改善は、今回の測定条件（作ったものをそのまま測る）の外にあり、手を付けていない。
3. **Codex の差はばらつきの目安。** fastsh-lite を一度も呼んでいない Codex でも、課題 A は −23%（時間）/ −30%（入力合計）、課題 C は −16% / −32% 動いた。n = 3 の中央値でこの程度は動く、ということになる。したがって、Claude の課題 A（−11% / −7%）と課題 B（−25% / −36%、fastsh-lite 利用は 1 回だけ）の差も、fastsh-lite の効果とは判断しない。Claude 課題 C の −49% / −59% は、このばらつきより大きい。しかも取得手段が WebFetch から `fetch` に変わり、Haiku の分が無くなる、という仕組みで説明がつく。だから効果と判断する。
4. **条件の違い（baseline と lite）**:
   - 作業コピー: `clone-with-history` → `archive-single-commit`。Git 履歴が無くなった。課題 A / B でモデルが `git log` 等を使う場面は baseline でも無かった（`bench/baseline.md`）ので、影響は小さいと見るが、ゼロとは言えない。
   - Claude の出力形式: `json` → `stream-json`。最後の `result` 行の内容は同じで、トークン等の数え方は変わらない。lite でだけ取得先とツール内訳が記録される。
   - Claude の `--strict-mcp-config`: lite の Claude は fastsh-lite 以外の MCP を読み込まない。測定時点でユーザー設定の Claude 用 MCP は 0 件なので、差があるとすれば claude.ai 側のコネクタの有無だけ（`claude -p` で読み込まれていたかは未確認）。Codex はユーザー設定の MCP（3 件）をそのまま残した。
   - Web キャッシュ: 試行ごとに空から始め、試行の中だけで効く。同じ試行で同じ URL を取り直すと速いので、lite に少し有利。ただし今回の Claude 課題 C では、取り直しは試行 2 の数回だけだった。
   - 実行時刻: baseline は日本時間の夕方、lite は深夜。API の混み具合で所要時間が変わる可能性がある。
5. **Claude 課題 B の権限拒否**: baseline は 5 / 3 / 3 回、lite は 2 / 0 / 7 回。課題 B の時間とトークンは、拒否からのやり直しの回数に強く左右される（試行 3 の 50.7 秒・37 万トークンは、7 回の拒否による外れ値）。

## 生データ（lite、18 回、`summarize.py lite` の出力そのまま）

| ツール | 課題 | 試行 | 所要時間(s) | ターン数 | ツール呼び出し | 入力 | 出力 | キャッシュ読み | キャッシュ書き | 入力合計 | 正誤(score/max) | 完走 | 終了コード | 備考 |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---|
| claude | A | 1 | 11.8 | 5 | — | 6 | 976 | 58976 | 16485 | 75467 | 3/3 | yes | 0 |  |
| claude | A | 2 | 12.0 | 5 | — | 8 | 958 | 84797 | 16379 | 101184 | 3/3 | yes | 0 |  |
| claude | A | 3 | 11.9 | 5 | — | 6 | 961 | 58934 | 16451 | 75391 | 3/3 | yes | 0 |  |
| claude | B | 1 | 28.7 | 6 | — | 10 | 3329 | 112338 | 18530 | 130878 | 10/10 | yes | 0 | denied=2 |
| claude | B | 2 | 15.4 | 4 | — | 8 | 1539 | 84917 | 16409 | 101334 | 10/10 | yes | 0 |  |
| claude | B | 3 | 50.7 | 15 | — | 28 | 5889 | 347465 | 22479 | 369972 | 10/10 | yes | 0 | denied=7 |
| claude | C | 1 | 12.5 | 7 | — | 10 | 1185 | 86243 | 17865 | 104118 | 5/5 | yes | 0 |  |
| claude | C | 2 | 16.7 | 10 | — | 14 | 1586 | 139961 | 18378 | 158353 | 5/5 | yes | 0 |  |
| claude | C | 3 | 12.4 | 7 | — | 10 | 1163 | 86397 | 18067 | 104474 | 5/5 | yes | 0 |  |
| codex | A | 1 | 20.3 | 5 | 4 | 18488 | 512 | 76032 | 0 | 94520 | 3/3 | yes | 0 |  |
| codex | A | 2 | 24.0 | 6 | 5 | 18356 | 623 | 100736 | 0 | 119092 | 3/3 | yes | 0 |  |
| codex | A | 3 | 33.4 | 11 | 10 | 21824 | 902 | 174080 | 0 | 195904 | 3/3 | yes | 0 |  |
| codex | B | 1 | 24.8 | 4 | 3 | 18624 | 851 | 53120 | 0 | 71744 | 10/10 | yes | 0 |  |
| codex | B | 2 | 25.9 | 5 | 4 | 9254 | 855 | 62592 | 0 | 71846 | 10/10 | yes | 0 |  |
| codex | B | 3 | 25.7 | 5 | 4 | 9312 | 873 | 62592 | 0 | 71904 | 10/10 | yes | 0 |  |
| codex | C | 1 | 18.4 | 3 | 2 | 14673 | 384 | 66688 | 0 | 81361 | 5/5 | yes | 0 |  |
| codex | C | 2 | 22.2 | 4 | 3 | 32632 | 422 | 86016 | 0 | 118648 | 5/5 | yes | 0 |  |
| codex | C | 3 | 16.8 | 3 | 2 | 14293 | 296 | 66944 | 0 | 81237 | 5/5 | yes | 0 |  |

各回の結果 JSON は `bench/results/lite/` にある（`tool_breakdown`、`mcp_breakdown`、`web_targets`、`c_pages_opened` を含む）。生出力（`raw/`）は baseline と同じく、リポジトリには入れていない。

## Antigravity（`agy`）の追加測定（各課題 1 回、傾向確認）

段階 6 で、同じ 3 課題を Antigravity の CLI（`agy` 1.5.27、`gemini-4-neon-medium`）で baseline / lite 各 1 回、合計 6 回測った。条件の違い（サンドボックス、ワークスペース単位の MCP 設定、トークン・ターン数の数え方、会話履歴が残ること）は `bench/tasks.md` の「追加測定: Antigravity」にまとめた。ここまでの 36 回（Claude Code / Codex）の表と結論は変えていない。

### まとめ（opus）

- **n = 1 なので、差の大きさは言えない。** 上の Codex の 3 回の中央値でも、fastsh-lite を一度も呼ばないまま −16〜−30% 動いた。1 回ずつの比較は、それよりさらに揺れる。以下は「何を使ったか」の観察と、数字の傾向の記録として読む。
- **6 回とも完走し、正解した**（A 3/3、B 10/10、C 5/5）。権限の拒否（`denied_actions`）は 0 件。環境要因での取り直しも 0 回。
- **fastsh-lite を使ったのは課題 C の lite だけ。** 4 ページすべてを MCP `fetch` で 1 回ずつ取得した（`c_pages_opened` = 4/4）。Claude Code と同じく、毎回 `find`（`ok_or` / `swap_remove` / `default` / `binary`）を指定して該当箇所だけを取り、応答は 1 回 947〜1,555 文字と小さかった。課題 A / B の lite は MCP を 1 度も呼ばず、baseline と同じく組み込みの `run_command` などを使った。`digest` と `run_batch` は 6 回とも 0 回。
- **課題 C の baseline は、指定ページを 1 つも開いていない。** `search_web` を 4 回（ページの URL と答えの語を含む検索）呼んだだけで正解した。検索結果の中身は `stream-json` に載らないため、答えを検索結果から得たのか学習済みの知識から得たのかは、記録からは分からない。lite はページを実際に開いて確かめた分、所要時間 29.7 → 31.0 秒（+4%）、入力合計 38,447 → 50,351（+31%）と **増えた**。取得の範囲が違う（baseline 0 ページ、lite 4 ページ）ので、この差を fastsh-lite の効率とは比べられない。Claude Code で見えた「WebFetch の内部要約がなくなって大きく減る」形は、`agy` では元の取得方法がそもそも違うため、再現の対象にならなかった。
- **lite の 3 回とも、キャッシュなし入力が 8〜11k 増えた**（A 11,506 → 19,987、B 13,429 → 21,286、C 7,987 → 19,343）。MCP を呼ばなかった A / B でも増えているので、MCP ツールの定義・説明が毎回の入力に加わった分の可能性がある。ただしキャッシュ読みの量も回ごとに動いており（A 48,702 → 29,164 など）、n = 1 では切り分けられない。入力合計で見ると A −18%、B +1%、C +31%。
- **課題 C の lite では、ツール定義の読み込みに 2 回の呼び出しを使った。** `agy` は MCP ツールの定義を `~/.gemini/antigravity-cli/mcp/fastsh-lite/` に書き出し、モデルは `read_file` でそれ（`fetch.json` と `instructions.md`）を読んでから `fetch` を呼んだ。Claude Code の `ToolSearch` に近い手順で、ツール呼び出し 7 回のうち 2 回はこの分。

### 比較表（各 1 回、括弧内は baseline からの増減）

| 課題 | 所要時間(s) | ターン数 | ツール呼び出し | 入力 | 出力 | 思考 | キャッシュ読み | 入力合計 | 正解 | MCP 呼び出し |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A | 30.1 → 29.9（−1%） | 5 → 4 | 4 → 3 | 11,506 → 19,987 | 1,197 → 1,351 | 478 → 671 | 48,702 → 29,164 | 60,208 → 49,151（−18%） | 3/3 → 3/3 | 0 |
| B | 36.2 → 38.8（+7%） | 5 → 5 | 4 → 5 | 13,429 → 21,286 | 3,009 → 3,321 | 1,119 → 1,484 | 55,694 → 48,490 | 69,123 → 69,776（+1%） | 10/10 → 10/10 | 0 |
| C | 29.7 → 31.0（+4%） | 3 → 4 | 5 → 7 | 7,987 → 19,343 | 1,059 → 1,678 | 579 → 1,080 | 30,460 → 31,008 | 38,447 → 50,351（+31%） | 5/5 → 5/5 | `fetch` 4 |

- ツールの内訳（baseline → lite）: A `read_file` 1・`edit_file` 1・`run_command` 2 → `read_file` 1・`edit_file` 1・`run_command` 1。B `run_command` 3・`write_file` 1 → `run_command` 4・`write_file` 1。C `search_web` 4・`write_file` 1 → `read_file` 2・`call_mcp_tool` 4・`write_file` 1。
- キャッシュ書きは `agy` の出力に項目がないため記録なし。思考トークンは出力に含まれない別の値で、入力合計にも出力にも入れていない。
- Claude Code / Codex の表と直接は比べない。モデル、権限（`agy` はシェルがネットワークなしのサンドボックス）、トークンの数え方が違う。

### 測定条件

| 項目 | 内容 |
| --- | --- |
| CLI / モデル | `agy` 1.5.27、`gemini-4-neon-medium`（`init.model` でも同じ値を確認） |
| ランナー（`runner_commit`） | `84d87c8`（6 回すべて）。起点コミット・プロンプト・採点は段階 5 の lite と同じ。作業コピーは `archive-single-commit` |
| 実行順 | 課題ごとに baseline → lite を交互に、1 回ずつ直列（A → B → C） |
| 実行日時 | 2026-12-09 19:07Z〜19:11Z（JST 12-10 04:07〜04:11） |
| 取り直し | 0 回 |
| ユーザー設定ファイル | `~/.gemini/config/mcp_config.json` と `~/.gemini/antigravity-cli/settings.json` の sha256 が、測定前・各回の後で変化なし |
| 集計 | `python3 -I bench/summarize.py baseline` / `lite` の出力に `agy` の行が加わる（`summarize.py` は段階 6 で `agy` の集計に対応した） |

### 限界

1. **n = 1。** 1 回だけの差は、モデルの出力のばらつきや API の混み具合で簡単に入れ替わる。効果の有無を判断するには、課題ごとに複数回の測定が要る。
2. **課題 C の取得範囲がそろっていない。** baseline は指定ページを開かずに正解し、lite は 4 ページすべてを開いた。同じ作業量どうしの比較になっていない。
3. **会話履歴が残る。** `agy` は会話を `~/.gemini/antigravity-cli/conversations/` に保存し、無効にするオプションがない。測定の 6 回分（とスモークの数回分）がそこに残っている。手元の会話ログを集計するとき（1-a）は、この期間の `agy` の会話を除く必要がある。
4. **ネットワークの条件が Claude / Codex と違う。** `agy --sandbox` のシェルからは外に出られないため、`curl` での取得は baseline / lite とも成功し得ない。lite で `run_batch` 経由の取得を選んだ場合は MCP サーバー（サンドボックスの外）で動くので成功する。今回の 6 回ではこの経路は使われなかった。
5. 結果 JSON は `bench/results/{baseline,lite}/agy-{A,B,C}-1.json`。生出力（`raw/`）はリポジトリに入れていない。
