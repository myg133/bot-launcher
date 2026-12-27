use sqlx::sqlite::SqlitePool;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::{Mutex, Notify, RwLock};

use crate::config::{ConfigFile, MutableSettings};

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) cfg: ConfigFile,
    pub(crate) settings: RwLock<MutableSettings>,
    pub(crate) pool: SqlitePool,
    pub(crate) http: reqwest::Client,
    pub(crate) proxy_http: reqwest::Client,
    pub(crate) model_proxy: crate::model_proxy::ModelProxy,
    pub(crate) callbacks_lock: Mutex<()>,
    pub(crate) post_lock: Mutex<()>,
    pub(crate) settings_write_lock: Mutex<()>,
    pub(crate) shutdown: AtomicBool,
    pub(crate) shutdown_notify: Notify,
    pub(crate) sidecar_child: Arc<Mutex<Option<tokio::process::Child>>>,
    pub(crate) browser: Arc<crate::browser::BrowserManager>,
    pub(crate) background: Arc<crate::background::BackgroundManager>,
    pub(crate) vision_models: Arc<crate::vision_models::VisionModelManager>,
}
