//! 收藏: the stories a signed-in reader keeps. News is pruned by age (`runner::cleanup_items`),
//! so a bookmark holds the story as its card showed it when it was kept. The list answers in
//! the shape of `/digest` for one topic: the news page draws it with the cards it has, and an
//! agent pages it the same way.
use crate::{
    auth::User,
    db::Db,
    error::{ApiQuery, AppError, Result},
    site::{containing, next_page, parse_after, search_words},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::SystemTime;
use uuid::Uuid;

/// The id the list takes among the news page's topics, which no topic may have.
pub(crate) const TOPIC: &str = "saved";
/// How many an account keeps, at most.
const LIMIT: i64 = 2000;
/// A page of the list.
const PAGE: usize = 30;

/// Copies the card of a story the reader may read: a news item of a topic shown to them or of
/// their own, or a public article. A read and an article are pages of this site, which `path`
/// names. Keeping a story again copies its card anew.
const KEEP: &str = "INSERT INTO bookmarks (user_id, target, card)
    SELECT $1, $2, card FROM (
        SELECT jsonb_build_object('id', i.id, 'title', i.title, 'summary', i.summary,
                   'title_en', i.title_en, 'summary_en', i.summary_en, 'url', i.url,
                   'source', i.source, 'published_at', i.published_at,
                   'first_seen_at', i.first_seen_at, 'tags', i.tags, 'tags_en', i.tags_en,
                   'importance', i.importance)
               || CASE WHEN i.topic_id = 'reads'
                       THEN jsonb_build_object('path', '/reads/' || i.id::text)
                       WHEN i.job IS NOT NULL THEN jsonb_build_object('job', i.job)
                       ELSE '{}'::jsonb END AS card
        FROM items i JOIN topics t ON t.id = i.topic_id
        WHERE i.id = $2 AND NOT i.hidden AND t.enabled AND (t.visible OR $3)
          AND (t.owner_user_id IS NULL OR t.owner_user_id = $1)
        UNION ALL
        SELECT jsonb_build_object('id', a.id, 'title', a.title, 'summary', a.excerpt,
                   'source', w.name, 'published_at', a.published_at,
                   'first_seen_at', a.published_at, 'path', '/articles/' || a.id::text)
        FROM articles a JOIN authors w ON w.user_id = a.author_id JOIN users u ON u.id = a.author_id
        WHERE a.id = $2 AND a.status = 'published' AND u.status
    ) story
    WHERE (SELECT count(*) FROM bookmarks WHERE user_id = $1) < $4
    ON CONFLICT (target, user_id) DO UPDATE SET card = EXCLUDED.card";

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/me/bookmarks", get(list))
        .route("/api/me/bookmarks/ids", get(ids))
        .route("/api/me/bookmarks/{id}", put(save).delete(remove))
        .layer(tower_http::compression::CompressionLayer::new())
}

async fn save(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    let kept = state
        .pool
        .run(KEEP, &[&user.id, &id, &user.is_admin(), &LIMIT])
        .await?;
    if kept == 0 {
        // Nothing there to keep, or no room for it.
        return Err(if held(&state, &user).await? < LIMIT {
            AppError::NotFound("这条内容已经不在了".into())
        } else {
            AppError::Conflict(format!("收藏最多 {LIMIT} 条，先取消几条再收藏").into())
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(state): State<AppState>,
    user: User,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    state
        .pool
        .run(
            "DELETE FROM bookmarks WHERE target = $1 AND user_id = $2",
            &[&id, &user.id],
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// How many the reader keeps.
async fn held(state: &AppState, user: &User) -> Result<i64> {
    state
        .pool
        .value(
            "SELECT count(*) FROM bookmarks WHERE user_id = $1",
            &[&user.id],
        )
        .await
}

/// Every story the reader keeps, by id, for a page to mark its cards.
async fn ids(State(state): State<AppState>, user: User) -> Result<Json<Value>> {
    let ids: Vec<Uuid> = state
        .pool
        .values(
            "SELECT target FROM bookmarks WHERE user_id = $1",
            &[&user.id],
        )
        .await?;
    Ok(Json(json!({ "ids": ids })))
}

#[derive(Deserialize)]
struct Page {
    after: Option<String>,
    q: Option<String>,
}

/// The reader's bookmarks, newest first; `next` comes back as `after`. A story hidden or
/// withdrawn is left out while it is; a page of this site that is gone stays out, and a news
/// item pruned since lives on as its card. `q` keeps the cards that hold each of its words, in
/// either language's title or summary or in the source.
async fn list(
    State(state): State<AppState>,
    user: User,
    ApiQuery(page): ApiQuery<Page>,
) -> Result<Json<Value>> {
    let after = page.after.as_deref().map(parse_after).transpose()?;
    let words = search_words(page.q.as_deref());
    let patterns: Vec<String> = words.split_whitespace().map(containing).collect();
    let mut rows: Vec<(Value, SystemTime, Uuid)> = state
        .pool
        .all(
            "SELECT b.card || jsonb_build_object('saved_at', b.saved_at), b.saved_at, b.target
             FROM bookmarks b
             LEFT JOIN items i ON i.id = b.target
             LEFT JOIN articles a ON a.id = b.target
             LEFT JOIN users u ON u.id = a.author_id
             WHERE b.user_id = $1
               AND COALESCE(a.status = 'published' AND u.status, NOT i.hidden, NOT b.card ? 'path')
               AND ($2::timestamptz IS NULL OR (b.saved_at, b.target) < ($2, $3::uuid))
               AND concat_ws(' ', b.card->>'title', b.card->>'title_en', b.card->>'summary',
                       b.card->>'summary_en', b.card->>'source', b.card#>>'{job,skills}') ILIKE ALL($5)
             ORDER BY b.saved_at DESC, b.target DESC
             LIMIT $4",
            &[
                &user.id,
                &after.map(|(time, _)| time),
                &after.map(|(_, id)| id),
                &(PAGE as i64 + 1),
                &patterns,
            ],
        )
        .await?;
    let next = next_page(&mut rows, PAGE, |&(_, saved_at, target)| (saved_at, target));
    let items: Vec<Value> = rows.into_iter().map(|(card, ..)| card).collect();
    Ok(Json(json!({ "topics": [{
        "id": TOPIC, "next": next, "items": items,
    }] })))
}

/// Runs at the end of the gallery fixture, in its database.
#[cfg(test)]
pub(crate) mod tests {
    use super::{LIMIT, PAGE, TOPIC};
    use crate::{db::Db, reading::tests::session, state::AppState};
    use reqwest::{Client, Method};
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::collections::HashSet;
    use uuid::Uuid;

    /// A signed-in account: its cookie and its id.
    async fn account(state: &AppState, role: &str) -> (String, i64) {
        let cookie = session(state, role).await;
        let id = state
            .pool
            .value("SELECT max(id) FROM users", &[])
            .await
            .unwrap();
        (cookie, id)
    }

    async fn item(state: &AppState, topic: &str, title: &str, hidden: bool) -> Uuid {
        let id = Uuid::new_v4();
        state.pool.run("INSERT INTO items(id,topic_id,day,fingerprint,title,summary,url,hidden) VALUES($1,$2,CURRENT_DATE,$3,$4,'Test',$5,$6)",
            &[&id, &topic, &Sha256::digest(id.as_bytes()).to_vec(),
              &title, &format!("https://example.test/kept/{id}"), &hidden])
            .await.unwrap();
        id
    }

    pub(crate) async fn kept(state: &AppState) {
        let (admin, _) = account(state, "admin").await;
        let (reader, reader_id) = account(state, "user").await;
        let (_, other_id) = account(state, "user").await;
        for (id, visible, owner) in [
            ("kept-shown", true, None),
            ("kept-unseen", false, None),
            ("kept-mine", true, Some(reader_id)),
            ("kept-theirs", true, Some(other_id)),
        ] {
            state.pool.run("INSERT INTO topics(id,name,brief,visible,owner_user_id) VALUES($1,$1,'Test',$2,$3)",
                &[&id, &visible, &owner])
                .await.unwrap();
        }
        state
            .pool
            .run(
                "UPDATE topics SET enabled=true,visible=true WHERE id='reads'",
                &[],
            )
            .await
            .unwrap();
        let shown = item(state, "kept-shown", "Shown", false).await;
        let hidden = item(state, "kept-shown", "Hidden", true).await;
        let unseen = item(state, "kept-unseen", "Unseen", false).await;
        let mine = item(state, "kept-mine", "Mine", false).await;
        let theirs = item(state, "kept-theirs", "Theirs", false).await;
        let read = item(state, "reads", "Read", false).await;
        let article = Uuid::new_v4();
        state.pool.run(
            "INSERT INTO articles (id, author_id, title, body, excerpt, status, published_at)
             SELECT $1, user_id, 'Article', '', 'Opening', 'published', now() FROM authors WHERE name = 'XABC'",
            &[&article],
        )
        .await
        .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::web::router(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Client::builder().no_proxy().build().unwrap();
        let change = |method: Method, cookie: &str, id: Uuid| {
            http.request(method, format!("{base}/api/me/bookmarks/{id}"))
                .header("cookie", cookie)
                .header("sec-fetch-site", "same-origin")
                .send()
        };
        let read_json = |path: String, cookie: &str| {
            let request = http.get(format!("{base}{path}")).header("cookie", cookie);
            async move { request.send().await.unwrap().json::<Value>().await.unwrap() }
        };
        let titles = |cookie: &str| {
            let list = read_json("/api/me/bookmarks".into(), cookie);
            async move {
                list.await["topics"][0]["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| item["title"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>()
            }
        };

        // Keeping needs an account, and a story the reader may read.
        assert_eq!(change(Method::PUT, "", shown).await.unwrap().status(), 401);
        for id in [shown, shown, mine, read, article] {
            assert_eq!(
                change(Method::PUT, &reader, id).await.unwrap().status(),
                204
            );
        }
        for id in [hidden, unseen, theirs, Uuid::new_v4()] {
            assert_eq!(
                change(Method::PUT, &reader, id).await.unwrap().status(),
                404
            );
        }
        assert_eq!(
            change(Method::PUT, &admin, unseen).await.unwrap().status(),
            204
        );

        let ids = read_json("/api/me/bookmarks/ids".into(), &reader).await;
        let ids: HashSet<&str> = ids["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        let expected = [shown, mine, read, article].map(|id| id.to_string());
        assert_eq!(ids, expected.iter().map(String::as_str).collect());
        let list = read_json("/api/me/bookmarks".into(), &reader).await;
        let group = &list["topics"][0];
        assert_eq!(
            (
                &group["id"],
                group["items"].as_array().unwrap().len(),
                &group["next"]
            ),
            (&TOPIC.into(), 4, &Value::Null)
        );
        let cards = group["items"].as_array().unwrap();
        assert_eq!(cards[0]["path"], format!("/articles/{article}"));
        assert_eq!(
            (&cards[0]["summary"], &cards[0]["source"]),
            (&"Opening".into(), &"XABC".into())
        );
        assert_eq!(cards[1]["path"], format!("/reads/{read}"));
        assert_eq!(
            cards[3]["url"],
            format!("https://example.test/kept/{shown}")
        );
        assert!(cards[3].get("path").is_none() && cards[3]["saved_at"].is_string());

        // A story hidden or withdrawn is left out while it is.
        let hide = |hidden: bool| {
            http.patch(format!("{base}/api/admin/items/{shown}"))
                .header("cookie", &admin)
                .header("sec-fetch-site", "same-origin")
                .json(&serde_json::json!({ "hidden": hidden }))
                .send()
        };
        assert_eq!(hide(true).await.unwrap().status(), 200);
        state
            .pool
            .run(
                "UPDATE articles SET status='pending' WHERE id=$1",
                &[&article],
            )
            .await
            .unwrap();
        assert_eq!(titles(&reader).await, ["Read", "Mine"]);
        assert_eq!(hide(false).await.unwrap().status(), 200);
        state
            .pool
            .run(
                "UPDATE articles SET status='published' WHERE id=$1",
                &[&article],
            )
            .await
            .unwrap();
        assert_eq!(titles(&reader).await, ["Article", "Read", "Mine", "Shown"]);
        // Pruned news lives on as its card; a page of ours that is gone does not, and an item an
        // administrator deletes takes its bookmarks along.
        state
            .pool
            .run("DELETE FROM items WHERE id = ANY($1)", &[&vec![mine, read]])
            .await
            .unwrap();
        let deleted = http
            .delete(format!("{base}/api/admin/items/{shown}"))
            .header("cookie", &admin)
            .header("sec-fetch-site", "same-origin")
            .send()
            .await
            .unwrap();
        assert_eq!(deleted.status(), 204);
        assert_eq!(titles(&reader).await, ["Article", "Mine"]);
        for _ in 0..2 {
            assert_eq!(
                change(Method::DELETE, &reader, article)
                    .await
                    .unwrap()
                    .status(),
                204
            );
        }
        assert_eq!(titles(&reader).await, ["Mine"]);

        // The list comes a page at a time, and an account's key reads it but keeps nothing.
        let (collector, collector_id) = account(state, "user").await;
        let mut stories = Vec::new();
        for n in 0..PAGE + 2 {
            stories.push(item(state, "kept-shown", &format!("Story {n}"), false).await);
            assert_eq!(
                change(Method::PUT, &collector, stories[n])
                    .await
                    .unwrap()
                    .status(),
                204
            );
        }
        let first = read_json("/api/me/bookmarks".into(), &collector).await;
        let first = &first["topics"][0];
        assert_eq!(first["items"].as_array().unwrap().len(), PAGE);
        assert_eq!(first["items"][0]["title"], format!("Story {}", PAGE + 1));
        let rest = read_json(
            format!(
                "/api/me/bookmarks?after={}",
                first["next"].as_str().unwrap()
            ),
            &collector,
        )
        .await;
        let rest = &rest["topics"][0];
        assert_eq!(rest["next"], Value::Null);
        let rest: Vec<&str> = rest["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["title"].as_str().unwrap())
            .collect();
        assert_eq!(rest, ["Story 1", "Story 0"]);
        // A search keeps the cards that hold every word, whatever their case.
        let found = read_json("/api/me/bookmarks?q=story%2031".into(), &collector).await;
        let found = found["topics"][0]["items"].as_array().unwrap();
        assert_eq!((found.len(), &found[0]["title"]), (1, &"Story 31".into()));
        let key = format!("xabc_{}", Uuid::new_v4().simple());
        state
            .pool
            .run(
                "UPDATE users SET key_hash=$2 WHERE id=$1",
                &[&collector_id, &Sha256::digest(key.as_bytes()).to_vec()],
            )
            .await
            .unwrap();
        let keyed = |method: Method, path: &str| {
            http.request(method, format!("{base}{path}"))
                .header("authorization", format!("Bearer {key}"))
                .send()
        };
        assert_eq!(
            keyed(Method::GET, "/api/me/bookmarks")
                .await
                .unwrap()
                .status(),
            200
        );
        let refused = keyed(Method::PUT, &format!("/api/me/bookmarks/{}", stories[0]))
            .await
            .unwrap();
        assert_eq!(refused.status(), 403);

        // An account holds so many and no more.
        state.pool.run("INSERT INTO bookmarks(target,user_id,card) SELECT gen_random_uuid(),$1,'{}' FROM generate_series(1,$2::bigint)",
            &[&collector_id, &(LIMIT - PAGE as i64 - 3)])
            .await.unwrap();
        let last = item(state, "kept-shown", "Last", false).await;
        let over = item(state, "kept-shown", "Over", false).await;
        assert_eq!(
            change(Method::PUT, &collector, last)
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(
            change(Method::PUT, &collector, over)
                .await
                .unwrap()
                .status(),
            409
        );
        assert_eq!(
            change(Method::DELETE, &collector, last)
                .await
                .unwrap()
                .status(),
            204
        );
        assert_eq!(
            change(Method::PUT, &collector, over)
                .await
                .unwrap()
                .status(),
            204
        );

        // Every page leads to the list, and an article's page carries its bookmark.
        let page = |path: String| {
            let request = http.get(format!("{base}{path}"));
            async move { request.send().await.unwrap().text().await.unwrap() }
        };
        assert!(page("/".into()).await.contains("href=\"/?topic=saved\""));
        assert!(
            page("/?lang=en".into())
                .await
                .contains("href=\"/?topic=saved&amp;lang=en\"")
        );
        assert!(
            page(format!("/articles/{article}"))
                .await
                .contains(&format!("data-bookmark=\"{article}\""))
        );
        // Bookmarks go with their account.
        state
            .pool
            .run("DELETE FROM users WHERE id=$1", &[&collector_id])
            .await
            .unwrap();
        let left: i64 = state
            .pool
            .value(
                "SELECT count(*) FROM bookmarks WHERE user_id=$1",
                &[&collector_id],
            )
            .await
            .unwrap();
        assert_eq!(left, 0);
        server.abort();
    }
}
