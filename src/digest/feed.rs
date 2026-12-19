use super::{DayCount, DigestQuery, MAX_DAYS, PublicItem, TopicMeta, cursor_from, page, store};
use crate::{
    clock::{self, Day},
    db::{Db, FromRow},
    error::{AppError, Result},
    reading::Reader,
    state::AppState,
};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    time::SystemTime,
};

#[derive(Serialize)]
struct DigestBody<'a> {
    day: Option<Day>,
    timezone: &'a str,
    topics: Vec<TopicDigest<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skill_trends: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct TopicDigest<'a> {
    #[serde(flatten)]
    topic: &'a TopicMeta,
    latest_day: Option<Day>,
    #[serde(default, with = "crate::clock::rfc3339::option")]
    updated_at: Option<SystemTime>,
    revision: i64,
    total: usize,
    next: Option<String>,
    items: &'a [PublicItem],
}

async fn personal_days(
    state: &AppState,
    user_id: i64,
    topic: Option<&str>,
) -> Result<Vec<DayCount>> {
    state
        .pool
        .all::<DayCount>(
            r#"
        SELECT items.day, COUNT(*) AS count
        FROM items
        JOIN topics ON topics.id = items.topic_id
        WHERE topics.enabled AND topics.visible
          AND topics.owner_user_id = $1
          AND NOT items.hidden
          AND ($2::text IS NULL OR items.topic_id = $2)
        GROUP BY items.day
        ORDER BY items.day DESC
        LIMIT $3
        "#,
            &[&user_id, &topic, &MAX_DAYS],
        )
        .await
}

#[derive(Serialize)]
struct Card<'a> {
    #[serde(flatten)]
    topic: Cow<'a, TopicMeta>,
    latest_day: Option<Day>,
    today_count: i64,
    #[serde(with = "crate::clock::rfc3339::option")]
    updated_at: Option<SystemTime>,
    revision: i64,
    own: bool,
}

#[derive(Serialize)]
struct PersonalFeed<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    topics: Option<&'a [Card<'a>]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    days: Option<Vec<DayCount>>,
    digest: DigestBody<'a>,
}

/// Public metadata comes from the shared catalogue. Only the signed-in reader's
/// own rows come from PostgreSQL. A continuation needs just the selected topics.
async fn cards<'a>(
    state: &AppState,
    topics: &'a [TopicMeta],
    reader: Reader,
    user_id: Option<i64>,
    filter: Option<&str>,
    full: bool,
) -> Result<Vec<Card<'a>>> {
    let today = Day::today();
    let mut cards = Vec::new();
    for topic in topics.iter().filter(|t| filter.is_none_or(|id| id == t.id)) {
        let snapshot = state.digest.snapshot(state, &topic.id, today).await?;
        let (items, updated_at) = snapshot.view(reader);
        let latest_day = if items.is_empty() {
            state.digest.latest_day(state, &topic.id, reader).await?
        } else {
            Some(today)
        };
        cards.push(Card {
            topic: Cow::Borrowed(topic),
            latest_day,
            today_count: items.len() as i64,
            updated_at,
            revision: snapshot.revision,
            own: false,
        });
    }
    if let Some(owner) = user_id
        && (filter.is_none() || cards.is_empty())
    {
        let rows = state.pool.fetch_all(
            "SELECT t.id, t.name, t.name_en, t.description, t.visible, t.sort_weight, t.feed_revision,
                    (SELECT MAX(day) FROM items WHERE topic_id=t.id AND NOT hidden) AS latest_day,
                    stats.today_count, stats.updated_at
             FROM topics t
             CROSS JOIN LATERAL (
                 SELECT COUNT(*) AS today_count, MAX(first_seen_at) AS updated_at
                 FROM items WHERE $4 AND topic_id=t.id AND day=$2 AND NOT hidden
             ) stats
             WHERE t.enabled AND t.visible AND t.owner_user_id=$1
               AND ($3::text IS NULL OR t.id=$3)
             ORDER BY t.created_at, t.id",
            &[&owner, &today, &filter, &full],
        ).await?;
        for row in rows {
            cards.push(Card {
                topic: Cow::Owned(TopicMeta::from_row(&row)?),
                latest_day: row.try_get("latest_day")?,
                today_count: row.try_get("today_count")?,
                updated_at: row.try_get("updated_at")?,
                revision: row.try_get("feed_revision")?,
                own: true,
            });
        }
    }
    Ok(cards)
}

async fn archive(
    state: &AppState,
    owner: i64,
    filter: Option<&str>,
    selected: &[&Card<'_>],
) -> Result<Vec<DayCount>> {
    let mut counts = BTreeMap::<Day, i64>::new();
    if selected.iter().any(|c| !c.own) {
        let public = state
            .digest
            .days(state, filter, MAX_DAYS, Reader::Public)
            .await?;
        for entry in &public.counts {
            counts.insert(entry.day, entry.count);
        }
    }
    if selected.iter().any(|c| c.own) {
        for entry in personal_days(state, owner, filter).await? {
            *counts.entry(entry.day).or_default() += entry.count;
        }
    }
    Ok(counts
        .into_iter()
        .rev()
        .take(MAX_DAYS as usize)
        .map(|(day, count)| DayCount { day, count })
        .collect())
}

/// All readers get the same digest shape. Borrow both the cached slices and
/// the selected database rows until serialization, including on private pages.
pub(super) async fn render(
    state: &AppState,
    query: &DigestQuery,
    reader: Reader,
    user_id: Option<i64>,
) -> Result<String> {
    let after = cursor_from(query)?;
    let limit = query.limit();
    let full = user_id.is_some() && !query.compact;
    let filter = query.topic.as_deref();
    let topics = state.digest.topics_for(reader);
    let cards = cards(
        state,
        &topics,
        reader,
        user_id,
        if full { None } else { filter },
        full,
    )
    .await?;
    let selected: Vec<_> = cards
        .iter()
        .filter(|c| filter.is_none_or(|id| id == c.topic.id))
        .collect();
    if filter.is_some() && selected.is_empty() {
        return Err(AppError::NotFound("主题不存在".into()));
    }
    let days = match user_id {
        Some(owner) if full => Some(archive(state, owner, filter, &selected).await?),
        _ => None,
    };
    let day = query
        .day
        .or_else(|| selected.iter().filter_map(|c| c.latest_day).max());
    let mut snapshots = HashMap::new();
    let mut stored = HashMap::new();
    if let Some(day) = day {
        let recent = super::DigestCache::is_recent(day);
        let mut ids = Vec::new();
        for card in &selected {
            let id = card.topic.id.as_str();
            if recent && !card.own {
                snapshots.insert(id, state.digest.snapshot(state, id, day).await?);
            } else {
                ids.push(id);
            }
        }
        stored = store::pages(state, &ids, day, reader, user_id, after, limit).await?;
    }
    let mut groups = Vec::with_capacity(selected.len());
    for card in selected {
        let id = card.topic.id.as_str();
        let (items, total, updated_at, revision) = if let Some(snapshot) = snapshots.get(id) {
            let (items, updated_at) = snapshot.view(reader);
            (items, items.len(), updated_at, snapshot.revision)
        } else if let Some(row) = stored.get(id) {
            (
                row.items.as_slice(),
                row.total,
                row.updated_at,
                row.revision,
            )
        } else {
            // With no day to show, the public feed has no snapshot revision.
            // The personal feed still carries its catalogue revision.
            let revision = if user_id.is_some() { card.revision } else { 0 };
            (&[][..], 0, None, revision)
        };
        let (items, next) = page(id, items, after, limit);
        groups.push(TopicDigest {
            topic: &card.topic,
            latest_day: card.latest_day,
            revision,
            updated_at,
            total,
            next,
            items,
        });
    }
    // Only the first page of the Jobs feed needs a trend summary.
    let skill_trends =
        if filter == Some(crate::jobs::TOPIC) && query.day.is_none() && after.is_none() {
            crate::jobs::trends(&state.pool, Day::today()).await?
        } else {
            None
        };
    let digest = DigestBody {
        skill_trends,
        day,
        timezone: clock::ZONE,
        topics: groups,
    };
    Ok(if user_id.is_some() {
        serde_json::to_string(&PersonalFeed {
            topics: full.then_some(&cards),
            days,
            digest,
        })?
    } else {
        serde_json::to_string(&digest)?
    })
}
