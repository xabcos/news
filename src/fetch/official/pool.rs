use super::{Lead, NewsWindow, download, streams::SOURCES};
use crate::{
    clock::{HOUR, MINUTE},
    error::{AppError, Result},
    state::AppState,
};
use std::sync::Arc;
use tokio::{
    sync::Mutex,
    task::JoinSet,
    time::{Instant, timeout_at},
};

/// One lock per fixed subscription. Simultaneous runs share a refresh, while a
/// slow site never blocks other subscriptions. Never cache private search data.
pub(crate) struct SourcePool(Vec<Mutex<Entry>>);

impl Default for SourcePool {
    fn default() -> Self {
        Self(SOURCES.iter().map(|_| Mutex::default()).collect())
    }
}

#[derive(Default)]
struct Entry {
    leads: Arc<[Lead]>,
    fetched: Option<Instant>,
    next: Option<Instant>,
}

impl Entry {
    async fn get(
        &mut self,
        name: &str,
        refresh: impl Future<Output = Result<Vec<Lead>>>,
    ) -> Arc<[Lead]> {
        if self.next.is_none_or(|next| next <= Instant::now()) {
            let delay = match refresh.await {
                Ok(leads) => {
                    self.leads = leads.into();
                    self.fetched = Some(Instant::now());
                    HOUR
                }
                Err(error) => {
                    tracing::debug!(source = name, %error, "subscription unavailable");
                    match error {
                        AppError::Http(err)
                            if err
                                .status()
                                .is_some_and(|s| matches!(s.as_u16(), 403 | 429)) =>
                        {
                            HOUR * 2
                        }
                        _ => MINUTE * 10,
                    }
                }
            };
            self.next = Some(Instant::now() + delay);
        }
        if self.fetched.is_some_and(|at| at.elapsed() > HOUR * 4) {
            return Arc::default();
        }
        self.leads.clone()
    }
}

pub(super) async fn collect(
    state: &AppState,
    topic: &str,
    window: NewsWindow,
    deadline: Instant,
) -> Vec<Lead> {
    let mut pending = SOURCES
        .iter()
        .enumerate()
        .filter(|(_, source)| source.topics.contains(&topic));
    let mut tasks = JoinSet::new();
    let mut results = Vec::new();
    loop {
        while tasks.len() < 4
            && let Some((index, source)) = pending.next()
        {
            let state = state.clone();
            tasks.spawn(async move {
                let read = |url, content| download(&state, deadline, url, content);
                let leads = state.sources.0[index]
                    .lock()
                    .await
                    .get(source.name, source.download(&read))
                    .await;
                (source, leads)
            });
        }
        let Ok(Some(result)) = timeout_at(deadline, tasks.join_next()).await else {
            break;
        };
        if let Ok((source, leads)) = result {
            results.extend(
                leads
                    .iter()
                    .filter(|lead| {
                        source.relevant(topic, lead)
                            && super::parse_time(&lead.published_at)
                                .is_some_and(|at| window.contains(at))
                    })
                    .cloned(),
            );
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_topics_share_a_refresh_and_stale_results_expire() {
        let slot = Mutex::new(Entry::default());
        let calls = std::cell::Cell::new(0);
        let read = || async {
            slot.lock()
                .await
                .get("shared", async {
                    calls.set(calls.get() + 1);
                    tokio::task::yield_now().await;
                    Ok(vec![super::super::tests::sample("shared", 1)])
                })
                .await
        };
        let (a, b) = tokio::join!(read(), read());
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(calls.get(), 1);
        let mut entry = slot.lock().await;
        entry.next = None;
        let offline = || async { Err(AppError::ServiceUnavailable("offline".into())) };
        assert_eq!(entry.get("shared", offline()).await.len(), 1);
        entry.fetched = Some(Instant::now() - HOUR * 5);
        assert!(entry.get("shared", offline()).await.is_empty());
    }
}
