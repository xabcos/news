use super::{Cursor, PublicItem, Rendered, Snapshot, conditional, entity_tag, escape, page};
use crate::{clock, reading::Reader};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use std::sync::Arc;
use uuid::Uuid;

const NEWS: &str = "x";

/// Compare both read paths while the catalogue and travel fixtures have real associations.
pub(crate) async fn check_stored_page(state: &crate::state::AppState, topic: &str) {
    let day = clock::Day::today();
    let snapshot = state.digest.snapshot(state, topic, day).await.unwrap();
    assert!(!snapshot.items.is_empty());
    let pages = super::store::pages(
        state,
        &[topic],
        day,
        Reader::Public,
        None,
        None,
        super::MAX_LIMIT,
    )
    .await
    .unwrap();
    let stored = &pages[topic];
    assert_eq!(stored.total, snapshot.items.len());
    assert_eq!(stored.updated_at, snapshot.updated_at);
    assert_eq!(
        serde_json::to_value(&stored.items).unwrap(),
        serde_json::to_value(&snapshot.items).unwrap()
    );
    // The browser's first page is shared until this topic changes. Preview and
    // dated requests must never borrow the public page's slot.
    let mut query = super::DigestQuery {
        topic: Some(topic.into()),
        day: None,
        limit: Some(super::TOPIC_PAGE_LIMIT),
        after: None,
        compact: false,
    };
    let render = |reader| state.digest.render(state, &query, reader);
    let public = render(Reader::Public).await.unwrap();
    assert!(Arc::ptr_eq(&public, &render(Reader::Public).await.unwrap()));
    assert!(!Arc::ptr_eq(&public, &render(Reader::Admin).await.unwrap()));
    state.digest.refresh(state, topic, day).await.unwrap();
    let current = render(Reader::Public).await.unwrap();
    assert!(!Arc::ptr_eq(&public, &current));
    query.day = Some(day);
    let dated = state
        .digest
        .render(state, &query, Reader::Public)
        .await
        .unwrap();
    assert!(!Arc::ptr_eq(&current, &dated));
}

/// Items are told apart by `importance`; `published_at` grows with `n`, so higher `n`
/// is newer and sorts first among unpinned items.
fn item(n: u8, pinned: bool) -> PublicItem {
    let base = clock::parse_rfc3339("2026-09-07T00:00:00Z").expect("valid");
    PublicItem {
        id: Uuid::from_u128(u128::from(n) + 1),
        title: String::new(),
        summary: String::new(),
        title_en: String::new(),
        summary_en: String::new(),
        url: String::new(),
        source: String::new(),
        published_at: Some(base + clock::MINUTE * u32::from(n)),
        first_seen_at: base,
        tags: Vec::new(),
        tags_en: Vec::new(),
        importance: i16::from(n),
        pinned,
        image: None,
        job: None,
        travel: None,
        catalog: None,
        hidden: false,
    }
}

fn marks(items: &[PublicItem]) -> Vec<i16> {
    items.iter().map(|item| item.importance).collect()
}

#[test]
fn cursors_round_trip_and_reject_garbage() {
    let cursor = Cursor::of(NEWS, &item(3, true));
    assert_eq!(
        Cursor::decode(&cursor.encode()).expect("valid cursor"),
        cursor
    );
    assert!(Cursor::decode("").is_err());
    assert!(Cursor::decode("not base64!").is_err());
    assert!(Cursor::decode(&URL_SAFE_NO_PAD.encode(br#"{"p":1}"#)).is_err());
    assert!(Cursor::decode(&"a".repeat(257)).is_err());
}

#[test]
fn display_order_puts_pinned_first_and_undated_last() {
    let mut undated = item(9, false);
    undated.published_at = None;
    let mut snapshot = Snapshot {
        items: vec![item(1, false), undated, item(2, true), item(3, false)],
        ..Snapshot::default()
    };
    snapshot
        .items
        .sort_by_key(|item| std::cmp::Reverse(Cursor::of(NEWS, item)));
    assert_eq!(marks(&snapshot.items), vec![2, 3, 1, 9]);
}

#[test]
fn pages_continue_after_a_key_even_when_the_snapshot_changed() {
    let mut snapshot = Snapshot {
        items: (0..7).map(|n| item(n, n % 5 == 0)).collect(),
        ..Snapshot::default()
    };
    snapshot
        .items
        .sort_by_key(|item| std::cmp::Reverse(Cursor::of(NEWS, item)));
    // Pinned 5 and 0 lead; the rest run newest first.
    assert_eq!(marks(&snapshot.items), vec![5, 0, 6, 4, 3, 2, 1]);

    let (first, next) = page(NEWS, &snapshot.items, None, 3);
    assert_eq!(marks(first), vec![5, 0, 6]);
    let cursor = Cursor::decode(next.as_deref().expect("more pages")).expect("valid");

    let (second, next) = page(NEWS, &snapshot.items, Some(cursor), 3);
    assert_eq!(marks(second), vec![4, 3, 2]);
    let last = Cursor::decode(next.as_deref().expect("one more page")).expect("valid");
    let (third, next) = page(NEWS, &snapshot.items, Some(last), 3);
    assert_eq!(marks(third), vec![1]);
    assert!(next.is_none());

    // An item from the first page is hidden and a newer one arrives: an offset would
    // now skip or repeat an item, the key does neither.
    snapshot.items.retain(|entry| entry.importance != 0);
    snapshot.items.push(item(8, false));
    snapshot
        .items
        .sort_by_key(|item| std::cmp::Reverse(Cursor::of(NEWS, item)));
    let (second_again, _) = page(NEWS, &snapshot.items, Some(cursor), 3);
    assert_eq!(marks(second_again), vec![4, 3, 2]);

    // A key past everything yields an empty page and no cursor.
    let (empty, next) = page(
        NEWS,
        &snapshot.items,
        Some(Cursor::of(NEWS, &item(1, false))),
        3,
    );
    assert!(empty.is_empty());
    assert!(next.is_none());
}

#[test]
fn pictures_lead_with_their_newest_run_whatever_the_post_times() {
    // 1 and 2 came in one run, 1 with the newest post; 0, the oldest post, came in the
    // next run.
    let mut items = (0..3).map(|n| item(n, false)).collect::<Vec<_>>();
    items[1].published_at = items[1].published_at.map(|at| at + clock::MINUTE * 10);
    items[0].first_seen_at += clock::MINUTE * 32;
    let order = |topic: &str| {
        let mut items = items.clone();
        items.sort_by_key(|item| std::cmp::Reverse(Cursor::of(topic, item)));
        items
    };
    // News pictures (𝑷) keep the post time.
    for news in [NEWS, "p"] {
        assert_eq!(marks(&order(news)), vec![1, 2, 0]);
    }
    // 𝑾, AI 创作 and 趣图 count no post time, not even within a run, where the id settles it.
    for topic in ["w", "creations", "fun"] {
        let pictures = order(topic);
        assert_eq!(marks(&pictures), vec![0, 2, 1]);

        let (first, next) = page(topic, &pictures, None, 2);
        assert_eq!(marks(first), vec![0, 2]);
        let cursor = Cursor::decode(next.as_deref().expect("one more page")).expect("valid");
        let (second, next) = page(topic, &pictures, Some(cursor), 2);
        assert_eq!(marks(second), vec![1]);
        assert!(next.is_none());
    }
}

#[test]
fn revalidates_with_strong_weak_and_wildcard_tags() {
    let rendered = Rendered::new(r#"{"day":"2026-09-03"}"#.into());
    let fresh = conditional(&HeaderMap::new(), &rendered, "application/json");
    assert_eq!(fresh.status(), StatusCode::OK);
    assert_eq!(
        fresh.headers().get(header::CACHE_CONTROL).expect("header"),
        "public, max-age=60, stale-while-revalidate=300"
    );
    let tag = fresh.headers().get(header::ETAG).expect("etag").clone();
    assert_eq!(tag, entity_tag(r#"{"day":"2026-09-03"}"#).as_str());

    for candidate in [
        tag.to_str().expect("ascii").to_owned(),
        format!("W/{}", tag.to_str().expect("ascii")),
        "*".to_owned(),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_str(&candidate).expect("header"),
        );
        assert_eq!(
            conditional(&headers, &rendered, "application/json").status(),
            StatusCode::NOT_MODIFIED
        );
    }
    let mut stale = HeaderMap::new();
    stale.insert(header::IF_NONE_MATCH, HeaderValue::from_static("\"nope\""));
    assert_eq!(
        conditional(&stale, &rendered, "application/json").status(),
        StatusCode::OK
    );
}

#[test]
fn escapes_xml() {
    assert_eq!(escape(r#"a<b>&"c""#), "a&lt;b&gt;&amp;&quot;c&quot;");
}
