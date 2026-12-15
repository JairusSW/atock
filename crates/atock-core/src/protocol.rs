use crate::model::{HostSnapshot, Priority, Task, TaskSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Messages sent from `atock` CLI -> `atockd` over the local Unix socket (NDJSON lines).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientExecMsg {
    Enqueue {
        spec: TaskSpec,
    },
    Started {
        task_id: u64,
        child_pid: u32,
        child_pgid: u32,
        child_start_time: Option<u64>,
    },
    Heartbeat {
        task_id: u64,
        last_io_secs_ago: Option<u64>,
    },
    Finished {
        task_id: u64,
        exit_code: i32,
    },
    CancelSelf {
        task_id: u64,
    },
}

/// Messages sent from `atockd` -> `atock` CLI over the local Unix socket (NDJSON lines).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonExecMsg {
    Queued {
        task_id: u64,
        token: String,
        position: usize,
        wait_secs: u64,
        blocked_by: Option<String>,
        cooldown_secs: u64,
    },
    QueueUpdate {
        task_id: u64,
        position: usize,
        wait_secs: u64,
        blocked_by: Option<String>,
    },
    Grant {
        task_id: u64,
        token: String,
    },
    Cancelled {
        task_id: u64,
        reason: String,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitBgRequest {
    pub spec: TaskSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitBgResponse {
    pub task: Task,
    pub position: usize,
    pub wait_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetPriorityRequest {
    pub priority: Priority,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderQueueRequest {
    pub task_ids: Vec<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EditTaskRequest {
    pub description: Option<String>,
    pub category: Option<String>,
    pub priority: Option<Priority>,
    pub eta_secs: Option<u64>,
    pub cooldown_secs: Option<u64>,
    pub stall_timeout_secs: Option<u64>,
    /// `Some(true)` = force exclusive, `Some(false)` = allow parallel.
    pub exclusive: Option<bool>,
    /// Replace `--after` dependencies when `Some`.
    pub after: Option<Vec<u64>>,
    /// Replace `-r` resource locks when `Some`.
    pub resources: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelRequest {
    #[serde(default)]
    pub force: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseRequest {
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EtaQueryResponse {
    pub host: String,
    pub cwd: String,
    pub matching_running: Vec<Task>,
    pub matching_queued: Vec<TaskEtaRow>,
    pub new_task_eta: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskEtaRow {
    pub task: Task,
    pub position: usize,
    pub wait_secs: u64,
    pub est_start_at: chrono::DateTime<chrono::Utc>,
    pub est_finish_at: chrono::DateTime<chrono::Utc>,
    pub blocked_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerEventEnvelope {
    pub snapshot: HostSnapshot,
}
