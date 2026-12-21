use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// ユーザーのリソース使用情報
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserResourceUsage {
    /// ユーザー名
    pub username: String,
    /// CPU使用率（0-100）
    pub cpu_percentage: f64,
    /// メモリ使用率（0-100）
    pub memory_percentage: f64,
    /// 使用中のメモリ（バイト）
    pub memory_bytes: u64,
}

/// エージェントから報告されるシステムリソース情報
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemMetrics {
    /// マシンの一意識別子
    pub machine_id: String,
    /// マシンのホスト名
    pub hostname: String,
    /// CPU使用率（0-100）
    pub cpu_usage: f64,
    /// メモリ使用率（0-100）
    pub memory_usage: f64,
    /// 使用中のメモリ（バイト）
    pub memory_used: u64,
    /// 合計メモリ（バイト）
    pub memory_total: u64,
    /// リソース占有ユーザー上位3名
    pub top_users: Vec<UserResourceUsage>,
    /// レポート時刻
    pub timestamp: DateTime<Utc>,
}

/// エージェントからマネージャーへの報告リクエスト
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsReport {
    pub metrics: SystemMetrics,
    /// 旧エージェント（0.2.0）だけが送るフィールド。新エージェントは `agent` を送る
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
    /// 新エージェントが送る。旧エージェントは送らない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentInfo>,
}

/// マネージャーが保持する複数マシンのメトリクス
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatedMetrics {
    pub machines: Vec<MachineView>,
    pub last_updated: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// バージョン情報
// ---------------------------------------------------------------------------

/// ビルド時に埋め込まれた git コミット（取得できなければ None）
pub const GIT_COMMIT: Option<&str> = option_env!("RM_BUILD_GIT_COMMIT");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Agent,
    Manager,
    Webui,
    #[serde(other)]
    Unknown,
}

/// コンポーネントのバージョン情報
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub component: Component,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
}

impl BuildInfo {
    /// このクレートと同じワークスペース版・コミットの BuildInfo を作る
    pub fn current(component: Component) -> Self {
        Self {
            component,
            version: env!("CARGO_PKG_VERSION").to_string(),
            git_commit: GIT_COMMIT.map(str::to_string),
        }
    }
}

/// エージェントの情報
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub build: BuildInfo,
}

impl AgentInfo {
    /// 旧エージェントの `agent_version` から補完する
    pub fn from_legacy(version: Option<&str>) -> Self {
        Self {
            build: BuildInfo {
                component: Component::Agent,
                version: version.unwrap_or("unknown").to_string(),
                git_commit: None,
            },
        }
    }
}

/// マネージャーから Web UI に返すマシン情報。`SystemMetrics` を flatten するので既存の JSON の形は変わらない
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineView {
    #[serde(flatten)]
    pub metrics: SystemMetrics,
    pub agent: AgentInfo,
}

/// Web UI からの heartbeat リクエスト
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebUiHeartbeat {
    pub client_id: String,
    pub build: BuildInfo,
}

/// heartbeat のレスポンス
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub manager: BuildInfo,
}

/// API応答の標準フォーマット
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiResponse<T> {
    pub success: bool,
    pub data: Option<T>,
    pub error: Option<String>,
    pub timestamp: DateTime<Utc>,
}

impl<T> ApiResponse<T> {
    pub fn success(data: T) -> Self {
        Self {
            success: true,
            data: Some(data),
            error: None,
            timestamp: Utc::now(),
        }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            success: false,
            data: None,
            error: Some(msg.into()),
            timestamp: Utc::now(),
        }
    }
}

/// エラー型
#[derive(Debug, thiserror::Error)]
pub enum ResourceMonitorError {
    #[error("Network error: {0}")]
    NetworkError(String),
    #[error("Serialization error: {0}")]
    SerializationError(#[from] serde_json::Error),
    #[error("System error: {0}")]
    SystemError(String),
    #[error("Configuration error: {0}")]
    ConfigError(String),
}

pub type Result<T> = std::result::Result<T, ResourceMonitorError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// 0.2.0 の Agent が実際に送っていた形式
    const LEGACY_REPORT: &str = r#"{
      "metrics": {
        "machine_id": "m1", "hostname": "h1",
        "cpu_usage": 10.0, "memory_usage": 20.0,
        "memory_used": 1, "memory_total": 5,
        "top_users": [], "timestamp": "2026-12-01T00:00:00Z"
      },
      "agent_version": "0.2.0"
    }"#;

    #[test]
    fn legacy_report_deserializes() {
        let r: MetricsReport = serde_json::from_str(LEGACY_REPORT).unwrap();
        assert_eq!(r.agent_version.as_deref(), Some("0.2.0"));
        assert!(r.agent.is_none());
        let info = AgentInfo::from_legacy(r.agent_version.as_deref());
        assert_eq!(info.build.version, "0.2.0");
    }

    #[test]
    fn new_report_deserializes_and_unknown_component_is_tolerated() {
        let json = r#"{
          "metrics": {
            "machine_id": "m1", "hostname": "h1",
            "cpu_usage": 1.0, "memory_usage": 2.0,
            "memory_used": 1, "memory_total": 5,
            "top_users": [], "timestamp": "2026-12-01T00:00:00Z"
          },
          "agent": { "build": {"component": "future", "version": "0.3.0"} }
        }"#;
        let r: MetricsReport = serde_json::from_str(json).unwrap();
        let agent = r.agent.unwrap();
        assert_eq!(agent.build.component, Component::Unknown);
        assert_eq!(agent.build.version, "0.3.0");
    }

    #[test]
    fn machine_view_flattens() {
        let r: MetricsReport = serde_json::from_str(LEGACY_REPORT).unwrap();
        let view = MachineView {
            metrics: r.metrics,
            agent: AgentInfo::from_legacy(Some("0.2.0")),
        };
        let v = serde_json::to_value(&view).unwrap();
        assert_eq!(v["hostname"], "h1");
        assert_eq!(v["agent"]["build"]["version"], "0.2.0");
    }
}
