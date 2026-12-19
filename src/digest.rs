//! HTTP routes and shared wire types for news, archives and Atom.
mod cache;
mod feed;
mod store;
#[cfg(test)]
pub(crate) mod tests;

use crate::{
    auth::{self, User},
    clock::{self, Day},
    db::row,
    error::{ApiQuery, AppError, Result},
    reading::{self, Reader},
    site::escape,
    state::AppState,
};
use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
pub(crate) use cache::DigestCache;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fmt::Write as _, time::SystemTime};
use tower_http::compression::CompressionLayer;
use uuid::Uuid;

// API default; the homepage passes its smaller first-page limit explicitly.
const DEFAULT_LIMIT: usize = 32;
pub(crate) const TOPIC_PAGE_LIMIT: usize = 12;
const MAX_LIMIT: usize = 128;
const MAX_DAYS: i64 = 366;
const DEFAULT_DAYS_LIMIT: i64 = 30;
const FEED_LIMIT: usize = 50;
const MAX_CURSOR_LEN: usize = 256;
const PUBLIC_CACHE_CONTROL: HeaderValue =
    HeaderValue::from_static("public, max-age=60, stale-while-revalidate=300");

row! {
    #[derive(Debug, Clone, Serialize)]
    pub struct TopicMeta {
        pub id: String,
        pub name: String,
        pub name_en: String,
        pub description: String,
        #[serde(skip)]
        pub visible: bool,
        #[serde(skip)]
        pub sort_weight: i32,
    }
}

row! {
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct PublicItem {
        pub id: Uuid,
        pub title: String,
        pub summary: String,
        pub title_en: String,
        pub summary_en: String,
        pub url: String,
        pub source: String,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        pub published_at: Option<SystemTime>,
        #[serde(with = "crate::clock::rfc3339")]
        pub first_seen_at: SystemTime,
        pub tags: Vec<String>,
        pub tags_en: Vec<String>,
        pub importance: i16,
        pub pinned: bool,
        pub image: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub job: Option<serde_json::Value>,
        /// A travel moment's photographs and destination.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub travel: Option<serde_json::Value>,
        /// A catalogue item's role and, once written up, its entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub catalog: Option<serde_json::Value>,
        /// Set only in an administrator's preview of 𝑾, on photographs readers don't see.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pub hidden: bool,
    }
}

/// One topic on one day: the visible items in display order (`Cursor`). Today and yesterday
/// stay in memory.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub updated_at: Option<SystemTime>,
    /// Changes whenever the topic's visible feed changes.
    pub revision: i64,
    pub items: Vec<PublicItem>,
    /// An administrator's view of 𝑾: the whole day in display order, hidden photographs
    /// included; empty while none is hidden.
    pub preview: Vec<PublicItem>,
}

impl Snapshot {
    /// The items `reader` sees, and when the newest of them was collected.
    fn view(&self, reader: Reader) -> (&[PublicItem], Option<SystemTime>) {
        if reader.is_admin() && !self.preview.is_empty() {
            (&self.preview, newest(&self.preview))
        } else {
            (&self.items, self.updated_at)
        }
    }
}

fn newest(items: &[PublicItem]) -> Option<SystemTime> {
    items.iter().map(|item| item.first_seen_at).max()
}

/// Topics whose pictures are new when they arrive: they pick by heat and often collect a post
/// a day after it went up, so a day lists their newest run first.
const BY_ARRIVAL: [&str; 3] = [
    crate::gallery::TOPIC_ID,
    crate::fetch::CREATIONS_TOPIC_ID,
    crate::fetch::FUN_TOPIC_ID,
];

/// The display-order key of one item: `pinned DESC, published_at DESC NULLS LAST,
/// first_seen_at DESC, id DESC`. Deriving `Ord` over the fields in this order and comparing
/// descending yields exactly that order; `None` sorting before `Some` is what puts undated
/// items last. The `BY_ARRIVAL` topics' keys leave the post time out: an old story found late
/// shouldn't top a news feed, but a picture is new to its topic when it arrives. Snapshots
/// are sorted by this key. The database equivalent lives in `digest/pages.sql`.
/// A page starts strictly after a key,
/// so the cursor remains unambiguous while these sort keys stay stable; callers should refresh
/// and de-duplicate when the feed changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cursor {
    #[serde(rename = "p")]
    pinned: bool,
    #[serde(rename = "t", default, with = "crate::clock::rfc3339::option")]
    published_at: Option<SystemTime>,
    #[serde(rename = "s", with = "crate::clock::rfc3339")]
    first_seen_at: SystemTime,
    #[serde(rename = "i")]
    id: Uuid,
}

impl Cursor {
    pub fn of(topic: &str, item: &PublicItem) -> Self {
        Self {
            pinned: item.pinned,
            published_at: item.published_at.filter(|_| !BY_ARRIVAL.contains(&topic)),
            first_seen_at: item.first_seen_at,
            id: item.id,
        }
    }

    /// The token handed out as `next` and accepted back as `after`.
    pub fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("cursor serialises"))
    }

    pub fn decode(token: &str) -> Result<Self> {
        let invalid = || AppError::BadRequest("after 参数无效".into());
        if token.is_empty() || token.len() > MAX_CURSOR_LEN {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(token).map_err(|_| invalid())?;
        serde_json::from_slice(&bytes).map_err(|_| invalid())
    }
}

/// One page of a topic's snapshot: the first `limit` items strictly after `after` in display
/// order, and the cursor of the page that follows, if there is one.
fn page<'a>(
    topic: &str,
    items: &'a [PublicItem],
    after: Option<Cursor>,
    limit: usize,
) -> (&'a [PublicItem], Option<String>) {
    let key = |item: &PublicItem| Cursor::of(topic, item);
    let start = after.map_or(0, |cursor| {
        items.partition_point(|item| key(item) >= cursor)
    });
    let end = start.saturating_add(limit).min(items.len());
    let next = (end > start && end < items.len()).then(|| key(&items[end - 1]).encode());
    (&items[start..end], next)
}

/// A response body with its validator, ready to serve.
pub struct Rendered {
    pub body: Bytes,
    pub etag: String,
}

impl Rendered {
    pub(crate) fn new(body: String) -> Self {
        Self {
            etag: entity_tag(&body),
            body: Bytes::from(body),
        }
    }
}

// ---------------------------------------------------------------------------
// Public routes
// ---------------------------------------------------------------------------

pub(crate) fn router() -> Router<AppState> {
    // Keep the authenticated feed outside the public-CORS layer.  Its response contains
    // account-owned topics and must never be readable by an arbitrary cross-origin page.
    let shared = Router::new()
        .route("/digest", get(digest))
        .route("/topics", get(topics))
        .route("/days", get(days));
    let public = reading::public(shared.clone())
        .route("/insight", get(crate::insight::latest))
        .route("/feed.xml", get(feed))
        .layer(CompressionLayer::new())
        .layer(middleware::from_fn(public_cors));
    let personal = Router::new()
        .route("/api/me/feed", get(me_feed))
        .layer(CompressionLayer::new());
    public
        .merge(reading::admin(shared).layer(CompressionLayer::new()))
        .merge(personal)
}

/// Applied outside the handlers so failures are readable cross-origin too; without it a
/// third-party `fetch` sees an opaque network error instead of the JSON error body.
pub(crate) async fn public_cors(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

#[derive(Debug, Deserialize)]
struct DigestQuery {
    topic: Option<String>,
    day: Option<Day>,
    limit: Option<usize>,
    after: Option<String>,
    #[serde(default)]
    compact: bool,
}

impl DigestQuery {
    fn limit(&self) -> usize {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }
}

/// `after` continues one topic's page sequence; without a topic there is nothing to continue.
fn cursor_from(query: &DigestQuery) -> Result<Option<Cursor>> {
    match &query.after {
        None => Ok(None),
        Some(_) if query.topic.is_none() => {
            Err(AppError::BadRequest("after 需要同时指定 topic".into()))
        }
        Some(token) => Cursor::decode(token).map(Some),
    }
}

#[derive(Debug, Deserialize)]
struct TopicQuery {
    topic: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DaysQuery {
    topic: Option<String>,
    limit: Option<i64>,
}

row! {
    #[derive(Clone, Debug, Serialize)]
    struct DayCount {
        day: Day,
        count: i64,
    }
}

/// A `/days` answer: the counts, and the body the endpoint serves for them.
struct Days {
    counts: Vec<DayCount>,
    rendered: Rendered,
}

async fn digest(
    State(state): State<AppState>,
    reader: Reader,
    ApiQuery(query): ApiQuery<DigestQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let rendered = state.digest.render(&state, &query, reader).await?;
    Ok(conditional(&headers, &rendered, "application/json"))
}

async fn topics(
    State(state): State<AppState>,
    reader: Reader,
    headers: HeaderMap,
) -> Result<Response> {
    let cache = &state.digest;
    let today = Day::today();
    let mut list = Vec::new();
    for topic in cache.topics_for(reader).iter() {
        let snapshot = cache.snapshot(&state, &topic.id, today).await?;
        let (items, updated_at) = snapshot.view(reader);
        list.push(json!({
            "id": topic.id,
            "name": topic.name,
            "name_en": topic.name_en,
            "description": topic.description,
            "latest_day": cache.latest_day(&state, &topic.id, reader).await?,
            "today_count": items.len(),
            "updated_at": updated_at.map(clock::format_rfc3339),
        }));
    }
    let rendered = Rendered::new(json!({ "topics": list }).to_string());
    Ok(conditional(&headers, &rendered, "application/json"))
}

async fn days(
    State(state): State<AppState>,
    reader: Reader,
    ApiQuery(query): ApiQuery<DaysQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let limit = query.limit.unwrap_or(DEFAULT_DAYS_LIMIT).clamp(1, MAX_DAYS);
    let days = state
        .digest
        .days(&state, query.topic.as_deref(), limit, reader)
        .await?;
    Ok(conditional(&headers, &days.rendered, "application/json"))
}

/// Only the authenticated reader can receive personal topics, including on compact pages.
async fn me_feed(
    State(state): State<AppState>,
    user: User,
    ApiQuery(query): ApiQuery<DigestQuery>,
) -> Result<Response> {
    auth::require_personal(&user)?;
    let body = feed::render(&state, &query, Reader::Public, Some(user.id)).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "Cookie"),
        ],
        body,
    )
        .into_response())
}

/// Atom 1.0 over the last two days of the selection, newest collected first.
async fn feed(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<TopicQuery>,
    headers: HeaderMap,
) -> Result<Response> {
    let cache = &state.digest;
    let (topics, selected) = cache.selected(query.topic.as_deref(), Reader::Public)?;
    let mut snapshots = Vec::with_capacity(selected.len() * 2);
    for &index in &selected {
        for day in [Day::today(), Day::today().pred()] {
            snapshots.push((cache.snapshot(&state, &topics[index].id, day).await?, index));
        }
    }
    let mut entries = snapshots
        .iter()
        .flat_map(|(snapshot, index)| snapshot.items.iter().map(move |item| (item, *index)))
        .collect::<Vec<_>>();
    entries.sort_by_key(|(item, _)| std::cmp::Reverse(item.first_seen_at));
    entries.truncate(FEED_LIMIT);

    let base = state.config.public_base_url.as_str();
    let title = match query.topic {
        Some(_) => format!("{} · NEWS", topics[selected[0]].name),
        None => "NEWS".to_owned(),
    };
    let updated = entries
        .first()
        .map_or_else(SystemTime::now, |(item, _)| item.first_seen_at);
    let mut xml = String::with_capacity(entries.len() * 700 + 400);
    let _ = write!(
        xml,
        r#"<?xml version="1.0" encoding="utf-8"?><feed xmlns="http://www.w3.org/2005/Atom" xml:lang="zh-CN"><title>{}</title><id>{base}feed.xml</id><link rel="self" href="{base}feed.xml"/><link rel="alternate" href="{base}"/><updated>{}</updated>"#,
        escape(&title),
        clock::format_rfc3339(updated),
    );
    for (item, index) in &entries {
        let url = if topics[*index].id == "reads" {
            format!("{base}reads/{}", item.id)
        } else {
            item.url.clone()
        };
        let _ = write!(
            xml,
            r#"<entry><id>urn:uuid:{}</id><title>{}</title><link rel="alternate" href="{}"/><updated>{}</updated>{}<author><name>{}</name></author><category term="{}"/>{}<summary>{}</summary></entry>"#,
            item.id,
            escape(&item.title),
            escape(&url),
            clock::format_rfc3339(item.first_seen_at),
            item.published_at
                .map(|at| format!("<published>{}</published>", clock::format_rfc3339(at)))
                .unwrap_or_default(),
            escape(&item.source),
            escape(&topics[*index].name),
            item.tags
                .iter()
                .map(|tag| format!(r#"<category term="{}"/>"#, escape(tag)))
                .collect::<String>(),
            escape(&item.summary),
        );
    }
    xml.push_str("</feed>");
    Ok(conditional(
        &headers,
        &Rendered::new(xml),
        "application/atom+xml; charset=utf-8",
    ))
}

/// Whether the client already holds the version `etag` names, as `If-None-Match` says.
/// Proxies that recompress the body (Cloudflare does) downgrade the tag to W/"...";
/// If-None-Match is defined as a weak comparison anyway.
pub(crate) fn unchanged(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|candidate| {
                let candidate = candidate.trim();
                candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
            })
        })
}

/// Serves a rendered body, or 304 when the client already holds this exact version.
pub(crate) fn conditional(
    headers: &HeaderMap,
    rendered: &Rendered,
    content_type: &'static str,
) -> Response {
    let mut response = if unchanged(headers, &rendered.etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        (
            [(header::CONTENT_TYPE, content_type)],
            rendered.body.clone(),
        )
            .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(&rendered.etag).expect("a quoted hex digest is a valid header"),
    );
    headers.insert(header::CACHE_CONTROL, PUBLIC_CACHE_CONTROL);
    response
}

/// A strong validator over the exact response bytes; 128 bits is far past the point where
/// an accidental collision matters for cache revalidation.
fn entity_tag(body: &str) -> String {
    let digest = Sha256::digest(body.as_bytes());
    let mut tag = String::with_capacity(34);
    tag.push('"');
    for byte in digest.iter().take(16) {
        let _ = write!(tag, "{byte:02x}");
    }
    tag.push('"');
    tag
}
