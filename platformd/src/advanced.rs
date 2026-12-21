//! Extended platform capabilities (full PiBot capability suite).
//!
//! This module owns the additional schemas, tools, HTTP routes and schedulers
//! introduced by the phased roadmap. Existing core behavior stays in main.rs.

use crate::tools::{db_err, ToolContext, ToolDef};
use crate::{db_error, new_id, AppError, AppState};
use agent_sidecar_contracts::{Error, TrustLevel};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{LazyLock, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

mod acp;
mod attachments;
mod auto_checks;
mod calendar;
mod channels;
mod collaboration;
mod connectors;
mod contacts;
mod embedding;
mod group_plans;
mod media;
mod memory;
mod monitors;
mod plugins;
mod providers;
mod remote;
mod routes;
mod schema;
mod secrets;
mod skills;
mod startup;
mod tasks;
mod tool_defs;
mod tool_exec;
mod transfer;
mod work_locations;

use acp::*;
use attachments::*;
use auto_checks::*;
use calendar::*;
use channels::*;
use collaboration::*;
use connectors::*;
use contacts::*;
use group_plans::*;
use media::*;
use memory::*;
use monitors::*;
use plugins::*;
use providers::*;
use remote::*;
use skills::*;
use tasks::*;
use tool_defs::*;
use transfer::*;
use work_locations::*;

pub use attachments::store_attachment;
pub use embedding::{cosine_similarity, local_embedding};
pub(crate) use group_plans::session_plan_values;
#[allow(unused_imports)]
pub use memory::{
    link_memories, semantic_knowledge_search, semantic_memory_search,
    sync_project_memories_from_file,
};
#[allow(unused_imports)]
pub use providers::{record_usage, resolve_runtime, session_cost_micros, RuntimeResolution};
pub use routes::routes;
pub use schema::migrate;
#[allow(unused_imports)]
pub use secrets::{lookup_secret, masked_vault_info, secret_delete, secret_names, secret_set};
pub use startup::{routine_preauth_for_session, startup};
pub(crate) use tasks::session_task_values;
pub use tool_defs::build_tools;
pub use tool_exec::execute_tool;
pub use work_locations::{check_folder_lock, work_location_paths};
