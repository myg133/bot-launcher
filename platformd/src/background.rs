//! Background shell tasks with stdin control, persisted metadata, and log tails.

use crate::config::SandboxConfig;
use crate::sandbox;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, Mutex};
use uuid::Uuid;

const MAX_TAIL_BYTES: u64 = 32 * 1024;
const MAX_TAIL_CHARS: usize = 8000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRow {
    pub id: String,
    pub session_id: String,
    pub bot_id: Option<String>,
    pub command: String,
    pub pid: Option<i64>,
    pub status: String,
    pub exit_code: Option<i64>,
    pub log_path: String,
    pub workdir: Option<String>,
    pub pty: bool,
    pub recovered_from: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

enum TaskControl {
    Stdin(String),
    CloseStdin,
    Kill,
}

#[derive(Clone, Default)]
pub struct BackgroundManager {
    controls: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<TaskControl>>>>,
}

impl BackgroundManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn spawn_task(
        &self,
        pool: &SqlitePool,
        data_dir: &Path,
        workdir: &Path,
        session_id: &str,
        bot_id: Option<&str>,
        command: &str,
        sandbox_config: &SandboxConfig,
        pty: bool,
    ) -> Result<Value, String> {
        if command.trim().is_empty() {
            return Err("command 不能为空".into());
        }
        let id = format!("bg_{}", Uuid::new_v4().simple());
        let log_dir = data_dir.join("background");
        tokio::fs::create_dir_all(&log_dir)
            .await
            .map_err(|error| format!("创建后台任务目录失败: {error}"))?;
        tokio::fs::create_dir_all(workdir)
            .await
            .map_err(|error| format!("创建工作目录失败: {error}"))?;
        let log_path: PathBuf = log_dir.join(format!("{id}.log"));
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&log_path)
            .map_err(|error| format!("创建任务日志失败: {error}"))?;
        let log_err = log
            .try_clone()
            .map_err(|error| format!("复制任务日志句柄失败: {error}"))?;
        let prepared = sandbox::prepare_shell_command(sandbox_config, workdir, command, pty)?;
        let sandboxed = prepared.sandboxed;
        let mut command_builder = prepared.command;
        command_builder
            .stdin(Stdio::piped())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err))
            .kill_on_drop(true);
        let mut child = command_builder
            .spawn()
            .map_err(|error| format!("启动后台命令失败: {error}"))?;
        let pid = child.id().map(|value| value as i64);
        let stdin = child.stdin.take();
        let now = chrono::Utc::now()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let insert = sqlx::query(
            "INSERT INTO background_tasks(id, session_id, bot_id, command, pid, status, \
             exit_code, log_path, workdir, pty, created_at, finished_at) \
             VALUES(?,?,?,?,?,?,?,?,?,?,?,NULL)",
        )
        .bind(&id)
        .bind(session_id)
        .bind(bot_id)
        .bind(command)
        .bind(pid)
        .bind("running")
        .bind(None::<i64>)
        .bind(log_path.to_string_lossy().to_string())
        .bind(workdir.to_string_lossy().to_string())
        .bind(if pty { 1_i64 } else { 0 })
        .bind(&now)
        .execute(pool)
        .await;
        if let Err(error) = insert {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(format!("保存后台任务失败: {error}"));
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<TaskControl>();
        self.controls.lock().await.insert(id.clone(), tx);
        let controls = self.controls.clone();
        let pool_clone = pool.clone();
        let id_clone = id.clone();
        tokio::spawn(async move {
            let mut stdin = stdin;
            let mut rx_open = true;
            let mut killed = false;
            let exit = loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(80)) => {}
                    control = rx.recv(), if rx_open => {
                        match control {
                            Some(TaskControl::Stdin(text)) => {
                                if let Some(stdin) = stdin.as_mut() {
                                    if let Err(error) = stdin.write_all(text.as_bytes()).await {
                                        eprintln!("后台任务 {id_clone} 写入 stdin 失败: {error}");
                                    }
                                    let _ = stdin.flush().await;
                                }
                            }
                            Some(TaskControl::CloseStdin) => {
                                stdin.take();
                            }
                            Some(TaskControl::Kill) => {
                                killed = true;
                                let _ = child.kill().await;
                            }
                            None => {
                                rx_open = false;
                            }
                        }
                    }
                }
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) => {}
                    Err(error) => {
                        eprintln!("检查后台任务 {id_clone} 状态失败: {error}");
                        break None;
                    }
                }
            };
            let (status, exit_code) = if killed {
                ("killed", exit.and_then(|status| status.code()).map(i64::from))
            } else {
                match exit {
                    Some(status) => (
                        if status.success() { "completed" } else { "failed" },
                        status.code().map(i64::from),
                    ),
                    None => ("lost", None),
                }
            };
            let finished = chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let update = sqlx::query(
                "UPDATE background_tasks SET status = ?, exit_code = ?, finished_at = ? \
                 WHERE id = ? AND status = 'running'",
            )
            .bind(status)
            .bind(exit_code)
            .bind(&finished)
            .bind(&id_clone)
            .execute(&pool_clone)
            .await;
            if let Err(error) = update {
                eprintln!("更新后台任务 {id_clone} 状态失败: {error}");
            }
            controls.lock().await.remove(&id_clone);
        });
        Ok(json!({
            "ok": true,
            "taskId": id,
            "pid": pid,
            "status": "running",
            "sandboxed": sandboxed,
            "pty": pty
        }))
    }

    pub async fn write_stdin(
        &self,
        task_id: &str,
        text: &str,
        close: bool,
    ) -> Result<(), String> {
        let guard = self.controls.lock().await;
        let Some(sender) = guard.get(task_id) else {
            return Err("任务未在运行，无法写入 stdin".into());
        };
        if !text.is_empty() {
            sender
                .send(TaskControl::Stdin(text.to_string()))
                .map_err(|_| "任务已结束".to_string())?;
        }
        if close {
            sender
                .send(TaskControl::CloseStdin)
                .map_err(|_| "任务已结束".to_string())?;
        }
        Ok(())
    }

    pub async fn kill(&self, task_id: &str) -> Result<bool, String> {
        let guard = self.controls.lock().await;
        let Some(sender) = guard.get(task_id) else {
            return Ok(false);
        };
        sender
            .send(TaskControl::Kill)
            .map_err(|_| "发送终止指令失败".to_string())?;
        Ok(true)
    }

    pub async fn stop_all(&self) {
        let senders: Vec<_> = {
            let guard = self.controls.lock().await;
            guard.values().cloned().collect()
        };
        for sender in senders {
            let _ = sender.send(TaskControl::Kill);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

pub async fn migrate(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let statements = [
        "CREATE TABLE IF NOT EXISTS background_tasks(\
            id TEXT PRIMARY KEY, session_id TEXT NOT NULL, bot_id TEXT,\
            command TEXT NOT NULL, pid INTEGER, status TEXT NOT NULL DEFAULT 'running',\
            exit_code INTEGER, log_path TEXT NOT NULL, created_at TEXT NOT NULL,\
            finished_at TEXT)",
        "CREATE INDEX IF NOT EXISTS idx_background_tasks_session \
         ON background_tasks(session_id, created_at)",
    ];
    for statement in statements {
        sqlx::query(statement).execute(pool).await?;
    }
    Ok(())
}

pub async fn mark_interrupted(pool: &SqlitePool) -> Result<u64, sqlx::Error> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let result = sqlx::query(
        "UPDATE background_tasks SET status = 'lost', finished_at = ? WHERE status = 'running'",
    )
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

fn task_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<TaskRow, sqlx::Error> {
    Ok(TaskRow {
        id: row.try_get("id")?,
        session_id: row.try_get("session_id")?,
        bot_id: row.try_get("bot_id")?,
        command: row.try_get("command")?,
        pid: row.try_get("pid")?,
        status: row.try_get("status")?,
        exit_code: row.try_get("exit_code")?,
        log_path: row.try_get("log_path")?,
        workdir: row.try_get("workdir").ok().flatten(),
        pty: row.try_get::<i64, _>("pty").map(|v| v != 0).unwrap_or(false),
        recovered_from: row.try_get("recovered_from").ok().flatten(),
        created_at: row.try_get("created_at")?,
        finished_at: row.try_get("finished_at")?,
    })
}

pub async fn get_task(pool: &SqlitePool, id: &str) -> Result<Option<TaskRow>, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM background_tasks WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(task_from_row).transpose()
}

pub async fn list_tasks(
    pool: &SqlitePool,
    session_id: Option<&str>,
    limit: i64,
) -> Result<Vec<TaskRow>, sqlx::Error> {
    let session = session_id.unwrap_or("");
    let limit = limit.clamp(1, 100);
    let rows = sqlx::query(
        "SELECT * FROM background_tasks WHERE (? = '' OR session_id = ?) \
         ORDER BY created_at DESC, rowid DESC LIMIT ?",
    )
    .bind(session)
    .bind(session)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    rows.iter().map(task_from_row).collect()
}

fn read_tail_sync(path: &Path) -> (String, bool) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return (String::new(), false);
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let truncated = len > MAX_TAIL_BYTES;
    if truncated {
        let _ = file.seek(SeekFrom::End(-(MAX_TAIL_BYTES as i64)));
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return (String::new(), truncated);
    }
    let text = String::from_utf8_lossy(&bytes).to_string();
    let chars: Vec<char> = text.chars().collect();
    let char_truncated = chars.len() > MAX_TAIL_CHARS;
    let output = if char_truncated {
        chars[chars.len() - MAX_TAIL_CHARS..].iter().collect()
    } else {
        text
    };
    (output, truncated || char_truncated)
}

pub async fn task_view(
    pool: &SqlitePool,
    id: &str,
    tail: bool,
) -> Result<Option<Value>, sqlx::Error> {
    let Some(task) = get_task(pool, id).await? else {
        return Ok(None);
    };
    let mut value = serde_json::to_value(&task).unwrap_or_else(|_| json!({}));
    if tail {
        let log_path = task.log_path.clone();
        let (output, truncated) = tokio::task::spawn_blocking(move || {
            read_tail_sync(Path::new(&log_path))
        })
        .await
        .unwrap_or_else(|_| (String::new(), false));
        if let Some(object) = value.as_object_mut() {
            object.insert("output".into(), json!(output));
            object.insert("outputTruncated".into(), json!(truncated));
        }
    }
    Ok(Some(value))
}
