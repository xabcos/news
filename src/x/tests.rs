use super::*;
use crate::{clock, db::Db, test_support::Reply, topics::Topic};
use std::collections::HashMap;

pub(crate) fn window() -> NewsWindow {
    NewsWindow {
        start: SystemTime::now() - clock::HOUR * 24,
        end: SystemTime::now(),
    }
}

pub(crate) fn photo(key: &str, width: u32, height: u32) -> Value {
    json!({ "type": "photo", "url": format!("https://pbs.twimg.com/media/{key}.jpg?name=orig"),
        "width": width, "height": height })
}

pub(crate) fn uploaded(number: u32) -> Reply {
    let stored = json!({
        "direct_link": format!("https://media.example.test/files/{number}.jpg"),
        "expires_at": clock::format_rfc3339(SystemTime::now() + clock::HOUR * 36)
    });
    (
        "200 OK",
        "application/json",
        stored.to_string().into_bytes(),
    )
}

/// The two public services respond independently in the local TLS tests.
pub(crate) fn reply(target: &str, posts: &HashMap<String, Value>) -> Reply {
    let (id, embed) = if let Some(query) = target.strip_prefix("/oembed?") {
        let query = url::form_urlencoded::parse(query.as_bytes()).collect::<HashMap<_, _>>();
        assert_eq!(query["dnt"], "true");
        assert_eq!(query["omit_script"], "true");
        (
            query["url"]
                .strip_prefix("https://x.com/i/status/")
                .unwrap()
                .to_owned(),
            true,
        )
    } else {
        (target.strip_prefix("/2/status/").unwrap().to_owned(), false)
    };
    let Some(post) = posts.get(&id) else {
        return ("404 Not Found", "application/json", b"{}".to_vec());
    };
    let data = if embed {
        let account = post["author"]["screen_name"].as_str().unwrap();
        json!({"url": format!("https://x.com/{account}/status/{id}"),
            "html":"<blockquote class='twitter-tweet'><p>Post</p></blockquote>",
            "author_name":post["author"]["name"]})
    } else {
        let mut status = post.clone();
        status["id"] = json!(id);
        status["type"] = json!("status");
        json!({"code":200, "status":status})
    };
    ("200 OK", "application/json", data.to_string().into_bytes())
}

#[test]
fn post_ids_follow_the_first_status_segment_on_x() {
    assert_eq!(
        post_id("https://twitter.com/user/status/12345/photo/1?s=20").as_deref(),
        Some("12345")
    );
    for url in [
        "invalid",
        "https://example.org/user/status/12345",
        "https://x.com/user/status",
        "https://x.com/user/status/1234",
        "https://x.com/user/status/invalid/status/12345",
    ] {
        assert_eq!(post_id(url), None, "{url}");
    }
}

#[test]
fn reads_media_keys_and_accounts() {
    assert_eq!(
        media_key("https://pbs.twimg.com/media/HTZHv1gaAAAWIqE.jpg").as_deref(),
        Some("HTZHv1gaAAAWIqE")
    );
    assert_eq!(
        media_key("https://pbs.twimg.com/media/HTZHv1gaAAAWIqE?format=jpg&name=large").as_deref(),
        Some("HTZHv1gaAAAWIqE")
    );
    assert!(media_key("https://pbs.twimg.com/profile_images/1/a.jpg").is_none());
    assert!(media_key("https://example.com/media/HTZHv1gaAAAWIqE.jpg").is_none());
    assert!(media_key("https://pbs.twimg.com/media/.jpg").is_none());
    assert_eq!(
        author("https://x.com/Alice_1/status/2105000000000000001").as_deref(),
        Some("alice_1")
    );
    assert!(author("https://x.com/i/status/2105000000000000001").is_none());
    assert!(author("https://example.com/about").is_none());
}

#[test]
fn accepts_only_matching_public_posts_and_their_own_photos() {
    let embed = || Embed {
        url: "https://x.com/PHOTO/status/12345".into(),
        author_name: "Studio".into(),
        html: String::new(),
    };
    let record = json!({
        "code":200, "status":{
            "type":"status", "id":"12345", "created_timestamp":1797580500, "lang":"en",
            "text":"Kyoto & Paris", "likes":79, "possibly_sensitive":false,
            "author":{"screen_name":"photo","name":"Old name","protected":false},
            "media":{"photos":[{"type":"photo","url":"https://pbs.twimg.com/media/Photo1.jpg?name=orig","width":4096,"height":2731}]},
            "quote":{"media":{"photos":[{"type":"photo","url":"https://pbs.twimg.com/media/Other.jpg","width":2048,"height":2048}]}}
        }
    });
    let parse = |data: &Value| verified("12345", embed(), &serde_json::to_vec(data).unwrap());
    let post = parse(&record).unwrap();
    assert_eq!(post.user.name, "Studio");
    assert_eq!(post.words(), "Kyoto & Paris");
    assert_eq!(post.likes, Some(79));
    assert_eq!(
        crate::clock::format_rfc3339(post.created_at),
        "2026-12-18T07:55:00Z"
    );
    assert_eq!(
        post.photos().map(|(key, _)| key).collect::<Vec<_>>(),
        ["Photo1"]
    );
    for error in [
        json!({"code":404}),
        json!({"code":410}),
        json!({"code":200,"status":{"type":"tombstone"}}),
    ] {
        assert!(matches!(
            parse(&error),
            Err(AppError::ServiceUnavailable(_))
        ));
    }
    for (path, value) in [
        ("/status/id", json!("12346")),
        ("/status/author/screen_name", json!("other")),
        ("/status/author/protected", json!(true)),
        ("/status/possibly_sensitive", Value::Null),
        ("/status/created_timestamp", json!(-1)),
        (
            "/status/media/photos/0/url",
            json!("https://example.com/media/Photo1.jpg"),
        ),
        ("/status/media/photos/0/width", json!(0)),
        ("/status/type", json!("tombstone")),
        ("/status", Value::Null),
        ("/code", json!(429)),
    ] {
        let mut invalid = record.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(parse(&invalid).is_err(), "{path}");
    }
    let mut warned = record.clone();
    warned["status"]["media"]["all"] = json!([{"sensitive_media_warning":{}}]);
    assert!(parse(&warned).unwrap().sensitive());
    let mut text_only = record;
    text_only["status"]["media"] = json!({});
    text_only["status"]["possibly_sensitive"] = Value::Null;
    assert_eq!(parse(&text_only).unwrap().photos().count(), 0);
}

#[test]
fn rejects_panoramas_that_would_be_too_small_when_mirrored() {
    for (width, height, expected) in [
        (4000, 1000, false),
        (1000, 4000, false),
        (4000, 1100, true),
        (1200, 320, true),
        (1100, 319, false),
        (320, 1000, true),
        (999, 999, false),
    ] {
        let photo: Photo = serde_json::from_value(json!({
            "type":"photo", "url":"https://pbs.twimg.com/media/p.jpg", "width":width, "height":height
        })).unwrap();
        assert_eq!(photo.suitable_for_feed(), expected, "{width} × {height}");
    }
}

#[test]
fn only_an_entire_batch_of_missing_x_posts_needs_a_retry() {
    let mut payload = json!({});
    for (missing, other, kept, outage) in [
        (2, Skip::InvalidUrl, 0, false),
        (3, Skip::InvalidUrl, 0, true),
        (3, Skip::Rejected("照片尺寸过小"), 0, false),
        (3, Skip::InvalidUrl, 1, false),
    ] {
        let mut skipped = Skips::default();
        for n in 0..missing {
            skipped.push(n.to_string(), Skip::Missing);
        }
        skipped.push("other".into(), other);
        assert_eq!(
            skipped.finish("travel", &mut payload, kept).is_some(),
            outage
        );
    }
}

#[test]
fn a_filtered_post_does_not_mask_a_failure_on_the_remaining_photos() {
    let mut skipped = Skips::default();
    skipped.push("small".into(), Skip::Rejected("照片尺寸过小"));
    skipped.push("deleted".into(), Skip::Missing);
    skipped.push("eligible".into(), Skip::Failed("照片转存失败".into()));
    let mut payload = json!({});
    let error = skipped.finish("travel", &mut payload, 0).unwrap();
    assert!(error.contains("1 条处理出错") && error.contains("照片转存失败"));
    assert_eq!(payload["skipped"].as_array().unwrap().len(), 3);
}

#[test]
fn missing_filtered_or_partially_read_posts_are_not_an_outage() {
    let mut payload = json!({});
    assert!(Skips::default().finish("travel", &mut payload, 0).is_none());
    let mut missing = Skips::default();
    missing.push("deleted".into(), Skip::Missing);
    assert!(missing.finish("travel", &mut payload, 0).is_none());
    let mut rejected = Skips::default();
    rejected.push("small".into(), Skip::Rejected("照片尺寸过小"));
    assert!(rejected.finish("travel", &mut payload, 0).is_none());
    let mut partial = Skips::default();
    partial.push(
        "unavailable".into(),
        Skip::Failed("FxTwitter HTTP 429".into()),
    );
    assert!(partial.finish("travel", &mut payload, 1).is_none());
    assert_eq!(payload["skipped"][0]["reason"], "FxTwitter HTTP 429");
}

/// The runner clears this flag after saving the report, including on failure.
pub(crate) async fn wait_for_run(state: &AppState, topic: &Topic, limit: Duration) {
    tokio::time::timeout(limit, async {
        while state.in_flight().contains(&topic.id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("photo collection did not finish");
}

pub(crate) async fn collect(state: &AppState, topic: &Topic) -> uuid::Uuid {
    let run = crate::runner::start(state, topic, "manual").await.unwrap();
    wait_for_run(state, topic, Duration::from_secs(30)).await;
    run
}

pub(crate) async fn check_recovery(state: &AppState, topic: &Topic, expected: (i32, i32)) -> Value {
    let run = collect(state, topic).await;
    let (status, new, dropped, payload): (String, i32, i32, Option<Value>) = state
        .pool
        .one(
            "SELECT status, new_count, dropped_count, payload FROM runs WHERE id = $1",
            &[&run],
        )
        .await
        .unwrap();
    assert_eq!(status, "ok", "{payload:?}");
    let payload = payload.unwrap();
    assert_eq!((new, dropped), expected, "{payload}");
    payload
}

/// The photo integrations first run with one API offline, then recover using their
/// normal fixtures. Keep the failed run to check the accounting and scheduler state.
pub(crate) async fn check_outage(state: &AppState, topic: &Topic, count: i32, source: &str) {
    let run = collect(state, topic).await;
    let (status, returned, new, dropped, cost, error, payload): (String, i32, i32, i32, i64, String, Value) = state.pool.one(
        "SELECT status, returned_count, new_count, dropped_count, cost_ticks, error, payload FROM runs WHERE id = $1", &[&run]
    ).await.unwrap();
    assert_eq!(status, "failed");
    assert_eq!((returned, new, dropped, cost), (count, 0, count, 30));
    assert!(error.contains(source), "{error}");
    let skipped = payload["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), count as usize);
    assert!(skipped.iter().all(|row| {
        let reason = row["reason"].as_str().unwrap();
        reason == "X 帖子无法读取" || reason.contains(source)
    }));
    let retry: bool = state
        .pool
        .value(
            "SELECT last_status = 'failed' AND consecutive_failures > 0 AND next_run_at IS NOT NULL
         FROM topics WHERE id = $1",
            &[&topic.id],
        )
        .await
        .unwrap();
    assert!(retry);
    state
        .pool
        .run(
            "UPDATE topics SET last_run_at = NULL WHERE id = $1",
            &[&topic.id],
        )
        .await
        .unwrap();
}
