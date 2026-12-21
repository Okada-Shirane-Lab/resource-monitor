//! LLM ルーター（自作）の使用状況 API を定期的に取得してキャッシュし、Web UI に渡す。
//!
//! - `GET /usage` を 5 秒ごと（現在の混雑・稼働中のリクエスト・GPU）
//! - `GET /usage/users?range=...` を 60 秒ごと（利用者別の集計）
//!
//! Web UI を何枚開いてもルーターへの問い合わせは増えない。
//! ルーターの応答は加工せず JSON のまま保持する（本文・プロンプトは元々含まれない）。

use axum::{extract::State, Json};
use serde_json::Value;
use shared::ApiResponse;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{info, warn};

use crate::state::{AppState, LlmSnapshot};

const USAGE_INTERVAL: Duration = Duration::from_secs(5);
/// `/usage/users` は USAGE_INTERVAL のこの倍数ごと（= 60 秒）
const USERS_EVERY_N_TICKS: u64 = 12;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// 対応するルーター API のバージョン
const SUPPORTED_SCHEMA_VERSION: i64 = 1;
/// Web UI が切り替えて表示する期間
pub const USER_RANGES: [&str; 3] = ["today", "7d", "month"];

/// `GET /api/llm`
pub async fn get_llm(
    State(state): State<Arc<RwLock<AppState>>>,
) -> Json<ApiResponse<LlmSnapshot>> {
    let snapshot = state.read().await.llm_snapshot();
    Json(ApiResponse::success(snapshot))
}

/// `--llm-router-url` を検証し、末尾の `/` を除く
pub fn normalize_router_url(url: &str) -> anyhow::Result<String> {
    let trimmed = url.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        anyhow::bail!("--llm-router-url は http:// または https:// で始めてください: {url}");
    }
    Ok(trimmed.to_string())
}

/// ルーターの応答が対応するバージョンのものかを確認する
fn check_schema(value: &Value) -> Result<(), String> {
    match value.get("schema_version").and_then(Value::as_i64) {
        Some(SUPPORTED_SCHEMA_VERSION) => Ok(()),
        Some(other) => Err(format!(
            "未対応の schema_version です: {other}（対応: {SUPPORTED_SCHEMA_VERSION}）"
        )),
        None => Err("schema_version がありません（LLM ルーターの URL か確認してください）".into()),
    }
}

async fn fetch(client: &reqwest::Client, base: &str, path_and_query: &str) -> Result<Value, String> {
    let response = client
        .get(format!("{base}{path_and_query}"))
        .send()
        .await
        .map_err(|e| format!("接続できません: {}", short_error(e)))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("JSON として読めません: {}", short_error(e)))?;
    check_schema(&value)?;
    Ok(value)
}

/// reqwest のエラーから URL を除いた短い説明を作る
fn short_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "タイムアウト".to_string()
    } else if e.is_connect() {
        "接続拒否または到達不能".to_string()
    } else {
        e.without_url().to_string()
    }
}

/// 1 回分の取得。`with_users` のときは利用者別の集計も取る
pub async fn poll_once(
    state: &Arc<RwLock<AppState>>,
    client: &reqwest::Client,
    base: &str,
    with_users: bool,
) {
    let usage = fetch(client, base, "/usage").await;
    log_transition(state, "usage", &usage).await;
    state.write().await.set_llm_usage(usage);

    if with_users {
        for range in USER_RANGES {
            let users = fetch(client, base, &format!("/usage/users?range={range}")).await;
            log_transition(state, &format!("usage/users?range={range}"), &users).await;
            state.write().await.set_llm_users(range, users);
        }
    }
}

/// 取得できなくなったとき・復旧したときだけログに出す（5 秒ごとに同じ警告を出さない）
async fn log_transition(state: &Arc<RwLock<AppState>>, what: &str, result: &Result<Value, String>) {
    let snapshot = state.read().await.llm_snapshot();
    let previous_error = if what == "usage" {
        snapshot.usage_error
    } else {
        snapshot.users_error
    };
    match (result, previous_error) {
        (Err(e), None) => warn!("LLM router {what}: 取得に失敗しました: {e}"),
        (Ok(_), Some(_)) => info!("LLM router {what}: 取得できるようになりました"),
        _ => {}
    }
}

pub async fn run_llm_collector(state: Arc<RwLock<AppState>>) {
    let Some(base) = state.read().await.llm_router_url().map(str::to_string) else {
        return;
    };
    info!("LLM router polling enabled");
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .no_proxy()
        .build()
        .expect("failed to build HTTP client");

    let mut tick: u64 = 0;
    let mut interval = tokio::time::interval(USAGE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        poll_once(&state, &client, &base, tick % USERS_EVERY_N_TICKS == 0).await;
        tick += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::NetworkConfig;
    use axum::{routing::get, Router};
    use serde_json::json;

    fn state(url: &str) -> Arc<RwLock<AppState>> {
        Arc::new(RwLock::new(AppState::new(
            NetworkConfig {
                subnet_prefix: "0.0.0".into(),
                mac_user_csv: None,
            },
            Some(url.to_string()),
        )))
    }

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[test]
    fn normalizes_url() {
        assert_eq!(normalize_router_url(" http://h:8000/ ").unwrap(), "http://h:8000");
        assert!(normalize_router_url("h:8000").is_err());
    }

    #[test]
    fn checks_schema_version() {
        assert!(check_schema(&json!({"schema_version": 1})).is_ok());
        assert!(check_schema(&json!({"schema_version": 2})).unwrap_err().contains("2"));
        assert!(check_schema(&json!({"status": "ok"})).is_err());
    }

    #[tokio::test]
    async fn caches_usage_and_users_and_keeps_old_users_on_failure() {
        let app = Router::new()
            .route("/usage", get(|| async { Json(json!({"schema_version": 1, "router": {"in_flight": 2}})) }))
            .route(
                "/usage/users",
                get(|axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    Json(json!({"schema_version": 1, "range": q["range"], "users": []}))
                }),
            );
        let base = serve(app).await;
        let st = state(&base);

        poll_once(&st, &client(), &base, true).await;
        let snap = st.read().await.llm_snapshot();
        assert!(snap.configured);
        assert_eq!(snap.usage.unwrap()["router"]["in_flight"], 2);
        assert!(snap.usage_error.is_none());
        assert_eq!(snap.users.len(), USER_RANGES.len());
        assert_eq!(snap.users["7d"]["range"], "7d");

        // ルーターが止まった: 前回の値は残り、エラーが付く
        let dead = "http://127.0.0.1:1".to_string();
        poll_once(&st, &client(), &dead, true).await;
        let snap = st.read().await.llm_snapshot();
        assert!(snap.usage.is_some());
        assert!(snap.usage_error.is_some());
        assert_eq!(snap.users.len(), USER_RANGES.len());
        assert!(snap.users_error.is_some());
    }

    #[tokio::test]
    async fn rejects_wrong_service() {
        let app = Router::new().route("/usage", get(|| async { Json(json!({"hello": "world"})) }));
        let base = serve(app).await;
        let st = state(&base);
        poll_once(&st, &client(), &base, false).await;
        let snap = st.read().await.llm_snapshot();
        assert!(snap.usage.is_none());
        assert!(snap.usage_error.unwrap().contains("schema_version"));
    }
}
