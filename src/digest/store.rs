use super::{BY_ARRIVAL, Cursor, PublicItem, Snapshot, newest};
use crate::{
    catalog,
    clock::Day,
    db::{Db, FromRow, QueryBuilder},
    error::Result,
    reading::Reader,
    state::AppState,
};
use std::{collections::HashMap, sync::LazyLock, time::SystemTime};

pub(super) async fn load(state: &AppState, topic: &str, day: Day) -> Result<Snapshot> {
    // The revision is read first. Items committed in between only make the snapshot newer
    // than its revision, so a client that trusts the revision loads it again, instead of
    // keeping stale items under a revision that already covers the new ones.
    let revision = state
        .pool
        .value::<i64>("SELECT feed_revision FROM topics WHERE id = $1", &[&topic])
        .await?;
    let mut query = QueryBuilder::new(
        "SELECT items.id, items.title, items.summary, items.title_en, items.summary_en, items.url, items.source, items.published_at, items.first_seen_at, items.tags, items.tags_en, items.importance, items.pinned, items.hidden, items.image, items.job, ",
    );
    let section = crate::catalog::Section::of(topic);
    query
        .push(crate::travel::MOMENT_JSON)
        .push(" AS travel, ")
        .push(section.map_or_else(|| "NULL::jsonb".to_owned(), crate::catalog::item_json))
        .push(" AS catalog FROM items JOIN topics ON topics.id = items.topic_id ")
        .push(crate::travel::MOMENT_JOIN);
    if section.is_some() {
        query.push(" ").push(crate::catalog::ITEM_JOIN);
    }
    query
        .push(" WHERE items.topic_id = ")
        .push_bind(topic)
        .push(" AND items.day = ")
        .push_bind(day)
        .push(" AND topics.enabled AND topics.owner_user_id IS NULL");
    // 𝑾's hidden photographs are read for the administrator's preview (`gallery`).
    if topic != crate::gallery::TOPIC_ID {
        query.push(" AND NOT items.hidden");
    }
    let mut items = state
        .pool
        .all::<PublicItem>(query.sql(), &query.params())
        .await?;
    items.sort_unstable_by_key(|item| std::cmp::Reverse(Cursor::of(topic, item)));
    for item in &mut items {
        item.image = public_image(item.image.take());
    }
    let (items, preview) = if items.iter().any(|item| item.hidden) {
        (
            items.iter().filter(|item| !item.hidden).cloned().collect(),
            items,
        )
    } else {
        (items, Vec::new())
    };
    Ok(Snapshot {
        updated_at: newest(&items),
        revision,
        items,
        preview,
    })
}

/// Keep renewal metadata server-side. The public contract needs only the temporary display
/// link and the editorial fields; `origin_url` and `expires_at` remain in PostgreSQL so the
/// media refresher can renew them.
fn public_image(value: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let serde_json::Value::Object(mut object) = value? else {
        return None;
    };
    object.remove("origin_url");
    object.remove("content_hash");
    object.remove("expires_at");
    Some(serde_json::Value::Object(object))
}

/// One page plus the whole day's statistics, even for an empty page after a cursor.
pub(super) struct StoredPage {
    pub revision: i64,
    pub total: usize,
    pub updated_at: Option<SystemTime>,
    pub items: Vec<PublicItem>,
}

/// History and account-owned topics share the same query. Keep only keys in the
/// per-topic CTE, then fetch text and related records for at most limit + 1 items.
/// The authorisation check also applies if a topic changes mid-request.
pub(super) async fn pages(
    state: &AppState,
    ids: &[&str],
    day: Day,
    reader: Reader,
    user_id: Option<i64>,
    after: Option<Cursor>,
    limit: usize,
) -> Result<HashMap<String, StoredPage>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    static SQL: LazyLock<String> = LazyLock::new(|| {
        format!(
            include_str!("pages.sql"),
            travel = crate::travel::MOMENT_JSON,
            moment_join = crate::travel::MOMENT_JOIN,
            culture = catalog::item_json(catalog::Section::Culture),
            gadgets = catalog::item_json(catalog::Section::Gadgets),
            item_join = catalog::ITEM_JOIN,
        )
    });
    let rows = state
        .pool
        .fetch_all(
            &SQL,
            &[
                &ids,
                &day,
                &user_id,
                &reader.is_admin(),
                &crate::gallery::TOPIC_ID,
                &BY_ARRIVAL.as_slice(),
                &after.map(|c| c.pinned),
                &after.and_then(|c| c.published_at),
                &after.map(|c| c.first_seen_at),
                &after.map(|c| c.id),
                &(limit as i64 + 1),
                &catalog::Section::Culture.topics(),
                &catalog::Section::Gadgets.topics(),
            ],
        )
        .await?;

    let mut pages: HashMap<String, StoredPage> = HashMap::with_capacity(ids.len());
    for row in rows {
        let topic: &str = row.try_get("topic_id")?;
        let page = match pages.get_mut(topic) {
            Some(page) => page,
            None => pages.entry(topic.to_owned()).or_insert(StoredPage {
                revision: row.try_get("feed_revision")?,
                total: row.try_get::<_, i64>("total")? as usize,
                updated_at: row.try_get("updated_at")?,
                items: Vec::new(),
            }),
        };
        if row.try_get::<_, Option<uuid::Uuid>>("id")?.is_some() {
            let mut item = PublicItem::from_row(&row)?;
            item.image = public_image(item.image.take());
            page.items.push(item);
        }
    }
    // Joins after the LIMIT need not preserve the order of the selected keys.
    for (topic, page) in &mut pages {
        page.items
            .sort_unstable_by_key(|item| std::cmp::Reverse(Cursor::of(topic, item)));
    }
    Ok(pages)
}
