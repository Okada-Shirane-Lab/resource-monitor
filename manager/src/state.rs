use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use shared::{AgentInfo, BuildInfo, Component, MachineView, SystemMetrics};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;

/// Web UI の heartbeat を保持する最大件数
const MAX_WEBUI_CLIENTS: usize = 1000;
/// この時間 heartbeat が無い Web UI は破棄する
const WEBUI_CLIENT_TTL_MINUTES: i64 = 5;

#[derive(Clone)]
pub struct NetworkConfig {
    pub subnet_prefix: String,
    pub mac_user_csv: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkGradeCount {
    pub grade: String,
    pub online: usize,
    pub offline: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct NetworkUsersSnapshot {
    pub grade_counts: Vec<NetworkGradeCount>,
}

/// LLM ルーターから取得した使用状況のキャッシュ。
/// ルーターの応答（schema_version 1）は加工せずそのまま Web UI へ渡す。
#[derive(Debug, Clone, Default, Serialize)]
pub struct LlmSnapshot {
    /// `--llm-router-url` が指定されているか
    pub configured: bool,
    /// `GET /usage`（現在の状態）
    pub usage: Option<serde_json::Value>,
    pub usage_fetched_at: Option<DateTime<Utc>>,
    /// 直近の `/usage` の取得エラー（成功すると消える）
    pub usage_error: Option<String>,
    /// `GET /usage/users?range=...`（range → 応答）
    pub users: BTreeMap<String, serde_json::Value>,
    pub users_fetched_at: Option<DateTime<Utc>>,
    pub users_error: Option<String>,
}

/// マシンごとの保持情報
struct MachineRecord {
    history: VecDeque<SystemMetrics>,
    /// 最新の報告時点のエージェント情報
    agent: AgentInfo,
}

#[derive(Debug, Clone)]
pub struct WebUiClient {
    pub build: BuildInfo,
    pub last_seen: DateTime<Utc>,
}

/// マネージャーのアプリケーション状態
pub struct AppState {
    /// マシンIDごとの履歴とエージェント情報
    machines: HashMap<String, MachineRecord>,
    /// Web UI クライアント（client_id → 情報）
    webui_clients: HashMap<String, WebUiClient>,
    /// マネージャー自身の情報
    build: BuildInfo,
    /// LLM ルーターの使用状況（キャッシュ）
    llm: LlmSnapshot,
    llm_router_url: Option<String>,
    /// メトリクスの最大保持数（マシンあたり）
    max_history: usize,
    /// ネットワーク走査設定
    network: NetworkConfig,
    /// ネットワークユーザー情報（キャッシュ）
    network_snapshot: NetworkUsersSnapshot,
}

impl AppState {
    pub fn new(network: NetworkConfig, llm_router_url: Option<String>) -> Self {
        Self {
            llm: LlmSnapshot {
                configured: llm_router_url.is_some(),
                ..Default::default()
            },
            llm_router_url,
            machines: HashMap::new(),
            webui_clients: HashMap::new(),
            build: BuildInfo::current(Component::Manager),
            max_history: 288, // 10秒間隔で約48分
            network,
            network_snapshot: NetworkUsersSnapshot::default(),
        }
    }

    /// メトリクスとエージェント情報を追加
    pub fn add_metrics(&mut self, metrics: SystemMetrics, agent: AgentInfo) {
        let record = self
            .machines
            .entry(metrics.machine_id.clone())
            .or_insert_with(|| MachineRecord {
                history: VecDeque::new(),
                agent: agent.clone(),
            });
        record.agent = agent;
        record.history.push_back(metrics);
        while record.history.len() > self.max_history {
            record.history.pop_front();
        }
    }

    fn view(record: &MachineRecord) -> Option<MachineView> {
        record.history.back().map(|m| MachineView {
            metrics: m.clone(),
            agent: record.agent.clone(),
        })
    }

    /// 最新のメトリクスを取得
    pub fn get_latest_metrics(&self) -> Vec<MachineView> {
        self.machines.values().filter_map(Self::view).collect()
    }

    /// 特定マシンの最新メトリクスを取得
    pub fn get_machine_latest(&self, machine_id: &str) -> Option<MachineView> {
        self.machines.get(machine_id).and_then(Self::view)
    }

    pub fn llm_router_url(&self) -> Option<&str> {
        self.llm_router_url.as_deref()
    }

    pub fn llm_snapshot(&self) -> LlmSnapshot {
        self.llm.clone()
    }

    pub fn set_llm_usage(&mut self, result: Result<serde_json::Value, String>) {
        match result {
            Ok(v) => {
                self.llm.usage = Some(v);
                self.llm.usage_fetched_at = Some(Utc::now());
                self.llm.usage_error = None;
            }
            Err(e) => self.llm.usage_error = Some(e),
        }
    }

    /// 失敗したときは前回の値を残す
    pub fn set_llm_users(&mut self, range: &str, result: Result<serde_json::Value, String>) {
        match result {
            Ok(v) => {
                self.llm.users.insert(range.to_string(), v);
                self.llm.users_fetched_at = Some(Utc::now());
                self.llm.users_error = None;
            }
            Err(e) => self.llm.users_error = Some(e),
        }
    }

    pub fn build(&self) -> &BuildInfo {
        &self.build
    }

    /// Web UI の heartbeat を記録する
    pub fn record_webui_heartbeat(&mut self, client_id: String, build: BuildInfo) {
        let now = Utc::now();
        let ttl = Duration::minutes(WEBUI_CLIENT_TTL_MINUTES);
        self.webui_clients.retain(|_, c| now - c.last_seen < ttl);

        if !self.webui_clients.contains_key(&client_id)
            && self.webui_clients.len() >= MAX_WEBUI_CLIENTS
        {
            // 上限に達したら最も古いものを捨てる
            if let Some(oldest) = self
                .webui_clients
                .iter()
                .min_by_key(|(_, c)| c.last_seen)
                .map(|(k, _)| k.clone())
            {
                self.webui_clients.remove(&oldest);
            }
        }
        self.webui_clients.insert(
            client_id,
            WebUiClient {
                build,
                last_seen: now,
            },
        );
    }

    /// 期限内の Web UI クライアント
    pub fn active_webui_clients(&self) -> Vec<WebUiClient> {
        let now = Utc::now();
        let ttl = Duration::minutes(WEBUI_CLIENT_TTL_MINUTES);
        self.webui_clients
            .values()
            .filter(|c| now - c.last_seen < ttl)
            .cloned()
            .collect()
    }

    /// 全マシンのエージェント情報（machine_id, agent, 最終受信時刻）
    pub fn agents(&self) -> Vec<(String, AgentInfo, DateTime<Utc>)> {
        self.machines
            .iter()
            .filter_map(|(id, r)| {
                r.history
                    .back()
                    .map(|m| (id.clone(), r.agent.clone(), m.timestamp))
            })
            .collect()
    }

    pub fn network_config(&self) -> &NetworkConfig {
        &self.network
    }

    pub fn set_network_snapshot(&mut self, snapshot: NetworkUsersSnapshot) {
        self.network_snapshot = snapshot;
    }

    pub fn network_snapshot(&self) -> NetworkUsersSnapshot {
        self.network_snapshot.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    
    fn metrics(id: &str) -> SystemMetrics {
        SystemMetrics {
            machine_id: id.into(),
            hostname: id.into(),
            cpu_usage: 0.0,
            memory_usage: 0.0,
            memory_used: 0,
            memory_total: 0,
            top_users: vec![],
            timestamp: Utc::now(),
        }
    }

    fn state() -> AppState {
        AppState::new(
            NetworkConfig {
                subnet_prefix: "0.0.0".into(),
                mac_user_csv: None,
            },
            None,
        )
    }

    #[test]
    fn stores_agent_info_and_limits_history() {
        let mut s = state();
        for _ in 0..400 {
            s.add_metrics(metrics("a"), AgentInfo::from_legacy(Some("0.2.0")));
        }
        assert_eq!(s.machines["a"].history.len(), 288);
        let v = s.get_machine_latest("a").unwrap();
        assert_eq!(v.agent.build.version, "0.2.0");
    }

    #[test]
    fn webui_clients_are_capped_and_expire() {
        let mut s = state();
        let b = BuildInfo::current(Component::Webui);
        for i in 0..(MAX_WEBUI_CLIENTS + 10) {
            s.record_webui_heartbeat(format!("c{i}"), b.clone());
        }
        assert_eq!(s.webui_clients.len(), MAX_WEBUI_CLIENTS);

        for c in s.webui_clients.values_mut() {
            c.last_seen = Utc::now() - Duration::minutes(10);
        }
        assert!(s.active_webui_clients().is_empty());
        s.record_webui_heartbeat("new".into(), b);
        assert_eq!(s.webui_clients.len(), 1);
    }
}
