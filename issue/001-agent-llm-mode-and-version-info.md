# Agent の LLM モード追加と全コンポーネントのバージョン情報

- 作成日: 2026-12-20（2026-12-21 改訂: 対応ランタイムと互換性の前提を変更）
- 対象: `agent` / `manager` / `manager/static`（Web UI）/ `shared`
- 状態: **LLM モードの設計は廃止（2026-12-21）**。バージョン情報（§5・§7・§8.2・§9）は実装済み（未コミット）

> **方針変更**: LLM の使用状況は、Agent が各マシンで vLLM などを検出する方式をやめ、
> 研究室で運用している自作 LLM ルーターの使用状況 API（`api.md`）を Manager が取得する方式に変更した。
> 設計は [002-llm-router-usage.md](002-llm-router-usage.md) を参照。
>
> - 廃止: §1.1、§3 のうち LLM 関連、§4（Agent のモードとランタイム検出）、§6 の LLM 関連の型、§8.1、§10 のステップ 3・4、§11 の agent の LLM 関連のテスト、§12 の LLM 関連の質問
> - 有効: バージョン情報の設計一式。ただし `AgentInfo` から `mode` は外した（`build` のみ）
> - Agent は `--mode` を持たず、元の動作のまま。バージョン情報の送信だけが加わっている
> - 以下の本文は経緯として残してあり、廃止した部分は実装と一致しない

## 1. 背景と目的

研究室の計算機でローカル LLM が使われるようになったが、現在のダッシュボードでは CPU とメモリしか分からない。そのため「LLM がいま推論しているか」「どのモデルが VRAM を占有しているか」が見えない。また、Agent / Manager / Web UI の更新が各マシンにどこまで行き渡っているかを確認する手段もない。

本 Issue では次の4つを行う。

1. **Agent**: 動作モードを追加する。`llm` モードではローカル LLM の使用状況を収集して報告する。ランタイムは固定せず、その時点で動いているものを自動で検出する。
2. **Manager**: LLM メトリクスとバージョン情報を受け取って保持し、API で返す。
3. **Web UI**: LLM の使用状況を表示する。Agent / Manager / Web UI のバージョンを小さく表示する。
4. **バージョン情報**: 3つのコンポーネントがそれぞれバージョン情報を持ち、Manager に集約する。

### 1.1 対応ランタイムの範囲

| 区分 | ランタイム | 備考 |
|---|---|---|
| **本 Issue で対応** | **vLLM** | 現在使用中。構成が変わっても今後も使う可能性が高いので、最も手厚く対応する |
| **本 Issue で対応** | **strata** | 現在使用中。検出方法・API は要調査（§12） |
| **本 Issue で対応** | **muse-inference** | 現在使用中。検出方法・API は要調査（§12） |
| 今後対応 | Ollama, llama.cpp, SGLang, TGI, LM Studio, mlx_lm など | 本 Issue では実装しない。プローブを1つ追加するだけで対応できる設計にしておく（§4.5） |

対応していないランタイムが動いていても、`--llm-endpoint` で指定すれば汎用プローブ（§4.5）で最低限の情報を取る。

## 2. 現状の整理

| 項目 | 現状 | 該当箇所 |
|---|---|---|
| Agent のモード | なし（CPU、メモリ、上位ユーザーのみ） | `agent/src/main.rs` |
| サンプリング | 500ms ごとに `sys.refresh_all()` し、10 秒窓の平均を送信 | `MetricsAccumulator` (`agent/src/main.rs:62`) |
| 送信形式 | `MetricsReport { metrics, agent_version }` | `shared/src/lib.rs:40` |
| `agent_version` | Agent は送っているが、Manager は `report.metrics` だけを保存し、バージョンは捨てている | `manager/src/api/metrics.rs:24` |
| Manager のバージョン | clap の `--version` のみで、API からは取れない | `manager/src/main.rs` |
| Web UI のバージョン | なし | `manager/static/index.html` |
| Web UI の配信 | `CARGO_MANIFEST_DIR/static` を実行時にディスクから配信 | `manager/src/main.rs:82` |

## 3. 全体方針

- **互換性は「古い Agent → 最新の Manager」だけを保証する**（§9）。Manager と Web UI は常に最新版を使う運用なので、「新しい Agent → 古い Manager」や「古い Web UI」は考慮しない。
  - 古い Agent が送るデータに無いフィールドは、Manager 側で `#[serde(default)]` や `Option` で受ける。
  - Manager は常に Agent 以上のバージョンなので、Agent が送る `mode` や `runtime` の値はすべて Manager が知っている。したがって送信形式は Rust の enum にしてよい。念のため `#[serde(other)] Unknown` を用意し、想定外の値でもレポート全体を拒否しないようにする。
- **ランタイムの追加はプローブの追加だけで済むようにする**（§4.5）。検出・問い合わせ・集計の共通部分とランタイム固有部分を分離する。
- **ランタイムに依存しない「使用率」を定義する**: 共通の主指標は **稼働率（推論中だった時間の割合）** とし、tok/s、待ち行列、KV キャッシュ、VRAM といった補助指標は、取れる場合にだけ付ける（§4.3）。
- **LLM の収集が失敗しても、システムメトリクスの報告は止めない。**

## 4. Agent

### 4.1 モード

CLI に次のオプションを追加する。

| オプション | 既定値 | 説明 |
|---|---|---|
| `--mode <system\|llm>` | `system` | `system` は従来どおり。`llm` は従来の収集に LLM の使用状況を加える |
| `--llm-endpoint <[RUNTIME=]URL>` | なし（複数指定可） | 自動検出に加えて監視するエンドポイント。`vllm=http://127.0.0.1:8001` のようにランタイムを明示できる。省略時はフィンガープリントで判定し、判定できなければ汎用プローブを使う |
| `--llm-poll-interval-ms <MS>` | `1000` | LLM ランタイムへ問い合わせる間隔 |

- `llm` は `system` の上位互換とする。カードには CPU やメモリも表示するため。
- モード自体も「コレクタの集合」として実装する。将来 `gpu` モードなどを追加するときは、コレクタを足すだけで済むようにする。

### 4.2 ランタイムの自動検出

使われるランタイムが時期によって変わる前提なので、固定の設定は持たない。**報告窓（10 秒）ごとに検出し直す。**

検出は2段階で行い、どちらもランタイムごとのプローブ（§4.5）に処理を委ねる。

**(1) プロセスから候補を見つける**

既存の 500ms サンプリングで取得済みのプロセス一覧をそのまま使うので、追加コストはほぼない。登録されている各プローブの `match_process` にプロセス情報（名前、コマンドライン、実行ファイルのパス）を渡し、一致したものを候補とする。

| ランタイム | 判定条件 | 既定ポート |
|---|---|---|
| `vllm` | コマンドラインに `vllm serve`、または `vllm.entrypoints`（`python -m vllm.entrypoints.openai.api_server` など） | 8000 |
| `strata` | 要調査（§12） | 要調査 |
| `muse_inference` | 要調査（§12） | 要調査 |

- 検出した**ルートプロセスの子孫も同じインスタンスとして集計する**。vLLM ではエンジン（`VLLM::EngineCore`）やテンソル並列のワーカーが別プロセスになり、GPU を実際に使うのはこちらなので重要。strata と muse-inference も同様にプロセスツリーで集計する。
- 起動ユーザー名を記録する（既存の `get_username_for_uid` を流用）。誰が LLM を立ち上げているかが分かる。

**(2) エンドポイントを特定して API に問い合わせる**

- ポートは次の順で推定する: コマンドライン引数（`--port`、`--host`）→ プローブの既定ポート。
- Linux では、`/proc/<pid>/fd` のソケット inode と `/proc/net/tcp{,6}` の LISTEN を突き合わせればポートを確定できる。ただし Agent が root か同一ユーザーの場合に限られる。読めない場合は上の推定にフォールバックする。
- 推定したポートが本当にそのランタイムかを、各プローブの `fingerprint` で確認する（vLLM なら `/version` の応答や `vllm:` 接頭辞のメトリクスの有無）。
- 問い合わせ先は既定で **localhost のみ** とする。タイムアウトは 300ms 程度と短くし、失敗したエンドポイントは指数バックオフで再試行する。
- Docker などでプロセスが見えない場合は `--llm-endpoint` で指定してもらう。

### 4.3 「LLM 使用率」の定義

主指標は **稼働率 `busy_percentage`** とする。報告窓（10 秒）の中で行ったポーリング（1 秒ごと）のうち、「推論中」と判定された割合（0〜100%）である。

「推論中」かどうかは、取れる情報のうち信頼度の高いものから順に使って判定する。どの方法で判定したかは `busy_source` として一緒に送る。

| 優先 | `busy_source` | 判定方法 | 使える環境 |
|---|---|---|---|
| 1 | `requests` | API が返す実行中リクエスト数が 1 以上 | vLLM（`vllm:num_requests_running`）。strata / muse-inference は調査結果による |
| 2 | `gpu` | インスタンスのプロセス群の GPU 使用率が閾値（例: 10%）を超える | NVIDIA（NVML） |
| 3 | `cpu` | インスタンスのプロセス群の CPU 使用率が閾値（例: 1 コアの 50%）を超える | 全環境 |
| - | `none` | 判定できない | - |

- strata / muse-inference が実行中リクエスト数を返さない場合でも、優先 2・3 で稼働率は出せる。
- マシン単位の稼働率は、いずれかのインスタンスが推論中だったポーリングの割合とする。
- 閾値は定数で持ち、実機で確認してから調整する。

補助指標は、取れたときだけ送る。vLLM での取得元は次のとおり。

| 指標 | 算出方法 | vLLM での取得元 |
|---|---|---|
| ロード中のモデル | 最新値 | `/v1/models` |
| 実行中 / 待機中のリクエスト数 | 窓内の平均 | `/metrics` の `vllm:num_requests_running` / `vllm:num_requests_waiting` |
| 生成速度（tok/s） | 生成トークン累積カウンタの差分 ÷ 経過秒。カウンタのリセットを検出したらその区間は捨てる | `/metrics` の `vllm:generation_tokens_total` |
| KV キャッシュ使用率 | 窓内の平均 | `/metrics` の `vllm:kv_cache_usage_perc`（旧版は `vllm:gpu_cache_usage_perc`） |
| VRAM | 最新値 | NVML のプロセス別メモリ（プロセスツリー全体の合計） |
| ランタイムのバージョン | 最新値 | `/version` |

vLLM のメトリクス名はバージョンによって変わるため、候補となる名前を複数持っておき、どれも無ければ `None` とする。具体的な名前は実装時に、研究室で使っている vLLM の実際の出力で確認する。strata / muse-inference については調査後に同じ表を作る。

**安全性について**

- 読み取り専用のエンドポイントだけを呼ぶ。生成系の API（`/v1/completions`、`/v1/chat/completions` など）や、モデルのロードを引き起こす API は呼ばない。
- プロンプトや応答の内容は一切収集しない。

### 4.4 GPU

- NVIDIA は `nvml-wrapper` クレートを使う。このクレートは `libnvidia-ml.so` を実行時に動的ロードするので、GPU のないマシンでもビルドと起動ができる。依存は Linux に限定する。
  - デバイス単位で取るもの: 使用率、VRAM の使用量と総量
  - プロセス単位で取るもの: VRAM 使用量、SM 使用率。これらをインスタンスに紐付ける
- `nvidia-smi` を毎秒起動する方式は、プロセス生成のコストが大きいので採用しない。
- Apple Silicon と AMD は今後対応とする。GPU 取得部分も trait にしておき、後から実装を足せるようにする。

### 4.5 拡張可能な設計（プローブ）

ランタイム固有の処理は、すべて `RuntimeProbe` trait の実装に閉じ込める。共通部分（プロセスツリーの集約、ポート推定、バックオフ、稼働率の窓集計、GPU との紐付け）はプローブの外に置く。

```rust
/// ランタイムごとに1つ実装する
#[async_trait]
trait RuntimeProbe: Send + Sync {
    /// 送信される識別子（shared::LlmRuntime と対応）
    fn runtime(&self) -> LlmRuntime;

    /// プロセス情報からこのランタイムかどうかを判定する。一致すればポートの手がかりを返す
    fn match_process(&self, proc: &ProcessInfo) -> Option<ProcessMatch>;

    /// コマンドラインで指定されていない場合の既定ポート
    fn default_ports(&self) -> &[u16];

    /// エンドポイントが本当にこのランタイムかを確認する（--llm-endpoint で種類が省略された場合にも使う）
    async fn fingerprint(&self, http: &HttpClient, endpoint: &Url) -> bool;

    /// 1 回分のポーリング。取れない項目は None のままでよい
    async fn poll(&self, http: &HttpClient, endpoint: &Url) -> anyhow::Result<RuntimeSample>;
}

/// プローブが返す生のサンプル。窓集計（平均・差分）は共通部分が行う
struct RuntimeSample {
    runtime_version: Option<String>,
    models: Vec<LlmModel>,
    requests_running: Option<f64>,
    requests_waiting: Option<f64>,
    generation_tokens_total: Option<f64>, // 累積カウンタ。tok/s は共通部分で計算する
    kv_cache_ratio: Option<f64>,
}
```

- **新しいランタイムに対応する手順**: `runtimes/` にファイルを1つ追加して `RuntimeProbe` を実装し、`registry()` に1行登録し、`shared::LlmRuntime` に値を1つ追加する。共通部分と Manager・Web UI の変更は不要（Web UI はランタイム名の表示名を1つ足すだけ）。
- **汎用プローブ（`openai_compat`）**: `/v1/models` と `/metrics`（Prometheus 形式）を試し、取れたものだけを返す。どのプローブにも一致しないが `--llm-endpoint` で指定されたエンドポイントに使う。strata / muse-inference が OpenAI 互換 API を持つなら、まずこれを土台にして専用プローブを作る。
- 将来の拡張案（本 Issue では実装しない）: プロセス名のパターン、ポート、メトリクス名を TOML で定義できるようにし、再ビルドなしでランタイムを追加できるようにする。

### 4.6 モジュール構成

`main.rs`（393 行）が肥大化するので、次のように分割する。

```
agent/src/
  main.rs                # CLI、メインループ
  system.rs              # 既存の collect_metrics / calculate_user_resources /
                         # get_username_for_uid / MetricsAccumulator を移動
  llm/
    mod.rs               # LlmCollector: 検出、ポーリング、窓ごとの集計（ランタイム非依存）
    detect.rs            # プロセス一覧をプローブに渡して候補を作る、ポート推定、プロセスツリーの集約
    prometheus.rs        # Prometheus テキスト形式の最小パーサ（依存クレートは増やさない）
    gpu/
      mod.rs             # trait GpuSource
      nvml.rs            # NVIDIA（Linux）。それ以外の OS ではスタブ
    runtimes/
      mod.rs             # trait RuntimeProbe と registry()
      vllm.rs
      strata.rs
      muse_inference.rs
      openai_compat.rs   # 汎用プローブ
```

### 4.7 処理の流れ

```
メインループ（500ms）                          LLM タスク（tokio::spawn、1s）
────────────────────                         ──────────────────────────
sys.refresh_all()
collect_metrics() → MetricsAccumulator
llm.observe_processes(&sys) ──プロセス情報──▶ 各プローブで候補を判定し、エンドポイントを決定
  （llm モードのときだけ）                     （10 秒ごとに再検出）
                                             各エンドポイントを probe.poll()
                                             NVML で GPU の状態を取得
                                             LlmAccumulator に 1 サンプル追加
10 秒経過したら:
  metrics = acc.build_averaged_metrics()
  metrics.llm = llm.take_window()  ◀──────── 窓の集計結果を取り出してリセット
  POST /api/metrics/report
```

- `sysinfo::System` を持つのはメインループだけにし、二重にリフレッシュしない。
- LLM 側の状態は `Arc<Mutex<..>>` で共有する。ロックしている間は値をコピーするだけにする。
- HTTP の問い合わせはメインループとは別のタスクで行う。そのため、ランタイムの応答が遅くてもシステムメトリクスのサンプリングは遅れない。
- インスタンスの CPU 使用率は、`process.cpu_usage()`（1 コア = 100%）をコア数で割り、マシン全体に対する割合（0〜100）に正規化する。

## 5. バージョン情報

### 5.1 持たせる情報

```rust
// shared
pub struct BuildInfo {
    pub component: Component,       // agent | manager | webui
    pub version: String,            // "0.3.0"
    pub git_commit: Option<String>, // "b5836cb"
}
```

### 5.2 取得方法

| コンポーネント | `version` | `git_commit` |
|---|---|---|
| Agent | `CARGO_PKG_VERSION`（ワークスペース共通の版） | `shared/build.rs` で `git rev-parse --short HEAD` を実行し、定数として公開する。取れなければ `None`。環境変数 `RM_GIT_COMMIT` があれば、そちらを優先する |
| Manager | 同上 | 同上。clap の `--version` の出力にも含める |
| Web UI | `manager/static/version.js` の `window.RM_WEBUI_VERSION` | なし |

- `shared/build.rs` は `cargo:rerun-if-changed` で `.git/HEAD` と現在のブランチの ref ファイルを監視し、コミットが変わったら再ビルドされるようにする。
- **Web UI の版番号はワークスペースの版と揃える。** リリースのときは `Cargo.toml` と `version.js` の両方を上げる。上げ忘れを防ぐため、Manager のテストで `static/version.js` の値が `CARGO_PKG_VERSION` と一致することを検査する。

### 5.3 送信経路

| 送信元 → Manager | 経路 | タイミング |
|---|---|---|
| Agent | 既存の `POST /api/metrics/report` に `agent` フィールドを追加 | 報告のたび（10 秒ごと） |
| Web UI | 新規の `POST /api/webui/heartbeat` | ページの読み込み時と、その後 60 秒ごと |

Web UI の heartbeat は次の形とする。

```jsonc
// リクエスト
{ "client_id": "c7f1...",  // タブごとにランダム生成（sessionStorage）
  "build": { "component": "webui", "version": "0.3.0" } }

// レスポンス（ApiResponse.data）
{ "manager": { "component": "manager", "version": "0.3.0", "git_commit": "b5836cb" } }
```

- レスポンスで Manager のバージョンを返すので、Web UI は 1 回の往復で自分と Manager の両方のバージョンを把握できる。
- Manager は `client_id` ごとに最終受信時刻を保持し、5 分間受信がなければ破棄する。認証のない POST で状態が肥大化しないよう、件数の上限（例: 1000）も設ける。

## 6. 共有データモデル（shared）

```rust
pub struct MetricsReport {
    pub metrics: SystemMetrics,
    /// 旧 Agent（0.2.0）が送るフィールド。新 Agent は送らない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    /// 新 Agent が送る。旧 Agent は送らない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentInfo>,
}

pub struct AgentInfo {
    pub build: BuildInfo,
    pub mode: AgentMode,
}

#[serde(rename_all = "snake_case")]
pub enum AgentMode { System, Llm, #[serde(other)] Unknown }

pub struct SystemMetrics {
    // ...既存のフィールド...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm: Option<LlmMetrics>,      // llm モードのときだけ入る。旧 Agent は送らない
}

pub struct LlmMetrics {
    pub busy_percentage: Option<f64>, // マシン単位の稼働率
    pub instances: Vec<LlmInstance>,  // 空なら LLM は動いていない
    pub gpus: Vec<GpuUsage>,          // 取得できない環境では空
}

#[serde(rename_all = "snake_case")]
pub enum LlmRuntime {
    Vllm,
    Strata,
    MuseInference,
    OpenaiCompat,                     // 汎用プローブで取得したもの
    // 今後: Ollama, LlamaCpp, Sglang, ...
    #[serde(other)] Unknown,
}

#[serde(rename_all = "snake_case")]
pub enum BusySource { Requests, Gpu, Cpu, None }

pub struct LlmInstance {
    pub runtime: LlmRuntime,
    pub runtime_version: Option<String>,
    pub endpoint: Option<String>,     // "http://127.0.0.1:8000"
    pub pid: Option<u32>,             // ルートプロセスの PID
    pub username: Option<String>,     // 起動したユーザー
    pub models: Vec<LlmModel>,
    pub busy_percentage: Option<f64>,
    pub busy_source: BusySource,
    pub requests_running: Option<f64>,
    pub requests_waiting: Option<f64>,
    pub tokens_per_second: Option<f64>,
    pub kv_cache_percentage: Option<f64>,
    pub cpu_percentage: f64,          // マシン全体に対する割合（0〜100）
    pub memory_bytes: u64,
    pub vram_bytes: Option<u64>,
}

pub struct LlmModel {
    pub name: String,
    pub max_model_len: Option<u32>,   // vLLM の /v1/models が返す
}

pub struct GpuUsage {
    pub index: u32,
    pub name: String,
    pub utilization: Option<f64>,     // 0〜100
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    pub llm_memory_bytes: Option<u64>, // memory_used のうち LLM プロセスが使っている分
}

/// Manager から Web UI に返す型。SystemMetrics を flatten するので、既存の JSON の形は変わらない
pub struct MachineView {
    #[serde(flatten)]
    pub metrics: SystemMetrics,
    pub agent: AgentInfo,             // 旧 Agent の場合は agent_version から補完する（mode は system）
}
// AggregatedMetrics.machines の型を Vec<SystemMetrics> から Vec<MachineView> に変更する
```

- LLM 関連の型の `Option` フィールドにはすべて `#[serde(default)]` を付ける。ランタイムによって取れる項目が違うため。
- `LlmModel` は vLLM で取れる項目だけにしてある。strata / muse-inference や今後のランタイムで項目が増えたら `Option` で追加する。

**`llm` モードでのレポート例**（Web UI 開発時に `curl` で投げるテストデータとしても使う）:

```json
{
  "metrics": {
    "machine_id": "gpu01",
    "hostname": "gpu01",
    "cpu_usage": 45.2,
    "memory_usage": 38.0,
    "memory_used": 52000000000,
    "memory_total": 137000000000,
    "top_users": [],
    "timestamp": "2026-12-21T14:50:00Z",
    "llm": {
      "busy_percentage": 60.0,
      "instances": [{
        "runtime": "vllm",
        "runtime_version": "0.11.0",
        "endpoint": "http://127.0.0.1:8000",
        "pid": 1234,
        "username": "alice",
        "models": [{ "name": "Qwen/Qwen2.5-7B-Instruct", "max_model_len": 32768 }],
        "busy_percentage": 60.0,
        "busy_source": "requests",
        "requests_running": 1.4,
        "requests_waiting": 0.0,
        "tokens_per_second": 85.3,
        "kv_cache_percentage": 12.5,
        "cpu_percentage": 3.1,
        "memory_bytes": 4200000000,
        "vram_bytes": 21500000000
      }],
      "gpus": [{ "index": 0, "name": "NVIDIA RTX A6000",
                 "utilization": 78.0, "memory_used": 22000000000,
                 "memory_total": 51527024640, "llm_memory_bytes": 21500000000 }]
    }
  },
  "agent": {
    "build": { "component": "agent", "version": "0.3.0", "git_commit": "b5836cb" },
    "mode": "llm"
  }
}
```

## 7. Manager

### 7.1 状態

```rust
struct MachineRecord {
    history: VecDeque<SystemMetrics>, // 既存の Vec + remove(0) を置き換える
    agent: AgentInfo,                 // 最新の報告時点の Agent 情報
}

pub struct AppState {
    machines: HashMap<String, MachineRecord>,    // 旧 metrics
    webui_clients: HashMap<String, WebUiClient>, // client_id → { build, last_seen }
    build: BuildInfo,                            // Manager 自身の情報
    // ...ネットワーク関連は既存のまま
}
```

### 7.2 API

| メソッドとパス | 種別 | 内容 |
|---|---|---|
| `POST /api/metrics/report` | 変更 | `agent` を `MachineRecord.agent` に保存する。`agent` がなければ（旧 Agent）`agent_version` から補完し、mode は `system` とする。どちらもなければ version を `"unknown"` とする。`metrics.llm` はそのまま履歴に入る |
| `GET /api/metrics/latest` | 変更 | `machines[]` を `MachineView` にする。既存のフィールドは変わらず、`agent` と `llm` が増える |
| `GET /api/machines`、`GET /api/machines/:id` | 変更 | 同上 |
| `GET /api/version` | 新規 | Manager 自身の情報、各 Agent の情報（machine_id、version、mode、最終受信時刻、Manager より古いかどうか）、最近アクセスした Web UI の情報（version、件数、最終受信時刻）を返す |
| `POST /api/webui/heartbeat` | 新規 | §5.3 のとおり |
| `GET /health` | 変更 | `version` を追加する |

- Agent のバージョン比較には `semver` クレートを使う。パースできない値は「不明」として扱う。
- レポートの受信時に、LLM の要約（インスタンス数と稼働率）を debug レベルでログに出す。

## 8. Web UI

### 8.1 LLM の表示

`machine.llm` があるカードにだけ LLM セクションを表示する。位置はメモリと上位ユーザーの間とする。

```
┌──────────────────────────────────────────┐
│ gpu01                             Online │
│ ID: gpu01                                │
│ CPU    ███████░░░░░░░░░░░  45.2%         │
│ メモリ  ██████░░░░░░░░░░░░  38.0%         │
│ ─ LLM ────────────────────────────────── │
│ vLLM 0.11.0 · alice                      │
│   Qwen/Qwen2.5-7B-Instruct               │
│ 稼働率 ███████████░░░░░░░  60%            │
│ 85.3 tok/s · 実行 1.4 / 待ち 0 · KV 12%   │
│ GPU0 RTX A6000  78%   VRAM 20.5 / 48.0 GB│
│ ──────────────────────────────────────── │
│ 1 alice  CPU 30.1%  メモリ 20.0%          │
│ ...                                      │
│ 更新: 2026/12/21 23:50:00                │
│                       agent v0.3.0 · llm │ ← 小さく薄い文字
└──────────────────────────────────────────┘
```

- `llm.instances` が空の場合は「LLM: 停止中」と薄い文字で 1 行だけ表示する。
- `busy_source` が `requests` 以外のときは、「(推定:GPU)」「(推定:CPU)」と判定方法を添える。
- 値が `null` の項目は表示しない。ランタイムによって取れる項目が違うため。
- ランタイムの表示名は `RUNTIME_LABELS = { vllm: "vLLM", strata: "strata", muse_inference: "muse-inference", ... }` の対応表で持つ。未登録の値はそのまま表示する。
- フィルタ入力の検索対象にランタイム名とモデル名を加える（たとえば「qwen」で絞り込めるようにする）。

### 8.2 バージョンの表示

- 各カードの右下に `agent v0.3.0 · llm` を小さく薄い文字で表示する。
- **Agent が Manager より古い場合は色を変え**、`title` 属性で「Manager (v0.3.0) より古いバージョンです」と表示する。古い Agent が残っているマシンを見つけやすくするため。旧 Agent（0.2.0）は mode を送らないので `agent v0.2.0` とだけ表示する。
- ページ最下部の「自動更新: 10秒ごと」（`index.html:27`）の下に、`Manager v0.3.0 (b5836cb) · Web UI v0.3.0` を表示する。

## 9. 互換性

**前提: Manager と Web UI は常に最新版を使う。Agent だけは古いバージョンが残ることがある。**

| 組み合わせ | 対応 | 動作 |
|---|---|---|
| 旧 Agent (0.2.0) → 新 Manager | **保証する** | `agent` がないので `agent_version` から補完し、mode は `system` として扱う。LLM 情報はなし。Web UI では「古い Agent」として色付きで表示する |
| 新 Agent（今後の版も含む）→ 同じ版以上の Manager | **保証する** | Manager が Agent 以上の版なので、すべてのフィールドと enum 値を理解できる |
| 新 Agent → 旧 Manager | 考慮しない | 運用上発生しない。そのため新 Agent は `agent_version` を送らない |
| 旧 Web UI → 新 Manager | 考慮しない | 運用上発生しない |

- 今後 Agent に変更を加えるときも、**Manager は古い Agent のデータを受け取れること**を守る。フィールドの追加は `Option` + `#[serde(default)]` で行い、既存のフィールドの削除や意味の変更をする場合は Manager 側で旧形式を変換する。
- `shared` に、旧 Agent（0.2.0）の実際のレポート JSON をデシリアライズするテストを置き、今後の変更でも壊れないことを確認する。

## 10. 実装ステップ

段階ごとにマージできる単位に分ける。ステップ 1 と 2 は互いに独立している。

1. **バージョン情報**（規模: 小）
   - shared: `BuildInfo`、`AgentInfo`、`MachineView` を追加し、`build.rs` で git commit を取得する
   - agent: `agent` フィールドを送信する（mode は当面 `system` で固定）
   - manager: `MachineRecord`、`/api/version`、`/api/webui/heartbeat`、`/health` の変更
   - Web UI: `version.js`、heartbeat、カードとフッターのバージョン表示、古い Agent の強調表示
   - ワークスペースの版を `0.3.0` に上げる
2. **LLM のデータモデルと表示**（規模: 中）
   - shared: `LlmMetrics` などの型を追加する
   - manager: 受け取って保存し、返す（ほぼ素通し）
   - Web UI: LLM セクションを追加する。§6 のレポート例を `curl` で投げながら開発する
3. **Agent の LLM モード: 基盤と vLLM**（規模: 大）
   - `system.rs` への分割（挙動を変えないリファクタリングとして先に入れる）
   - `--mode`、`LlmCollector`、`RuntimeProbe` trait と registry、プロセスツリーの集約、CPU による稼働判定
   - Prometheus パーサ、vLLM プローブ、汎用プローブ（`openai_compat`）
   - NVML による GPU 情報の取得（Linux）
4. **strata / muse-inference プローブ**（規模: 中。§12 の調査結果しだい）
   - 調査結果をもとに `match_process`、既定ポート、`fingerprint`、`poll` を実装する
   - OpenAI 互換 API や Prometheus メトリクスがあれば、汎用プローブの処理を再利用する
5. **今後対応**（本 Issue の範囲外）
   - Ollama / llama.cpp / SGLang / TGI などのプローブ
   - Apple Silicon と AMD の GPU
   - TOML によるランタイム定義

## 11. テスト

- **shared**: 旧 Agent（0.2.0）のレポートと新 Agent のレポートがどちらもデシリアライズできること。未知の enum 値が `Unknown` になること
- **agent**
  - Prometheus パーサ: ラベル付きの行、コメント行、`NaN`、複数のラベルセットの合算
  - 各プローブの `match_process` の表駆動テスト（vLLM の起動方法のバリエーション、strata、muse-inference）
  - コマンドラインからのポート推定（`--port 8001`、`--port=8001`、`--host 0.0.0.0`）
  - vLLM プローブ: 実機から保存した `/metrics`・`/v1/models`・`/version` の応答をフィクスチャにして検証する（新旧のメトリクス名の両方）
  - 稼働率の窓集計と、カウンタがリセットされたときの tok/s
- **manager**
  - レポートを受信したとき `agent` が保存されること、旧形式のときに `agent_version` から補完されること
  - Agent のバージョン比較（Manager より古い・同じ・パース不能）
  - heartbeat が期限切れで破棄されること、件数の上限が効くこと
  - `static/version.js` の値と `CARGO_PKG_VERSION` が一致すること
- **手動確認**
  - vLLM を動かしているマシンで、`requests` による判定、tok/s、KV キャッシュ、VRAM が出ることを確認する
  - strata / muse-inference を動かしているマシンで、検出され、稼働率が上がることを確認する
  - 旧 Agent（0.2.0）を動かしたまま新 Manager に切り替え、そのマシンが「古い Agent」として表示されることを確認する
  - 実行中にランタイムを止めて別のランタイムを起動し、10〜20 秒以内に表示が切り替わることを確認する

## 12. 要確認事項

1. **strata と muse-inference の情報**: プローブを実装するために、次を教えてほしい（動いているマシンで `ps -ef` の該当行と、`curl` の結果があれば十分）。
   - 起動コマンド（プロセス名とコマンドライン）、起動の仕方（systemd / Docker / 手動）
   - 待ち受けポートと、ポートを指定する引数
   - HTTP API の種類（OpenAI 互換か）、`/metrics` や `/health` などの監視用エンドポイントの有無
   - 内部で vLLM など別のエンジンを使っているか（使っていれば、そのメトリクスを流用できる可能性がある）
2. **「使用率」の定義**: 本案では「推論中だった時間の割合（稼働率）」を主指標にし、GPU 使用率、VRAM、tok/s を補助指標にしている。GPU 使用率そのものを主指標にしたい、といった希望があれば変更する。
3. **`llm` モードでシステムメトリクスも送ってよいか**（上位互換とする案）。LLM の情報だけを報告するモードが必要か。
4. **Agent を実行するユーザー**: README の systemd の例では `User=monitor` になっている。この場合、他のユーザーのプロセスの `/proc/<pid>/fd` が読めないため、ポートは推定に頼ることになる。root で動かすかどうか。
5. **モデル名と起動ユーザー名の表示**: ダッシュボードは研究室内で共有するものとして、表示してよいか。
6. **Web UI の版番号を Agent / Manager と同じ番号で管理する運用**でよいか。

## 13. 既存コードで気づいた点（本 Issue の範囲外）

- `max_history: 288` のコメントは「48時間分」となっているが、10 秒間隔なら 48 分ぶんにしかならない（`manager/src/state.rs:41`）。
- 履歴の `Vec::remove(0)` は O(n) の処理になる（`manager/src/state.rs:58`）。本 Issue で `VecDeque` に置き換える。
- 静的ファイルのパスは `env!("CARGO_MANIFEST_DIR")` によってコンパイル時に埋め込まれる（`manager/src/main.rs:82`）。そのため、ビルドしたソースツリーが消えると Web UI が配信されなくなる。たとえば `cargo install` の後に `~/.cargo/git/checkouts` を掃除すると壊れる。バイナリへの埋め込み（`include_str!` / `rust-embed`）を別の Issue で検討したい。
- README の API の例に `disk_usage` などが載っているが、まだ実装されていない。
