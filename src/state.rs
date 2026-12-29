use crate::{
    config::Config,
    digest::DigestCache,
    error::{AppError, Result},
    insight::InsightCache,
};
use deadpool_postgres::Pool;
use redis::{
    ConnectionInfo, IntoConnectionInfo,
    aio::{ConnectionManager, ConnectionManagerConfig},
};
use std::{
    collections::HashSet,
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use url::Url;

const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REDIS_CONNECTION_TIMEOUT: Duration = Duration::from_secs(3);
const REDIS_RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const REDIS_MAX_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const REDIS_CONNECTION_RETRIES: usize = 3;
const WORKER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct AppState {
    pub(crate) pool: Pool,
    pub(crate) redis: Option<ConnectionManager>,
    pub(crate) http: reqwest::Client,
    /// Untrusted origins only: news images and Reads sources, see `media::origin_client`.
    pub(crate) origin_http: reqwest::Client,
    pub(crate) config: Arc<Config>,
    pub(crate) digest: DigestCache,
    pub(crate) sources: Arc<crate::fetch::SourcePool>,
    pub(crate) insight: InsightCache,
    /// Topics with a fetch in flight; one run per topic at a time.
    in_flight: Arc<Mutex<HashSet<String>>>,
    /// One process-wide budget shared by scheduled and manual runs.
    pub(crate) run_slots: Arc<Semaphore>,
    pub(crate) image_slots: Arc<Semaphore>,
    /// Cancels scheduler and detached workers before process shutdown.
    pub(crate) shutdown: CancellationToken,
    /// Detached workers, given a bounded window at shutdown.
    workers: TaskTracker,
}

impl AppState {
    pub async fn new(config: Config) -> Result<Self> {
        let pool = crate::db::connect(
            &config.database_url,
            config.database_max_connections as usize,
        )
        .await?;

        let redis = connect_redis(&config).await?;
        let http = reqwest::Client::builder()
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .timeout(config.fetch_timeout)
            .build()?;
        let origin_http = crate::media::origin_client(config.image_timeout)?;
        let max_concurrent_runs = config.max_concurrent_runs;
        let state = Self {
            pool,
            redis,
            http,
            origin_http,
            digest: DigestCache::new(),
            sources: Arc::default(),
            insight: InsightCache::default(),
            config: Arc::new(config),
            in_flight: Arc::default(),
            run_slots: Arc::new(Semaphore::new(max_concurrent_runs)),
            image_slots: Arc::new(Semaphore::new(crate::media::IMAGE_SLOTS)),
            shutdown: CancellationToken::new(),
            workers: TaskTracker::new(),
        };
        state.digest.reload_topics(&state).await?;
        Ok(state)
    }

    pub(crate) fn spawn_worker<F>(&self, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        // Once shutdown has begun, new work is not started.
        if !self.workers.is_closed() {
            self.workers.spawn(future);
        }
    }

    /// Workers stop at the shutdown signal; any still busy after the window end with the
    /// process.
    pub(crate) async fn shutdown_workers(&self) {
        self.workers.close();
        let _ = tokio::time::timeout(WORKER_SHUTDOWN_TIMEOUT, self.workers.wait()).await;
    }

    pub(crate) fn in_flight(&self) -> MutexGuard<'_, HashSet<String>> {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

async fn connect_redis(config: &Config) -> Result<Option<ConnectionManager>> {
    let Some(addr) = config.redis_addr.as_deref() else {
        return Ok(None);
    };
    let info = redis_connection_info(addr, config.redis_password.as_deref(), config.redis_db)?;
    let client = redis::Client::open(info)?;
    let manager = ConnectionManager::new_with_config(client, redis_manager_config()).await?;
    Ok(Some(manager))
}

fn redis_manager_config() -> ConnectionManagerConfig {
    ConnectionManagerConfig::new()
        .set_connection_timeout(Some(REDIS_CONNECTION_TIMEOUT))
        .set_response_timeout(Some(REDIS_RESPONSE_TIMEOUT))
        .set_max_delay(REDIS_MAX_RECONNECT_DELAY)
        .set_number_of_retries(REDIS_CONNECTION_RETRIES)
}

fn redis_connection_info(addr: &str, password: Option<&str>, db: i64) -> Result<ConnectionInfo> {
    let url = if addr.contains("://") {
        Url::parse(addr)
    } else {
        Url::parse(&format!("redis://{addr}"))
    }
    .map_err(|_| AppError::Config("REDIS_ADDR 必须是有效的 Redis 地址".into()))?;
    if !matches!(url.scheme(), "redis" | "rediss") || url.host_str().is_none() {
        return Err(AppError::Config(
            "REDIS_ADDR 必须使用 redis:// 或 rediss://".into(),
        ));
    }
    let use_default_db = matches!(url.path(), "" | "/");
    let info = url.into_connection_info()?;
    let mut settings = info.redis_settings().clone();
    if use_default_db {
        settings = settings.set_db(db);
    }
    if let Some(password) = password {
        // Only credentials embedded in the URL are percent-decoded.
        settings = settings.set_password(password);
    }
    Ok(info.set_redis_settings(settings))
}

#[cfg(test)]
mod tests {
    use super::redis_connection_info;
    use redis::{ConnectionAddr, ProtocolVersion};

    #[test]
    fn redis_defaults_and_url_credentials() {
        let info = redis_connection_info("cache:6379", None, 1).unwrap();
        assert_eq!(info.redis_settings().db(), 1);
        assert_eq!(info.redis_settings().password(), None);

        let info = redis_connection_info("redis://:s%40fe%2Fpass@cache/", None, 2).unwrap();
        assert_eq!(info.redis_settings().password(), Some("s@fe/pass"));
        assert_eq!(info.redis_settings().db(), 2);
    }

    #[test]
    fn redis_password_is_literal_and_preserves_url_settings() {
        let addr = "rediss://worker:old@cache:6380/0?protocol=resp3";
        let pass = " s@fe:/?#%2F ";
        let info = redis_connection_info(addr, Some(pass), 2).unwrap();
        assert!(matches!(
            info.addr(),
            ConnectionAddr::TcpTls {
                insecure: false,
                ..
            }
        ));
        let settings = info.redis_settings();
        assert_eq!(settings.username(), Some("worker"));
        assert_eq!(settings.password(), Some(pass));
        assert_eq!(settings.db(), 0);
        assert_eq!(settings.protocol(), ProtocolVersion::RESP3);
    }
}
