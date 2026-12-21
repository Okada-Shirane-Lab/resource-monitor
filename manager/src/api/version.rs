use axum::{extract::State, Json};
use chrono::{DateTime, Utc};
use serde::Serialize;
use shared::{
    ApiResponse, BuildInfo, HeartbeatResponse, WebUiHeartbeat,
};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct AgentVersionEntry {
    pub machine_id: String,
    pub build: BuildInfo,
    pub last_seen: DateTime<Utc>,
    /// Manager より古い場合 true（比較できない場合は null）
    pub outdated: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct WebUiVersionEntry {
    pub build: BuildInfo,
    pub clients: usize,
    pub last_seen: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct VersionInfo {
    pub manager: BuildInfo,
    pub agents: Vec<AgentVersionEntry>,
    pub webui: Vec<WebUiVersionEntry>,
}

/// `agent` が `manager` より古ければ Some(true)。パースできなければ None
pub fn is_outdated(agent: &str, manager: &str) -> Option<bool> {
    let a = semver::Version::parse(agent).ok()?;
    let m = semver::Version::parse(manager).ok()?;
    Some(a < m)
}

/// 各コンポーネントのバージョン情報
pub async fn get_version(
    State(state): State<Arc<RwLock<AppState>>>,
) -> Json<ApiResponse<VersionInfo>> {
    let state = state.read().await;
    let manager = state.build().clone();

    let mut agents: Vec<AgentVersionEntry> = state
        .agents()
        .into_iter()
        .map(|(machine_id, agent, last_seen)| AgentVersionEntry {
            outdated: is_outdated(&agent.build.version, &manager.version),
            machine_id,
            build: agent.build,
            last_seen,
        })
        .collect();
    agents.sort_by(|a, b| a.machine_id.cmp(&b.machine_id));

    // Web UI はバージョンごとにまとめる
    let mut webui: Vec<WebUiVersionEntry> = Vec::new();
    for client in state.active_webui_clients() {
        match webui.iter_mut().find(|e| e.build == client.build) {
            Some(e) => {
                e.clients += 1;
                e.last_seen = e.last_seen.max(client.last_seen);
            }
            None => webui.push(WebUiVersionEntry {
                build: client.build,
                clients: 1,
                last_seen: client.last_seen,
            }),
        }
    }

    Json(ApiResponse::success(VersionInfo {
        manager,
        agents,
        webui,
    }))
}

/// Web UI からの heartbeat。レスポンスで Manager のバージョンを返す
pub async fn webui_heartbeat(
    State(state): State<Arc<RwLock<AppState>>>,
    Json(hb): Json<WebUiHeartbeat>,
) -> Json<ApiResponse<HeartbeatResponse>> {
    let mut state = state.write().await;
    state.record_webui_heartbeat(hb.client_id, hb.build);
    Json(ApiResponse::success(HeartbeatResponse {
        manager: state.build().clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outdated_comparison() {
        assert_eq!(is_outdated("0.2.0", "0.3.0"), Some(true));
        assert_eq!(is_outdated("0.3.0", "0.3.0"), Some(false));
        assert_eq!(is_outdated("unknown", "0.3.0"), None);
    }

    /// Web UI の版番号はワークスペースの版と揃える
    #[test]
    fn webui_version_matches_workspace() {
        let js = include_str!("../../static/version.js");
        assert!(
            js.contains(&format!("\"{}\"", env!("CARGO_PKG_VERSION"))),
            "static/version.js を Cargo.toml の version に合わせてください"
        );
    }
}
