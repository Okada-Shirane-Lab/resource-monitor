# LLM ルーターの使用状況を Manager が取得して Web UI に表示する

- 作成日: 2026-12-21
- 対象: `manager` / `manager/static`（Web UI）
- 状態: 実装済み（未コミット）
- 前提: ルーターの API 仕様は `api.md`（社内の構成情報を含むため、リポジトリには含めていない）（`schema_version: 1`）。001 の Agent LLM モードは廃止した

## 1. 背景と方針

LLM の使用状況は、各マシンの Agent ではなく、研究室で運用している自作 LLM ルーターが一括して持っている。ルーターは `:8000` に使用状況 API（`GET /usage...`）を持ち、混雑・利用者別の集計・GPU を返す。

そこで次の方針にした。

- **Agent は変更しない**（LLM モードは作らない）。
- **Manager がルーターを定期的に取得してキャッシュし、Web UI へ渡す。**

ブラウザからルーターを直接呼ばず Manager を経由させる理由は次のとおり。

- Web UI をいくつ開いても、ルーターへの問い合わせが増えない。
- ルーターの公開先（LAN と Tailscale）に、閲覧者のブラウザから届くとは限らない。
- 取得に失敗したときも、前回の値を残して画面に出せる。

## 2. 構成

```text
LLM ルーター :8000
  GET /usage                    ◀── Manager（5 秒ごと）
  GET /usage/users?range=today  ◀── Manager（60 秒ごと）
  GET /usage/users?range=7d     ◀──   〃
  GET /usage/users?range=month  ◀──   〃
                                       │ AppState.llm にそのまま保持
Web UI ── GET /api/llm（5 秒ごと）─────▶ Manager
```

## 3. Manager

### 3.1 設定

| オプション | 説明 |
|---|---|
| `--llm-router-url <URL>` | ルーターのURL（例: `http://llm-router-host:8000`）。`http://` か `https://` で始める。未指定なら取得も表示もしない |

### 3.2 取得（`manager/src/api/llm.rs`）

- `/usage` は 5 秒ごと。ルーターの集計間隔（5 秒）と同じで、画面もこの間隔で更新する。
- `/usage/users` は 60 秒ごとに `today`・`7d`・`month` の3つを取る。利用者別の集計は変化が遅いため。
- タイムアウトは 3 秒。プロキシは使わない。
- **ルーターの応答は加工せず JSON のまま保持する**（`serde_json::Value`）。型を持たないので、ルーター側が項目を足しても Manager は変更が要らない。
- `schema_version` が 1 でない応答は捨てて、エラーとして記録する。URL の間違い（別のサービスに繋がっている）にも気づける。
- 失敗したときは前回の値を残し、エラーを記録する。成功すると、エラーは消える。
- 取得できなくなったとき・復旧したときだけログに出す（5 秒ごとに同じ警告を出さない）。
- ルーターの応答には、質問の本文・プロンプト・回答は含まれない（`api.md` の決定事項）。Manager も保存しない。

### 3.3 API

`GET /api/llm`

```jsonc
{
  "configured": true,
  "usage": { /* GET /usage の応答 */ },
  "usage_fetched_at": "2026-12-21T07:05:22Z",
  "usage_error": null,              // 直近の取得に失敗していれば理由
  "users": { "today": {…}, "7d": {…}, "month": {…} },   // GET /usage/users の応答
  "users_fetched_at": "...",
  "users_error": null
}
```

## 4. Web UI

マシンのカードの上に「LLM 利用状況」のパネルを置く。`configured: false` のときは出さない。

- **モデルごとのカード**: 同時処理（実行中 / 枠、待ち件数。文字のみで棒グラフなし）、tok/s、実行中のリクエスト（利用者・タスク・フェーズ・経過時間。5 件まで）。
- **GPU・VRAM・メモリ**: 計算機のカードの CPU・メモリと同じ表示（ラベル + 小数 1 桁の % + 棒グラフ + 補足の文字）。GPU は GPU 名をラベルにして、補足に電力・温度。VRAM とメモリは補足に「使用量 / 総量」。
- **利用者別**: 今日 / 一週間 / 今月 を切り替える。件数、入力、出力、占有時間、割合。
  - `orion`（サービス利用者）は「サービス」のタグを付ける。タスクの内訳と、その人のチャットから発生した裏の処理の件数は、行にカーソルを置いたときに出す。
  - 識別できなかった件数と、拒否した件数は、0 でなければ表の下に出す。
- **概算値**: トークン数が概算のときは `~` を付ける。
- **注記**（`api.md` の指示どおり）: Qwen の入力トークンにはキャッシュの再利用分が含まれること、占有時間は混んでいると長くなること。
- **警告**:
  - Manager がルーターに接続できない、または最後の取得から 30 秒以上経っている → 「ルーターに接続できません（最後の取得: …）」
  - ルーターの `collected_at` が `interval_s` の 3 倍以上古い → 「ルーターの集計が止まっています」（`api.md` の指示）
- 文字の基準サイズは、計算機のカード一帯（`#content.loading` の `font-size: 1.2em`）と共有する（`.loading, .llm-scale` の 1 か所で定義）。LLM パネルは `llm-scale` を付ける。
- 文字サイズや色は新しく指定せず、既存のクラスを再利用する（`network-section`・`network-title`・`machine-card`・`machine-header`・`machine-name`・`status`・`metric`・`metric-label`・`metric-bar`・`user-card`・`user-stats`・`memory-details`・`timestamp`・`error-message`・`network-user-name`・`network-user-grade`）。LLM 用の CSS は配置とバーの色だけ。
- ルーターから来た文字列（ユーザー名など）はすべてエスケープして表示する。

## 5. Agent

- **LLM モードと vLLM の検出は削除した。**（git で `HEAD` の状態に戻した）
- 残しているのはバージョン情報の送信（001 の §5）だけ。`MetricsReport.agent` に `{ build: { component, version, git_commit } }` を付ける。
- 元からあった問題を 1 つ直した。`--manager-url` と `--machine-id` が同じ短縮形 `-m` を使っていて、デバッグビルドが起動時に panic していた。そのため `--machine-id` の `-m` を廃止した。

## 6. テスト

- `manager`（自動）: URL の検証、`schema_version` の検証、取得とキャッシュ、ルーター停止時に前回の値が残ること、別のサービスに繋がったときの拒否。偽のルーターを `axum` で立てて検証する。
- 手動: `api.md` の応答例に沿った偽のルーターを立てて、Web UI の表示、期間の切り替え、停止時の警告、ユーザー名のエスケープを確認した。
- **実際のルーターとの接続は未確認。**

## 7. 要確認・今後

1. 実際のルーターの URL（`--llm-router-url`）。ルーターは LAN と Tailscale の 2 つのアドレスで公開されている（`:8000`）。Manager からどちらが届くか。
2. 利用者別の表示期間（今日 / 一週間 / 今月）で足りるか。`today` と `month` はルーターが日本時間で区切る。
3. 履歴（`/usage/history`）、最近のリクエスト（`/usage/requests`）、拒否の詳細（`/usage/rejections`）は取得していない。グラフや詳細が必要になったら追加する。
4. 取得した情報は、ルーターを経由せず Manager の再起動で消える（ルーター側の SQLite に残っているので、再取得すれば戻る）。
5. 利用者別の値は、Manager の Web UI を開ける人なら誰でも見られる。ルーターの API と同じ公開範囲（LAN と Tailscale）で、`api.md` でも受け入れている。
