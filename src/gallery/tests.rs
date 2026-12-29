use super::*;
use crate::{
    clock::{self, Day},
    db::Db,
};
use crate::{
    test_support,
    x::tests::{photo, window},
};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::{collections::HashMap, sync::Arc, time::SystemTime};

fn proposal(url: &str, image: Option<&str>) -> NewItem {
    NewItem {
        fingerprint: vec![0; 32],
        title: "海边的风".into(),
        summary: "摄影师在海边拍摄的人像。".into(),
        title_en: "Sea Wind".into(),
        summary_en: "A seaside portrait.".into(),
        url: url.into(),
        source: "Model".into(),
        published_at: None,
        tags: vec!["人像".into()],
        tags_en: vec!["Portrait".into()],
        importance: 4,
        job: None,
        image: image.map(|url| NewsImage {
            url: url.into(),
            source_url: "https://x.com/alice/status/2105000000000000001".into(),
            caption: "海边的人像".into(),
            caption_en: "A portrait by the sea".into(),
            credit: "Alice".into(),
            ..NewsImage::default()
        }),
    }
}

fn post(value: Value) -> Post {
    serde_json::from_value(value).unwrap()
}

#[test]
fn confirms_proposals_with_the_post_record() {
    let created = SystemTime::now() - clock::HOUR * 2;
    let record = || {
        json!({ "created_timestamp": clock::unix_seconds(created), "author": { "protected": false, "name": " Alice ", "screen_name": "Alice_1" },
            "possibly_sensitive": false, "text":"",
            "media": { "photos": [photo("FIRSTkey", 3000, 4000), photo("CHOSEN_key", 2000, 3000)] } })
    };
    let mut item = proposal(
        "https://twitter.com/alice/status/2105000000000000001?s=20",
        Some("https://pbs.twimg.com/media/CHOSEN_key?format=jpg&name=large"),
    );
    confirm(&mut item, "2105000000000000001", post(record()), window()).unwrap();
    assert_eq!(item.url, "https://x.com/Alice_1/status/2105000000000000001");
    assert_eq!(item.source, "Alice");
    assert_eq!(
        item.published_at.map(clock::unix_seconds),
        Some(clock::unix_seconds(created))
    );
    let image = item.image.unwrap();
    assert_eq!(
        image.url,
        "https://pbs.twimg.com/media/CHOSEN_key?format=jpg&name=medium"
    );
    assert_eq!(image.source_url, item.url);
    assert_eq!(image.credit, "Alice @Alice_1");
    assert_eq!((image.width, image.height), (Some(2000), Some(3000)));
    assert_eq!(image.caption, "海边的人像");

    // Without a usable choice the first photograph is taken and the title becomes the caption.
    let mut item = proposal("https://x.com/alice/status/2105000000000000001", None);
    confirm(&mut item, "2105000000000000001", post(record()), window()).unwrap();
    let image = item.image.unwrap();
    assert!(image.url.contains("/FIRSTkey?"));
    assert_eq!(
        (image.caption.as_str(), image.caption_en.as_str()),
        ("海边的风", "Sea Wind")
    );

    let refused = |change: fn(&mut Value)| {
        let mut value = record();
        change(&mut value);
        let mut item = proposal("https://x.com/alice/status/2105000000000000001", None);
        confirm(&mut item, "2105000000000000001", post(value), window()).unwrap_err()
    };
    assert_eq!(
        refused(|value| value["possibly_sensitive"] = json!(true)),
        "X 标记为敏感内容"
    );
    assert_eq!(
        refused(|value| {
            value["media"]["photos"][1]["sensitive_media_warning"] =
                json!({ "adult_content": true })
        }),
        "X 标记为敏感内容"
    );
    assert_eq!(
        refused(|value| {
            value["created_timestamp"] =
                json!(clock::unix_seconds(SystemTime::now() - clock::DAY * 3))
        }),
        "发布时间不在采集窗口内"
    );
    assert_eq!(
        refused(|value| { value["media"] = json!({"videos":[{"type":"video"}]}) }),
        "帖子没有照片"
    );
    assert_eq!(
        refused(|value| value["author"]["screen_name"] = json!("alice/../i")),
        "X 帖子作者无效"
    );
    assert_eq!(
        refused(|value| value["media"]["photos"] = json!([photo("Wide", 4000, 1000)])),
        "照片尺寸过小"
    );
    assert_eq!(
        refused(|value| value["media"]["photos"] = json!([photo("Small", 478, 717)])),
        "照片尺寸过小"
    );
}

// Fail one endpoint while letting the other exercise its real success path.
type Outage = Arc<Mutex<Option<(&'static str, &'static str)>>>;

/// A CONNECT proxy that answers for X and the file server itself, so the clients reach the
/// real host names on port 443 without DNS or privileged ports.
async fn x_and_file_server(
    outage: Outage,
    posts: HashMap<String, Value>,
) -> (reqwest::Certificate, String, tokio::task::JoinHandle<()>) {
    let hosts = [
        "publish.x.com",
        "api.fxtwitter.com",
        "pbs.twimg.com",
        "media.example.test",
    ];
    let photo = test_support::picture(image::ImageFormat::Jpeg, 640, 480, true);
    test_support::proxy(&hosts, move |request| {
        let target = request.target;
        let fault = *outage.lock().unwrap();
        if let Some((_, status)) = fault.filter(|(path, _)| target.starts_with(*path)) {
            (status, "application/json", b"{}".to_vec())
        } else if target.starts_with("/oembed?") || target.starts_with("/2/status/") {
            x::tests::reply(target, &posts)
        } else if target.starts_with("/media/") {
            assert!(target.ends_with("?format=jpg&name=medium"), "{target}");
            ("200 OK", "image/jpeg", photo.clone())
        } else {
            assert_eq!(target, "/upload");
            assert!(
                request.headers.contains("authorization: Bearer test-key"),
                "{}",
                request.headers
            );
            x::tests::uploaded(request.number)
        }
    })
    .await
}

async fn check_timeouts(state: &AppState, topic: &Topic, pool: &deadpool_postgres::Pool) {
    let mut short = state.clone();
    Arc::make_mut(&mut short.config).fetch_timeout = std::time::Duration::from_secs(2);
    // A proxy that never answers CONNECT must leave time to report each unfinished lookup.
    let stalled = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    short.origin_http = reqwest::Client::builder()
        .proxy(reqwest::Proxy::https(format!("http://{}", stalled.local_addr().unwrap())).unwrap())
        .build()
        .unwrap();
    x::tests::check_outage(&short, topic, 7, "核验未完成").await;
    drop(stalled);

    // Hold up INSERT after all the lookups have succeeded. The outer timeout drops execute(),
    // but the model response, cost and already counted exclusions must survive.
    short.origin_http = state.origin_http.clone();
    let mut client = pool.get().await.unwrap();
    let tx = client.transaction().await.unwrap();
    tx.run("LOCK TABLE items IN SHARE MODE", &[]).await.unwrap();
    let run = crate::runner::start(&short, topic, "manual").await.unwrap();
    // After the worker times out, Postgres still needs to release the blocked
    // statement and roll back before that connection can save the run report.
    tokio::time::sleep(short.config.fetch_timeout + std::time::Duration::from_millis(250)).await;
    tx.rollback().await.unwrap();
    x::tests::wait_for_run(&short, topic, std::time::Duration::from_secs(10)).await;
    let recorded: bool = state.pool.value(
        "SELECT status = 'failed' AND error = '抓取超时' AND returned_count = 7 AND new_count = 0
             AND dropped_count = 5 AND cost_ticks = 30 AND input_tokens = 10 AND output_tokens = 20
             AND x_search_calls = 2 AND jsonb_array_length(payload->'items') = 7
             AND jsonb_array_length(payload->'skipped') = 5 FROM runs WHERE id = $1",
        &[&run],
    ).await.unwrap();
    assert!(recorded);
    state
        .pool
        .run(
            "UPDATE topics SET last_run_at=NULL WHERE id=$1",
            &[&topic.id],
        )
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires NEWS_GALLERY_TEST_DATABASE_URL and local test configuration"]
async fn postgres_gallery_keeps_confirmed_photographs_until_their_copies_expire() {
    use axum::{Json, Router, routing::post};
    let database_url =
        std::env::var("NEWS_GALLERY_TEST_DATABASE_URL").expect("disposable database URL");
    crate::db::assert_disposable(&database_url, "news_gallery_test");
    let pool = crate::db::connect(&database_url, 1).await.unwrap();
    // A database left by an earlier run starts over.
    for statement in [
        "DELETE FROM runs WHERE topic_id = 'w'",
        "DELETE FROM items WHERE topic_id = 'w'",
        "UPDATE topics SET enabled = true, last_run_at = NULL, last_status = NULL WHERE owner_user_id IS NULL",
    ] {
        pool.run(statement, &[]).await.unwrap();
    }

    let now = SystemTime::now();
    let id = |n: u64| (2_105_000_000_000_000_000_u64 + n).to_string();
    let record = |account: &str, hours: u32, media: Value| {
        json!({ "possibly_sensitive": false, "created_timestamp": clock::unix_seconds(now - clock::HOUR * hours),
            "author": { "name": account.to_uppercase(), "screen_name": account, "protected":false }, "text":"", "media": {"photos":media} })
    };
    let mut posts = HashMap::new();
    posts.insert(
        id(1),
        record(
            "alice",
            2,
            json!([photo("AliceOne", 3000, 4000), photo("AliceTwo", 2000, 3000)]),
        ),
    );
    let mut sensitive = record("bob", 2, json!([photo("Bob", 3000, 4000)]));
    sensitive["possibly_sensitive"] = json!(true);
    posts.insert(id(2), sensitive);
    let mut video = record("carol", 2, json!([]));
    video["media"] = json!({"videos":[{"type":"video"}]});
    posts.insert(id(3), video);
    posts.insert(
        id(4),
        record("dave", 72, json!([photo("Dave", 3000, 4000)])),
    );
    posts.insert(
        id(5),
        record("Alice", 1, json!([photo("AliceAgain", 3000, 4000)])),
    );
    posts.insert(id(7), record("erin", 3, json!([photo("Erin", 4000, 3000)])));
    let proposals = [
        (
            format!("https://twitter.com/alice/status/{}?s=20", id(1)),
            "AliceTwo",
            vec!["人像"],
        ),
        (
            format!("https://x.com/bob/status/{}", id(2)),
            "Bob",
            vec!["泳装"],
        ),
        (
            format!("https://x.com/carol/status/{}", id(3)),
            "Carol",
            vec!["舞蹈"],
        ),
        (
            format!("https://x.com/dave/status/{}", id(4)),
            "Dave",
            vec!["礼服"],
        ),
        (
            format!("https://x.com/Alice/status/{}", id(5)),
            "AliceAgain",
            vec!["人像"],
        ),
        (
            format!("https://x.com/frank/status/{}", id(6)),
            "Frank",
            vec!["街拍"],
        ),
        (
            format!("https://x.com/erin/status/{}", id(7)),
            "Erin",
            vec!["AI", "人像"],
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (url, key, tags))| {
        json!({
            "title": format!("画面{index}"), "title_en": format!("Picture {index}"),
            "summary": "帖子里的人像。", "summary_en": "A portrait from the post.",
            "url": url, "source": "Model", "published_at": "2000-01-01",
            "tags": tags, "tags_en": tags, "importance": 4,
            "image": { "url": format!("https://pbs.twimg.com/media/{key}.jpg"), "source_url": url,
                "caption": "人像", "caption_en": "Portrait", "credit": "Model" }
        })
    })
    .collect::<Vec<_>>();
    let ai = Router::new().route(
        "/v1/responses",
        post(move |Json(request): Json<Value>| {
            let items = proposals.clone();
            async move {
                assert_eq!(
                    request["tools"],
                    json!([{ "type": "x_search", "enable_image_understanding": true }])
                );
                assert!(request["instructions"].as_str().unwrap().contains("「佳人」"));
                let payload = json!({ "items": items, "cover": null });
                Json(json!({ "status": "completed", "id": "gallery-fixture",
                    "usage": { "input_tokens": 10, "output_tokens": 20, "cost_in_usd_ticks": 30,
                        "server_side_tool_usage_details": { "web_search_calls": 0, "x_search_calls": 2 } },
                    "output": [{ "type": "message", "content": [{ "type": "output_text", "text": payload.to_string() }] }] }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = crate::config::Config::from_env().unwrap();
    config.database_url = database_url;
    config.redis_addr = None;
    config.scheduler_enabled = false;
    config.ai_base_url = format!("http://{}", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    config.tmpfile_base_url = "https://media.example.test".parse().unwrap();
    config.tmpfile_api_key = "test-key".into();
    let ai_server = tokio::spawn(async move { axum::serve(listener, ai).await.unwrap() });
    let outage = Arc::new(Mutex::new(None));
    let (certificate, proxy, origin_server) = x_and_file_server(outage.clone(), posts).await;
    let mut state = AppState::new(config).await.unwrap();
    let client = || {
        reqwest::Client::builder()
            .proxy(reqwest::Proxy::https(&proxy).unwrap())
            .tls_certs_only([certificate.clone()])
            .build()
            .unwrap()
    };
    state.http = client();
    state.origin_http = client();

    let topic: Topic = state
        .pool
        .one("SELECT * FROM topics WHERE id = 'w'", &[])
        .await
        .unwrap();
    assert!(is_gallery(&topic) && topic.enabled && topic.visible);
    assert_eq!(topic.name, "佳人");
    assert_eq!(
        (
            topic.interval_minutes,
            topic.max_items,
            topic.lookback_hours,
            topic.sort_weight
        ),
        (360, 8, 24, 15)
    );
    let catalogue = state
        .digest
        .topics()
        .iter()
        .map(|topic| topic.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(&catalogue[..3], ["x", "p", "w"]);

    for (endpoint, status, expected) in [
        ("/oembed?", "429 Too Many Requests", "X oEmbed HTTP 429"),
        (
            "/oembed?",
            "404 Not Found",
            "X oEmbed 对全部 7 条帖子返回 HTTP 404",
        ),
        ("/oembed?", "410 Gone", "X oEmbed HTTP 410"),
        ("/2/status/", "404 Not Found", "FxTwitter HTTP 404"),
        ("/2/status/", "410 Gone", "FxTwitter HTTP 410"),
    ] {
        *outage.lock().unwrap() = Some((endpoint, status));
        x::tests::check_outage(&state, &topic, 7, expected).await;
    }
    *outage.lock().unwrap() = None;
    check_timeouts(&state, &topic, &pool).await;
    let payload = x::tests::check_recovery(&state, &topic, (2, 5)).await;
    let reasons = payload["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skip| skip["reason"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        [
            "X 标记为敏感内容",
            "帖子没有照片",
            "发布时间不在采集窗口内",
            "同一账号近期已收录",
            "X 帖子无法读取"
        ]
    );

    let today = Day::today();
    let snapshot = state
        .digest
        .snapshot(&state, TOPIC_ID, today)
        .await
        .unwrap();
    // The photographs wait for an administrator's ❤️: readers see none, the preview both.
    assert!(snapshot.items.is_empty());
    assert!(snapshot.preview.iter().all(|item| item.hidden));
    // One run's photographs come in no particular order.
    let photo = |url: &str| {
        snapshot
            .preview
            .iter()
            .find(|item| item.url == url)
            .unwrap()
    };
    let alice_url = format!("https://x.com/alice/status/{}", id(1));
    let erin_url = format!("https://x.com/erin/status/{}", id(7));
    assert_eq!(snapshot.preview.len(), 2);
    let alice = photo(&alice_url);
    assert_eq!(alice.source, "ALICE");
    assert_eq!(
        clock::unix_seconds(alice.published_at.unwrap()),
        clock::unix_seconds(now - clock::HOUR * 2)
    );
    let image = alice.image.as_ref().unwrap();
    assert!(
        image["url"]
            .as_str()
            .unwrap()
            .starts_with("https://media.example.test/files/")
    );
    assert_eq!(
        (image["width"].as_u64(), image["height"].as_u64()),
        (Some(2000), Some(3000))
    );
    assert_eq!(image["credit"], "ALICE @alice");
    assert!(image.get("origin_url").is_none() && image.get("expires_at").is_none());
    assert_eq!(photo(&erin_url).tags, ["AI", "人像"]);
    let origin: String = state
        .pool
        .value(
            "SELECT image->>'origin_url' FROM items WHERE topic_id = 'w' AND url = $1",
            &[&alice_url],
        )
        .await
        .unwrap();
    assert_eq!(
        origin,
        "https://pbs.twimg.com/media/AliceTwo?format=jpg&name=medium"
    );

    // A pinned photograph stays first; then a later run's photograph leads, though its post is
    // the oldest.
    state
        .pool
        .run(
            "UPDATE items SET pinned = true WHERE url = $1",
            &[&alice_url],
        )
        .await
        .unwrap();
    state
        .pool
        .run(
            "INSERT INTO items (id, topic_id, day, fingerprint, title, summary, url, published_at, hidden) \
             VALUES ($1, 'w', $2, $3, 'Later', 'Test', 'https://x.com/later/status/1', $4, true)",
            &[
                &uuid::Uuid::new_v4(),
                &today,
                &vec![7_u8; 32],
                &(now - clock::HOUR * 20),
            ],
        )
        .await
        .unwrap();
    state.digest.refresh(&state, TOPIC_ID, today).await.unwrap();
    let snapshot = state
        .digest
        .snapshot(&state, TOPIC_ID, today)
        .await
        .unwrap();
    let urls = snapshot
        .preview
        .iter()
        .map(|item| item.url.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        urls,
        [&alice_url, "https://x.com/later/status/1", &erin_url]
    );

    // The briefing neither collects nor reads the gallery.
    state
        .pool
        .run("UPDATE topics SET enabled = (id = 'w')", &[])
        .await
        .unwrap();
    crate::runner::collect_briefing(&state, window())
        .await
        .unwrap();
    let runs: i64 = state
        .pool
        .value(
            "SELECT COUNT(*) FROM runs WHERE topic_id = 'w' AND triggered_by = 'briefing'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(runs, 0);

    async fn stored(pool: &impl Db, url: &str) -> Option<(Day, String, SystemTime)> {
        pool.optional(
            "SELECT day, image->>'url', (image->>'expires_at')::timestamptz FROM items WHERE url = $1",
            &[&url],
        )
        .await
        .unwrap()
    }
    async fn expire(pool: &impl Db, url: &str, day: Day) {
        pool.run(
            "UPDATE items SET day = $2, image = jsonb_set(image, '{expires_at}', $3) WHERE url = $1",
            &[
                &url,
                &day,
                &json!(clock::format_rfc3339(SystemTime::now() - clock::MINUTE)),
            ],
        )
        .await
        .unwrap();
    }
    let pool = &state.pool;

    // A recent copy that lapsed, as after an outage, is renewed.
    let (_, lapsed, _) = stored(pool, &alice_url).await.unwrap();
    expire(pool, &alice_url, today).await;
    crate::media::startup_sync(&state).await.unwrap();
    let (_, renewed, expires_at) = stored(pool, &alice_url).await.unwrap();
    assert!(renewed.starts_with("https://media.example.test/files/") && renewed != lapsed);
    assert!(expires_at > SystemTime::now());

    crate::reading::tests::feed(&state).await;
    crate::bookmarks::tests::kept(&state).await;

    ai_server.abort();
    origin_server.abort();
}
