use super::{DayCount, Days, DigestQuery, Rendered, Snapshot, TopicMeta, feed, store};
use crate::{
    clock::Day,
    db::Db,
    error::{AppError, Result},
    reading::Reader,
    state::AppState,
};
use serde_json::json;
use std::{
    collections::HashMap,
    hash::Hash,
    sync::{
        Arc, Mutex as StdMutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::OnceCell;

/// Pre-rendered `/digest` and `/days` bodies are kept per query shape. The bounds stop a
/// scan over every `limit` value from turning the maps into a memory sink.
const HOT_VARIANTS: usize = 8;
const TOPIC_VARIANTS: usize = 64;
const DAYS_VARIANTS: usize = 128;

/// Install a slot before reading any data. Concurrent misses share one load, and
/// invalidating a slot detaches even a render that has yet to finish.
type Variants<K, V> = RwLock<HashMap<K, Arc<OnceCell<Arc<V>>>>>;

fn slot<K: Eq + Hash, V>(
    variants: &Variants<K, V>,
    key: K,
    capacity: usize,
) -> Arc<OnceCell<Arc<V>>> {
    if let Some(hit) = read(variants).get(&key) {
        return Arc::clone(hit);
    }
    let mut map = write(variants);
    if map.len() >= capacity && !map.contains_key(&key) {
        return Arc::default();
    }
    map.entry(key).or_default().clone()
}

#[derive(Default)]
struct Catalogue {
    public: Arc<Vec<TopicMeta>>,
    all: Arc<Vec<TopicMeta>>,
}

/// Archive counts depend on the reader; the topic-day content snapshots do not.
type DaysKey = (Reader, Option<String>, i64);

/// Memory layer of the digest. Today and yesterday are kept in memory and other days are read
/// from PostgreSQL when asked for; a write reloads its day from PostgreSQL.
#[derive(Clone)]
pub struct DigestCache(Arc<Inner>);

struct Inner {
    topics: RwLock<Catalogue>,
    days: RwLock<HashMap<(String, Day), Arc<Snapshot>>>,
    /// PostgreSQL's answer for topics with nothing in the last two days, until the next write;
    /// the flag marks an administrator's answer for 𝑾, which counts hidden photographs too.
    latest: RwLock<HashMap<(String, bool), Option<Day>>>,
    /// The first page of the all-topics `/digest`, pre-rendered per `limit` until the next
    /// write. The public page and the API default ask for different limits.
    hot: Variants<usize, Rendered>,
    /// Public single-topic first pages at the web and API page sizes.
    first_pages: Variants<(String, usize), Rendered>,
    /// `/days` bodies per (topic, limit); the query behind them scans every visible item.
    archive: Variants<DaysKey, Days>,
    /// Bumped by every write. A load that began before a write must not be stored after it.
    generation: AtomicU64,
    /// Serializes cache misses and explicit refreshes. Without this small
    /// critical section, invalidation operations could race while replacing the
    /// topic catalogue or pruning archive data.
    cache_write: tokio::sync::Mutex<()>,
    /// Cache misses for different topics do not need to block each other. These
    /// locks are per topic rather than per day so archive requests cannot grow
    /// the lock map without bound.
    topic_writes: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

impl DigestCache {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            topics: RwLock::default(),
            days: RwLock::default(),
            latest: RwLock::default(),
            hot: RwLock::default(),
            first_pages: RwLock::default(),
            archive: RwLock::default(),
            generation: AtomicU64::new(0),
            cache_write: tokio::sync::Mutex::new(()),
            topic_writes: StdMutex::default(),
        }))
    }

    fn topic_write(&self, topic: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .0
            .topic_writes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks
            .entry(topic.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub(super) fn is_recent(day: Day) -> bool {
        let today = Day::today();
        day == today || day == today.pred()
    }

    pub fn topics(&self) -> Arc<Vec<TopicMeta>> {
        self.topics_for(Reader::Public)
    }

    pub(crate) fn topics_for(&self, reader: Reader) -> Arc<Vec<TopicMeta>> {
        let catalogue = read(&self.0.topics);
        Arc::clone(if reader.is_admin() {
            &catalogue.all
        } else {
            &catalogue.public
        })
    }

    pub async fn reload_topics(&self, state: &AppState) -> Result<()> {
        let _cache_guard = self.0.cache_write.lock().await;
        let topics = state.pool.all::<TopicMeta>(
            "SELECT id, name, name_en, description, visible, sort_weight FROM topics WHERE enabled AND owner_user_id IS NULL ORDER BY sort_weight, created_at",
            &[],
        )
        .await?;
        // Invalidate in-memory snapshots together with the topic catalogue.  This
        // matters when an administrator disables and later re-enables a topic:
        // the next request must re-read its current items.
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        *write(&self.0.topics) = Catalogue {
            public: Arc::new(
                topics
                    .iter()
                    .filter(|topic| topic.visible)
                    .cloned()
                    .collect(),
            ),
            all: Arc::new(topics),
        };
        write(&self.0.days).clear();
        write(&self.0.latest).clear();
        // Discard loads started during the swap, then detach all rendered replies.
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        self.forget_rendered();
        // The briefing keeps only sources from this catalogue; render it again after the swap.
        state.insight.invalidate();
        Ok(())
    }

    /// Fills memory for every enabled topic so the first request already hits it.
    pub async fn warm(&self, state: &AppState) -> Result<()> {
        for topic in self.topics().iter() {
            for day in [Day::today(), Day::today().pred()] {
                self.snapshot(state, &topic.id, day).await?;
            }
        }
        Ok(())
    }

    /// Shared topic content. Reading routes select an authorized topic before calling this.
    pub async fn snapshot(&self, state: &AppState, topic: &str, day: Day) -> Result<Arc<Snapshot>> {
        let key = (topic.to_owned(), day);
        if let Some(hit) = read(&self.0.days).get(&key).cloned() {
            return Ok(hit);
        }
        let topic_guard = self.topic_write(topic);
        let _cache_guard = topic_guard.lock().await;
        // Another miss may have filled memory while this request waited for
        // the writer section.
        if let Some(hit) = read(&self.0.days).get(&key).cloned() {
            return Ok(hit);
        }
        let generation = self.0.generation.load(Ordering::Acquire);
        let snapshot = Arc::new(store::load(state, topic, day).await?);
        // A write may have invalidated this read while it was in flight.
        if Self::is_recent(day) {
            let mut days = write(&self.0.days);
            if self.0.generation.load(Ordering::Acquire) == generation {
                days.insert(key, Arc::clone(&snapshot));
            }
        }
        Ok(snapshot)
    }

    /// Reloads one topic-day from PostgreSQL after a write.
    pub async fn refresh(&self, state: &AppState, topic: &str, day: Day) -> Result<()> {
        let topic_guard = self.topic_write(topic);
        let _cache_guard = topic_guard.lock().await;
        // Historical pages are read straight from the database. Only their derived
        // answers (latest day, counts and possibly the all-topics feed) can be stale.
        if !Self::is_recent(day) {
            self.0.generation.fetch_add(1, Ordering::AcqRel);
            self.invalidate_topic(topic);
            return Ok(());
        }
        let enabled = state
            .pool
            .optional_value::<bool>(
                "SELECT enabled FROM topics WHERE id = $1 AND owner_user_id IS NULL",
                &[&topic],
            )
            .await?;
        if !enabled.unwrap_or(false) {
            // Disabled/deleted topics must not leave an empty snapshot behind
            // that would hide fresh items when the topic is enabled again.
            self.forget_topic_locked(topic);
            return Ok(());
        }
        // Fence loads that started before the write or during the reload.
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        let snapshot = Arc::new(store::load(state, topic, day).await?);
        if Self::is_recent(day) {
            write(&self.0.days).insert((topic.to_owned(), day), snapshot);
        }
        self.invalidate_topic(topic);
        Ok(())
    }

    /// Drops everything kept for the topic; its days load again from PostgreSQL when asked for.
    pub async fn forget_topic(&self, topic: &str) {
        let topic_guard = self.topic_write(topic);
        let _topic_guard = topic_guard.lock().await;
        let _cache_guard = self.0.cache_write.lock().await;
        self.forget_topic_locked(topic);
    }

    /// Retention pruning deleted old items: forget the answers derived from them.
    pub(crate) async fn forget_pruned(&self) {
        let _cache_guard = self.0.cache_write.lock().await;
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        write(&self.0.latest).clear();
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        self.forget_rendered();
    }

    fn forget_topic_locked(&self, topic: &str) {
        // As in `refresh`, fence loads on either side of the change.
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        write(&self.0.days).retain(|(id, _), _| id != topic);
        self.invalidate_topic(topic);
    }

    fn invalidate_topic(&self, topic: &str) {
        write(&self.0.latest).retain(|(id, _), _| id != topic);
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        write(&self.0.hot).clear();
        write(&self.0.first_pages).retain(|(id, _), _| id != topic);
        // Both reader scopes and the all-topic counts depend on this topic.
        write(&self.0.archive).retain(|(_, id, _), _| id.as_deref().is_some_and(|id| id != topic));
    }

    /// Runs once the local date changes: the day before yesterday leaves memory.
    pub fn rollover(&self) {
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        let keep_from = Day::today().pred();
        write(&self.0.days).retain(|(_, day), _| *day >= keep_from);
        write(&self.0.latest).clear();
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        self.forget_rendered();
    }

    /// The most recent day with items the reader sees in the topic.
    pub async fn latest_day(
        &self,
        state: &AppState,
        topic: &str,
        reader: Reader,
    ) -> Result<Option<Day>> {
        for day in [Day::today(), Day::today().pred()] {
            if !self
                .snapshot(state, topic, day)
                .await?
                .view(reader)
                .0
                .is_empty()
            {
                return Ok(Some(day));
            }
        }
        let include_hidden = reader.is_admin() && topic == crate::gallery::TOPIC_ID;
        let key = (topic.to_owned(), include_hidden);
        if let Some(cached) = read(&self.0.latest).get(&key).copied() {
            return Ok(cached);
        }
        let generation = self.0.generation.load(Ordering::Acquire);
        let day = state.pool.value::<Option<Day>>(
            "SELECT MAX(items.day) FROM items JOIN topics ON topics.id = items.topic_id WHERE items.topic_id = $1 AND topics.enabled AND topics.owner_user_id IS NULL AND (NOT items.hidden OR $2)",
            &[&topic, &include_hidden],
        )
        .await?;
        // Checked under the lock: a write bumps the generation before it clears this map.
        let mut latest = write(&self.0.latest);
        if self.0.generation.load(Ordering::Acquire) == generation {
            latest.insert(key, day);
        }
        Ok(day)
    }

    fn forget_rendered(&self) {
        write(&self.0.hot).clear();
        write(&self.0.first_pages).clear();
        write(&self.0.archive).clear();
    }

    pub(super) async fn render(
        &self,
        state: &AppState,
        query: &DigestQuery,
        reader: Reader,
    ) -> Result<Arc<Rendered>> {
        let render = || async {
            let body = feed::render(state, query, reader, None).await?;
            Ok(Arc::new(Rendered::new(body)))
        };
        if reader.is_admin() || query.day.is_some() || query.after.is_some() {
            return render().await;
        }
        let limit = query.limit();
        let entry = if let Some(id) = &query.topic {
            // Do not reserve slots for arbitrary ids or one-off page sizes.
            if !matches!(limit, super::TOPIC_PAGE_LIMIT | super::DEFAULT_LIMIT)
                || !self.topics().iter().any(|topic| topic.id == *id)
            {
                return render().await;
            }
            slot(&self.0.first_pages, (id.clone(), limit), TOPIC_VARIANTS)
        } else {
            slot(&self.0.hot, limit, HOT_VARIANTS)
        };
        entry.get_or_try_init(render).await.cloned()
    }

    /// Unknown and invisible ids still return an empty archive without occupying a slot.
    pub(super) async fn days(
        &self,
        state: &AppState,
        topic: Option<&str>,
        limit: i64,
        reader: Reader,
    ) -> Result<Arc<Days>> {
        if topic.is_some_and(|id| reader.check(state, id).is_err()) {
            return Ok(Arc::new(Days::new(topic, Vec::new())));
        }
        let key = (reader, topic.map(str::to_owned), limit);
        let entry = slot(&self.0.archive, key, DAYS_VARIANTS);
        entry
            .get_or_try_init(|| async {
                // An administrator's counts include 𝑾's hidden photographs.
                let counts = state
                    .pool
                    .all::<DayCount>(
                        "SELECT items.day, COUNT(*) AS count FROM items
                 JOIN topics ON topics.id = items.topic_id
                 WHERE ($1::text IS NULL OR items.topic_id = $1)
                   AND topics.enabled AND (topics.visible OR $3) AND topics.owner_user_id IS NULL
                   AND (NOT items.hidden OR ($3 AND items.topic_id = $4))
                 GROUP BY items.day ORDER BY items.day DESC LIMIT $2",
                        &[
                            &topic,
                            &limit,
                            &reader.is_admin(),
                            &crate::gallery::TOPIC_ID,
                        ],
                    )
                    .await?;
                Ok(Arc::new(Days::new(topic, counts)))
            })
            .await
            .cloned()
    }

    pub(super) fn selected(
        &self,
        topic: Option<&str>,
        reader: Reader,
    ) -> Result<(Arc<Vec<TopicMeta>>, Vec<usize>)> {
        let topics = self.topics_for(reader);
        let selected = match topic {
            Some(id) => vec![
                topics
                    .iter()
                    .position(|topic| topic.id == id)
                    .ok_or_else(|| AppError::NotFound("主题不存在".into()))?,
            ],
            None => (0..topics.len()).collect(),
        };
        Ok((topics, selected))
    }
}

impl Days {
    fn new(topic: Option<&str>, counts: Vec<DayCount>) -> Self {
        let rendered = Rendered::new(json!({ "topic": topic, "days": counts }).to_string());
        Self { counts, rendered }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_misses_share_a_slot_and_writes_detach_only_affected_archives() {
        let cache = DigestCache::new();
        let days = |reader, topic: Option<&str>| {
            slot(
                &cache.0.archive,
                (reader, topic.map(str::to_owned), 30),
                DAYS_VARIANTS,
            )
        };
        let all = days(Reader::Public, None);
        let preview = days(Reader::Admin, Some("w"));
        let x = days(Reader::Public, Some("x"));
        let first = days(Reader::Public, Some("w"));
        let second = days(Reader::Public, Some("w"));
        let page = |topic: &str| slot(&cache.0.first_pages, (topic.to_owned(), 12), TOPIC_VARIANTS);
        let first_w = page("w");
        let first_x = page("x");
        let load = || async {
            tokio::task::yield_now().await;
            Arc::new(Days::new(Some("w"), vec![]))
        };
        let (a, b) = tokio::join!(first.get_or_init(load), second.get_or_init(load));
        assert!(Arc::ptr_eq(a, b));
        cache.forget_topic("w").await;
        assert!(!Arc::ptr_eq(&first_w, &page("w")));
        assert!(Arc::ptr_eq(&first_x, &page("x")));
        assert!(!Arc::ptr_eq(&all, &days(Reader::Public, None)));
        assert!(!Arc::ptr_eq(&first, &days(Reader::Public, Some("w"))));
        assert!(!Arc::ptr_eq(&preview, &days(Reader::Admin, Some("w"))));
        assert!(Arc::ptr_eq(&x, &days(Reader::Public, Some("x"))));
        // Completing a render that began before the write cannot reinsert it.
        all.get_or_init(load).await;
        assert!(days(Reader::Public, None).get().is_none());
    }

    #[test]
    fn rollover_expires_old_snapshots_and_rendered_bodies() {
        let cache = DigestCache::new();
        let yesterday = Day::today().pred();
        let old_day = yesterday.pred();
        write(&cache.0.days).insert(
            ("topic".into(), old_day),
            std::sync::Arc::new(Snapshot::default()),
        );
        write(&cache.0.days).insert(
            ("topic".into(), yesterday),
            std::sync::Arc::new(Snapshot::default()),
        );
        slot(&cache.0.hot, 12, HOT_VARIANTS);
        slot(&cache.0.first_pages, ("jobs".into(), 12), TOPIC_VARIANTS);
        cache.rollover();
        assert!(!read(&cache.0.days).contains_key(&("topic".into(), old_day)));
        assert!(read(&cache.0.days).contains_key(&("topic".into(), yesterday)));
        assert!(read(&cache.0.hot).is_empty());
        assert!(read(&cache.0.first_pages).is_empty());
    }
}
