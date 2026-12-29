use super::*;
use crate::{
    fetch::{parse_reply, request_body, validate},
    test_support::topic,
};
use std::future::ready;

const START: &str = "2026-12-18T00:00:00Z";
const END: &str = "2026-12-19T00:00:00Z";

fn window() -> NewsWindow {
    NewsWindow {
        start: parse_time(START).unwrap(),
        end: parse_time(END).unwrap(),
    }
}

fn known(url: &str) -> Known {
    Known {
        title: "Old".into(),
        url: url.into(),
    }
}

#[tokio::test]
async fn only_new_open_technical_roles_reach_the_editor() {
    let topic = topic("jobs");
    let earlier = [known(
        "https://boards.greenhouse.io/anthropic/jobs/4?gh_src=x",
    )];
    let role = |id, title: &str, date: &str| {
        json!({
            "id":id, "title":title, "location":{"name":"Seattle"}, "first_published":date,
            "updated_at":START, "absolute_url":format!("https://job-boards.greenhouse.io/anthropic/jobs/{id}"),
            "content":"&lt;p&gt;You will: build tools. You have: Rust &amp;amp; CUDA.&lt;/p&gt;"
        })
    };
    let first = role(1, "Compiler Engineer", START);
    let mut closed = role(2, "Data Engineer", START);
    closed["application_deadline"] = json!(START);
    let list = json!({"jobs":[first, closed,
        role(3,"Research Engineer","2026-08-30T00:00:00Z"),role(4,"Software Engineer",START),
        role(5,"Hardware Engineer",END),role(6,"Graphic Designer",START)
    ]});
    let read = |url: String, _: Content| {
        ready(match url.as_str() {
            "https://boards-api.greenhouse.io/v1/boards/anthropic/jobs" => {
                Ok(list.to_string().into_bytes())
            }
            "https://boards-api.greenhouse.io/v1/boards/anthropic/jobs/1" => {
                Ok(first.to_string().into_bytes())
            }
            _ if url.ends_with("/jobs") || url.ends_with(".xml") => {
                Err(AppError::ServiceUnavailable("offline".into()))
            }
            _ => panic!("unexpected detail requested: {url}"),
        })
    };
    let leads = discover(&topic, &earlier, window(), read).await;
    assert_eq!(leads.len(), 1);
    assert_eq!(
        leads[0].text,
        "Seattle\nYou will: build tools. You have: Rust & CUDA."
    );
    let request = request_body(&topic, window().end, &earlier, window(), "", &leads);
    assert!(request["input"].as_str().unwrap().contains("Rust & CUDA"));
    assert_eq!(
        request["tools"],
        json!([{"type":"web_search"},{"type":"x_search"}])
    );

    let response = json!({"items":[
        {"url":"https://boards.greenhouse.io/anthropic/jobs/1?gh_src=ad","source":"model","title":"岗位","summary":"工具","published_at":END},
        {"url":"https://example.com/news","title":"其他","summary":"补充","source":"作者","published_at":START}
    ]});
    let mut result = parse_reply(
        json!({"status":"completed","output":[{"type":"message","content":[
        {"type":"output_text","text":response.to_string()}]}]}),
    )
    .unwrap();
    reconcile(&mut result, &leads);
    assert_eq!(result.payload["official"]["offered"], 1);
    assert_eq!(result.payload["official"]["matched"], 1);
    assert_eq!(
        result.payload["official"]["offers"][first["absolute_url"].as_str().unwrap()],
        "Anthropic"
    );
    assert_eq!(result.candidates[1].source, "作者");
    let job = validate(result.candidates.remove(0), window().start).unwrap();
    assert_eq!(job.published_at, Some(window().start));
    assert_eq!(job.source, "Anthropic");
    assert_eq!(job.url, first["absolute_url"]);
}

#[tokio::test]
async fn workday_uses_the_matching_job_posting_not_sitemap_dates_or_footer_text() {
    let base = "https://nvidia.wd5.myworkdayjobs.com/NVIDIAExternalCareerSite/job/US";
    let xml = format!(
        "<urlset><url><loc>{base}/Engineer_JR90</loc><lastmod>2025-01-01</lastmod></url>
        <url><loc>{base}/Engineer_JR89-1</loc></url><url><loc>{base}/Engineer_JR88</loc></url>
        <url><loc>https://other.example.com/Engineer_JR100</loc></url></urlset>"
    );
    let earlier = [known(&format!("{base}/Other-Engineer_JR89"))];
    let read = |url: String, _: Content| {
        ready(if url.ends_with("/jobs") {
            Ok(br#"{"jobs":[]}"#.to_vec())
        } else if url.ends_with("siteMap.xml") {
            Ok(xml.as_bytes().to_vec())
        } else {
            assert!(url.ends_with("_JR90") || url.ends_with("_JR88"));
            let data = json!({"@type":"JobPosting","identifier":{"value":"JR90"},"title":"Engineer","datePosted":"2026-12-18",
            "description":"You will: build drivers. You have: C++. Benefits subject to eligibility requirements."});
            Ok(format!(r#"<script type="application/ld+json">{data}</script>"#).into_bytes())
        })
    };
    let leads = discover(&topic("jobs"), &earlier, window(), read).await;
    assert_eq!(leads.len(), 1);
    assert_eq!(leads[0].published_at, "2026-12-18");
    assert!(leads[0].text.contains("build drivers. You have: C++"));
}

#[tokio::test]
async fn github_polls_each_repository_once_and_keeps_fresh_stable_releases() {
    let history = [
        known("https://github.com/Org/Tool/releases/tag/v1"),
        known("https://github.com/org/tool"),
        known("https://other.org/org/tool"),
        known("https://github.com/org%2ftool/other"),
    ];
    let release = |tag: &str, date: &str| {
        json!({
            "tag_name":tag, "published_at":date, "draft":tag=="draft", "prerelease":tag=="beta",
            "html_url":format!("https://github.com/Org/Tool/releases/tag/{tag}"),
            "body":"Fixes #11",
        })
    };
    let mut other = release("v3", START);
    other["html_url"] = json!("https://github.com/org/different/releases/tag/v3");
    let calls = std::cell::Cell::new(0);
    let read = |url: String, _: Content| {
        assert_eq!(
            url,
            "https://api.github.com/repos/org/tool/releases?per_page=3"
        );
        calls.set(calls.get() + 1);
        ready(Ok(json!([
            other,
            release("v1", START),
            release("draft", START),
            release("beta", START),
            release("old", "2026-12-17T23:59:59Z"),
            release("v2", START),
            release("late", END)
        ])
        .to_string()
        .into_bytes()))
    };
    let leads = discover(&topic("github"), &history, window(), read).await;
    assert_eq!(calls.get(), 1);
    assert_eq!(leads.len(), 1);
    assert_eq!(leads[0].title, "org/tool v2");
}

#[tokio::test]
async fn missing_sources_preserve_search_and_personal_topics_do_not_contact_providers() {
    let history = [known("https://github.com/org/tool")];
    for id in ["jobs", "github"] {
        let mut topic = topic(id);
        let leads = discover(&topic, &history, window(), |_, _| {
            ready(Ok(b"invalid".to_vec()))
        })
        .await;
        let body = request_body(&topic, window().end, &history, window(), "", &leads);
        assert!(!body.to_string().contains("直采候选"));
        assert_eq!(body["tools"].as_array().unwrap().len(), 2);
        topic.owner_user_id = Some(1);
        let no_requests = |_, _| -> std::future::Ready<Result<Vec<u8>>> { panic!("private topic") };
        assert!(
            discover(&topic, &history, window(), no_requests)
                .await
                .is_empty()
        );
    }
}

#[test]
fn search_and_direct_links_share_identity_only_in_their_public_topic() {
    let jobs = topic("jobs");
    let mut duplicate = repeated_source(
        &jobs,
        &[known(
            "https://boards.greenhouse.io/anthropic/jobs/123?gh_src=old",
        )],
    );
    assert!(duplicate(
        "https://job-boards.greenhouse.io/anthropic/jobs/123"
    ));
    assert!(!duplicate(
        "https://nvidia.wd5.myworkdayjobs.com/NVIDIAExternalCareerSite/job/US/Research_JR23"
    ));
    assert!(duplicate(
        "https://nvidia.wd5.myworkdayjobs.com/en-US/NVIDIAExternalCareerSite/job/EU/Research_JR23-1"
    ));
    let github = topic("github");
    let mut duplicate = repeated_source(&github, &[]);
    assert!(!duplicate("https://github.com/Project/Lib/releases/tag/v2"));
    assert!(duplicate(
        "https://github.com/project/lib/releases/tag/v2#notes"
    ));
    assert!(!duplicate("https://github.com/project/lib/releases/tag/V2"));
    let other = topic("x");
    let mut duplicate = repeated_source(&other, &[]);
    for _ in 0..2 {
        assert!(!duplicate("https://github.com/project/lib/releases/tag/v2"));
    }
}

#[tokio::test]
async fn repository_budget_rotates_and_stops_on_throttling() {
    let github = topic("github");
    let history: Vec<_> = (0..20)
        .map(|n| known(&format!("https://github.com/org/tool{n}")))
        .collect();
    let requests = std::cell::RefCell::new(HashSet::new());
    let read = |url: String, _: Content| {
        assert!(requests.borrow_mut().insert(url));
        ready(Ok(b"[]".to_vec()))
    };
    let mut period = window();
    for count in [10, 20] {
        discover(&github, &history, period, read).await;
        assert_eq!(requests.borrow().len(), count);
        period.end += crate::clock::MINUTE * github.interval_minutes as u32;
    }
    let calls = std::cell::Cell::new(0);
    let throttle = |_: String, _: Content| {
        calls.set(calls.get() + 1);
        let response = axum::http::Response::builder()
            .status(429)
            .body("")
            .unwrap();
        let error = reqwest::Response::from(response)
            .error_for_status()
            .unwrap_err();
        ready(Err(AppError::Http(error)))
    };
    discover(&github, &history, window(), throttle).await;
    assert_eq!(calls.get(), 1);
}

pub(super) fn sample(source: &str, id: usize) -> Lead {
    Lead {
        source: source.into(),
        title: format!("Update {id}"),
        url: Url::parse(&format!("https://example.org/{id}")).unwrap(),
        published_at: START.into(),
        text: "e".repeat(320),
        discussed_url: None,
    }
}

#[test]
fn ranking_preserves_variety_and_requires_substantial_sources_before_limiting_search() {
    let mut leads: Vec<_> = (0..10).map(|i| sample("A", i)).collect();
    let mut t = topic("jobs");
    t.max_items = 10;
    assert!(!well_covered(&t, &leads));
    leads[9].source = "B".into();
    leads[9].text.clear();
    assert!(!well_covered(&t, &leads));
    leads[9].text = "正文".repeat(150);
    let body = request_body(&t, window().end, &[], window(), "", &leads);
    assert_eq!(body["max_turns"], 4);
    assert_eq!(
        body["tools"],
        json!([{"type":"web_search"},{"type":"x_search"}])
    );
    t.model = "other".into();
    assert!(
        request_body(&t, window().end, &[], window(), "", &leads)
            .get("max_turns")
            .is_none()
    );

    leads.push(sample("C", 10));
    leads.push(sample("C", 10));
    let ranked = prioritize(
        leads,
        &[known("https://example.org/1?utm_source=news")],
        &HashMap::from([("B".into(), 500), ("A".into(), 100)]),
        10,
    );
    assert_eq!(ranked.len(), 10);
    assert_eq!(ranked[0].source, "B");
    assert_eq!(ranked[1].source, "C");
    assert_eq!(ranked[2].source, "A");
    assert!(ranked.iter().all(|lead| lead.url.path() != "/1"));
}

#[tokio::test]
async fn paper_feeds_keep_complete_dates_and_deduplicate_references() {
    use streams::{Stream::*, source};
    let crossref = source("Science", &[], Crossref);
    let data = json!({"message":{"items":[
        {"title":["Short date"],"DOI":"10.1234/a","published":{"date-parts":[[2026,12]]}},
        {"title":["A <i>test</i>"],"DOI":"10.1234/B","published":{"date-parts":[[2026,12,18]]}}
    ]}});
    let mut leads = crossref
        .download(&|_, _| ready(Ok(data.to_string().into_bytes())))
        .await
        .unwrap();
    assert_eq!(leads.len(), 1);
    assert_eq!(leads[0].title, "A test");
    assert_eq!(leads[0].published_at, START);

    let semantic = source("Scholar", &[], SemanticScholar);
    let data = json!({"data":[
        {"title":"No date","url":"https://example.org/x","publicationDate":null},
        {"title":"Same DOI","publicationDate":"2026-12-18","externalIds":{"DOI":"10.1234/b"}},
        {"title":"Same paper","publicationDate":"2026-12-18","externalIds":{"ArXiv":"2612.34567"}}
    ]});
    leads.extend(
        semantic
            .download(&|_, _| ready(Ok(data.to_string().into_bytes())))
            .await
            .unwrap(),
    );
    let earlier = [known("https://arxiv.org/pdf/2612.34567v2.pdf")];
    assert_eq!(prioritize(leads, &earlier, &HashMap::new(), 10).len(), 1);
    assert!(repeated_source(&topic("frontier"), &earlier)(
        "https://arxiv.org/abs/2612.34567"
    ));
}

#[tokio::test]
async fn communities_keep_discussion_and_target_separate() {
    use streams::{Stream::*, source};
    let hn = source("HN", &[], HackerNews);
    let data = json!({"hits":[{"title":"Project","created_at":START,"points":65,"num_comments":9,"objectID":"123","url":"https://github.com/o/r"}]});
    let mut leads = hn
        .download(&|_, _| ready(Ok(data.to_string().into_bytes())))
        .await
        .unwrap();
    assert_eq!(
        leads[0].url.as_str(),
        "https://news.ycombinator.com/item?id=123"
    );
    assert_eq!(
        leads[0].discussed_url.as_ref().unwrap().host_str(),
        Some("github.com")
    );
    let lob = source("Lobsters", &[], Lobsters);
    let data = json!([{"title":"Project repost","created_at":START,"score":12,"comment_count":5,"comments_url":"https://lobste.rs/s/123","url":"https://github.com/o/r?utm_source=a"}]);
    leads.extend(
        lob.download(&|_, _| ready(Ok(data.to_string().into_bytes())))
            .await
            .unwrap(),
    );
    assert_eq!(leads.len(), 2);
    assert_eq!(prioritize(leads, &[], &HashMap::new(), 10).len(), 1);
}

#[tokio::test]
async fn publisher_feeds_skip_undated_articles_and_untrusted_links() {
    use streams::{Stream::*, source};
    let feed = source("Example", &[], Feed("https://example.org/blog/rss"));
    let xml=br#"<feed xmlns="http://www.w3.org/2005/Atom"><title>News</title><id>new</id>
      <entry><id>one</id><title>Publication</title><published>2026-12-18T08:00:00+08:00</published><link href="/post"/><summary>Notes</summary></entry>
      <entry><id>two</id><title>Update</title><updated>2026-12-18T00:00:00Z</updated><link href="/old"/></entry>
      <entry><id>three</id><title>Private</title><published>2026-12-18T00:00:00Z</published><link href="https://127.0.0.1/"/></entry>
    </feed>"#;
    let leads = feed
        .download(&|_, _| ready(Ok(xml.to_vec())))
        .await
        .unwrap();
    assert_eq!(leads.len(), 1);
    assert_eq!(leads[0].published_at, START);
    assert_eq!(leads[0].text, "Notes");

    let news = source("DeepSeek", &[], DeepSeek);
    let leads=news.download(&|url,_|ready(Ok(if url.ends_with("/news/news261218/"){
        br#"<a href="/news/news261218/">New API 2026/12/18</a>"#.to_vec()
    }else{
        br#"<a href="/news/news999/../../fake">News</a><a href="/news/news261218/">News</a>"#.to_vec()
    }))).await.unwrap();
    assert_eq!(leads[0].published_at, "2026-12-18");
    assert_eq!(leads[0].title, "New API");
}

#[tokio::test]
#[ignore = "requires the disposable NEWS_READS_TEST_DATABASE_URL"]
async fn postgres_source_ranking_credits_only_actual_first_run_inserts() {
    let url = std::env::var("NEWS_READS_TEST_DATABASE_URL").unwrap();
    crate::db::assert_disposable(&url, "news_reads_test");
    let pool = crate::db::connect(&url, 1).await.unwrap();
    let mut db = pool.get().await.unwrap();
    let tx = db.transaction().await.unwrap();
    let id = uuid::Uuid::new_v4();
    tx.run(
        "INSERT INTO topics(id,name,brief) VALUES ('ranking-test','Test','Test')",
        &[],
    )
    .await
    .unwrap();
    let payload =
        json!({"official":{"offers":{"https://example.org/a":"A","https://example.org/b":"B"}}});
    tx.run(
        "INSERT INTO runs(id,topic_id,triggered_by,status,model,payload)
         VALUES ($1,'ranking-test','manual','ok','test',$2)",
        &[&id, &payload],
    )
    .await
    .unwrap();
    tx.run("INSERT INTO items(id,topic_id,day,fingerprint,title,summary,url,first_run_id)
        VALUES (gen_random_uuid(),'ranking-test',CURRENT_DATE,sha256('a'),'A','A','https://example.org/a',$1),
        (gen_random_uuid(),'ranking-test',CURRENT_DATE,sha256('b'),'B','B','https://example.org/b',NULL)",
        &[&id],
    ).await.unwrap();
    assert_eq!(
        history(&tx, "ranking-test").await.unwrap(),
        HashMap::from([("A".into(), 400), ("B".into(), 200)])
    );
    tx.run(
        "UPDATE runs SET started_at=now()-interval '4 days' WHERE id=$1",
        &[&id],
    )
    .await
    .unwrap();
    assert!(history(&tx, "ranking-test").await.unwrap().is_empty());
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn fixed_ai_sources_use_stable_versions_and_public_model_owners() {
    use streams::{Stream::*, source};
    let cli = source("Publisher", &[], Latest("org/cli"));
    let releases = cli
        .download(&|url, _| {
            assert_eq!(url, "https://api.github.com/repos/org/cli/releases/latest");
            ready(Ok(
                json!({"html_url":"https://github.com/Org/Cli/releases/tag/v3",
                    "published_at":START,"draft":false,"prerelease":false,"tag_name":"v3"
                })
                .to_string()
                .into_bytes(),
            ))
        })
        .await
        .unwrap();
    assert_eq!(releases[0].source, "Publisher");
    let publisher = source("Qwen", &[], Models("Qwen"));
    let cards = json!([
        {"id":"Qwen/Open","createdAt":START,"private":false},
        {"id":"Qwen/Closed","createdAt":START,"private":true},
        {"id":"someone/Qwen","createdAt":START,"private":false},
    ]);
    let leads = publisher
        .download(&|_, _| ready(Ok(cards.to_string().into_bytes())))
        .await
        .unwrap();
    assert_eq!(leads.len(), 1);
    assert_eq!(leads[0].url.as_str(), "https://huggingface.co/Qwen/Open");
    let blog = source(
        "Hugging Face",
        &[],
        Feed("https://huggingface.co/blog/feed.xml"),
    );
    assert!(blog.relevant("china-ai", &leads[0]));
    assert!(!blog.relevant("china-ai", &sample("Other", 1)));
}
