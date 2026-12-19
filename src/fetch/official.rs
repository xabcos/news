//! First-party leads for the existing editorial pass. No separate publishing path.
mod github;
mod hiring;
mod pool;
mod streams;

pub(crate) use pool::SourcePool;

use super::{Fetched, Known, NewsWindow, canonical_url, parse_time};
use crate::{
    db::Db,
    error::{AppError, Result},
    jobs,
    reads::{self, Content},
    state::AppState,
    topics::Topic,
};
use serde::Serialize;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};
use url::Url;

#[derive(Clone, Serialize)]
pub(crate) struct Lead {
    url: Url,
    title: String,
    source: String,
    published_at: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    discussed_url: Option<Url>,
}

// Require substantial excerpts from independent publishers. Discussion scores,
// titles and repository metadata alone never justify a smaller search budget.
pub(super) fn well_covered(topic: &Topic, leads: &[Lead]) -> bool {
    // The science brief explicitly asks for missions and field trials as well as papers.
    if topic.id == "frontier" || leads.len() < 6 {
        return false;
    }
    let mut publishers = HashSet::new();
    let mut detailed = 0;
    for lead in leads {
        if lead.text.chars().nth(299).is_some() {
            detailed += 1;
            publishers.insert(&lead.source);
        }
    }
    detailed >= topic.max_items.clamp(6, 10) as usize && publishers.len() >= 2
}

struct Round {
    window: NewsWindow,
    known: HashSet<String>,
}

impl Round {
    fn fresh(&self, date: &str) -> bool {
        parse_time(date).is_some_and(|at| self.window.contains(at))
    }
    fn seen(&self, url: &Url) -> bool {
        self.known.contains(&key(url))
    }
}

// Alternate board addresses and locale-specific links refer to the same posting.
fn key(url: &Url) -> String {
    hiring::posting_id(url)
        .or_else(|| github::release_id(url))
        .or_else(|| paper_id(url))
        .unwrap_or_else(|| canonical_url(url))
}

fn paper_id(url: &Url) -> Option<String> {
    match url.host_str()? {
        "doi.org" | "dx.doi.org" if url.path().starts_with("/10.") => {
            Some(format!("doi:{}", url.path().to_ascii_lowercase()))
        }
        "arxiv.org" | "www.arxiv.org" => {
            let id = url
                .path()
                .strip_prefix("/abs/")
                .or_else(|| url.path().strip_prefix("/pdf/"))?;
            let id = id.strip_suffix(".pdf").unwrap_or(id);
            let id = id
                .rsplit_once('v')
                .filter(|(_, v)| v.parse::<u32>().is_ok())
                .map_or(id, |(base, _)| base);
            Some(format!("arxiv:{id}"))
        }
        _ => None,
    }
}

/// Apply the same identity to discoveries from X and web search, including
/// rounds when the official API was unavailable.
pub(crate) fn repeated_source<'a>(
    topic: &'a Topic,
    known: &[Known],
) -> impl FnMut(&str) -> bool + 'a {
    let id = move |s: &str| match (topic.owner_user_id, topic.id.as_str()) {
        (None, jobs::TOPIC) => hiring::posting_id(&Url::parse(s).ok()?),
        (None, "github") => github::release_id(&Url::parse(s).ok()?),
        (None, "frontier") => paper_id(&Url::parse(s).ok()?),
        _ => None,
    };
    let mut seen: HashSet<_> = known.iter().filter_map(|item| id(&item.url)).collect();
    move |address| id(address).is_some_and(|key| !seen.insert(key))
}

pub(super) async fn collect(
    state: &AppState,
    topic: &Topic,
    known: &[Known],
    window: NewsWindow,
) -> Vec<Lead> {
    if topic.owner_user_id.is_some()
        || !(matches!(topic.id.as_str(), jobs::TOPIC | "github")
            || streams::SOURCES
                .iter()
                .any(|source| source.topics.contains(&topic.id.as_str())))
    {
        return vec![];
    }
    let deadline = Instant::now() + (state.config.fetch_timeout / 10).min(Duration::from_secs(15));
    let read = |url, content| download(state, deadline, url, content);
    let (mut leads, shared, history) = tokio::join!(
        discover(topic, known, window, read),
        pool::collect(state, &topic.id, window, deadline),
        timeout_at(deadline, history(&state.pool, &topic.id))
    );
    leads.extend(shared);
    if leads.is_empty() {
        return leads;
    }
    let weights = match history {
        Ok(Ok(weights)) => weights,
        Ok(Err(error)) => {
            tracing::warn!(%error, "source ranking unavailable");
            HashMap::new()
        }
        Err(_) => HashMap::new(),
    };
    prioritize(leads, known, &weights, topic.max_items)
}

async fn download(
    state: &AppState,
    deadline: Instant,
    address: String,
    content: Content,
) -> Result<Vec<u8>> {
    let url = Url::parse(&address).map_err(|_| AppError::BadRequest("来源地址无效".into()))?;
    let until = deadline.min(Instant::now() + Duration::from_secs(5));
    if Instant::now() >= until {
        return Err(AppError::ServiceUnavailable("来源超时".into()));
    }
    timeout_at(until, reads::download(state, url, content))
        .await
        .unwrap_or_else(|_| Err(AppError::ServiceUnavailable("来源超时".into())))
        .map(|(_, bytes)| bytes)
}

// Measure actual inserts, excluding invalid, duplicate and rejected selections.
// Only the original run can earn credit. Its offers expire with the run.
async fn history(db: &impl Db, topic: &str) -> Result<HashMap<String, i64>> {
    let scores = db
        .all::<(String, i64)>(
            "SELECT offer.value, (count(i.id) + 1) * 1000 / (count(*) + 4)
             FROM runs r CROSS JOIN LATERAL jsonb_each_text(r.payload->'official'->'offers') offer
             LEFT JOIN items i ON i.first_run_id = r.id AND i.url = offer.key
             WHERE r.topic_id = $1 AND r.status = 'ok' AND r.started_at >= now() - interval '3 days'
             GROUP BY offer.value",
            &[&topic],
        )
        .await?;
    Ok(scores.into_iter().collect())
}

// Give every source a turn before taking seconds. The prior (1 in 4) lets a
// new source compete with established ones without a single hit dominating.
fn prioritize(
    mut leads: Vec<Lead>,
    known: &[Known],
    weights: &HashMap<String, i64>,
    max_items: i32,
) -> Vec<Lead> {
    let mut seen: HashSet<_> = known
        .iter()
        .filter_map(|item| Url::parse(&item.url).ok())
        .map(|url| key(&url))
        .collect();
    leads.sort_by_cached_key(|item| {
        (
            item.discussed_url.is_some(),
            std::cmp::Reverse(parse_time(&item.published_at)),
            item.url.clone(),
        )
    });
    let mut counts = HashMap::<String, usize>::new();
    let mut ranked = vec![];
    for item in leads {
        if item.title.trim().is_empty()
            || item.title.chars().count() > super::MAX_TITLE
            || item.url.as_str().len() > 2048
            || item.text.chars().count() > 3600
            || item
                .discussed_url
                .as_ref()
                .is_some_and(|url| seen.contains(&key(url)))
            || !seen.insert(key(&item.url))
        {
            continue;
        }
        let count = counts.entry(item.source.clone()).or_default();
        if *count >= 8 {
            continue;
        }
        if let Some(target) = &item.discussed_url {
            seen.insert(key(target));
        }
        let weight = weights.get(&item.source).copied().unwrap_or(250);
        ranked.push((*count, std::cmp::Reverse(weight), item));
        *count += 1;
    }
    ranked.sort_by_key(|(pos, score, _)| (*pos, *score));
    ranked
        .into_iter()
        .take((max_items as usize * 2).clamp(8, 24))
        .map(|(_, _, item)| item)
        .collect()
}

async fn discover<F: Future<Output = Result<Vec<u8>>> + Send>(
    topic: &Topic,
    known: &[Known],
    window: NewsWindow,
    read: impl Fn(String, Content) -> F,
) -> Vec<Lead> {
    if topic.owner_user_id.is_some() || !matches!(topic.id.as_str(), jobs::TOPIC | "github") {
        return vec![];
    }
    let urls: Vec<_> = known
        .iter()
        .filter_map(|item| Url::parse(&item.url).ok())
        .collect();
    let round = Round {
        window,
        known: urls.iter().map(key).collect(),
    };
    if jobs::is_jobs(topic) {
        hiring::collect(&round, &read).await
    } else {
        github::collect(&round, &urls, topic.interval_minutes, &read).await
    }
}

/// Search may add other stories. When the editor uses a supplied lead, the
/// publisher's permalink, attribution and date take precedence over generated fields.
pub(super) fn reconcile(fetched: &mut Fetched, leads: &[Lead]) {
    if let Some(payload) = fetched.payload.as_object_mut() {
        payload.remove("official");
    }
    if leads.is_empty() {
        return;
    }
    let supplied: HashMap<_, _> = leads.iter().map(|lead| (key(&lead.url), lead)).collect();
    let mut matched = 0;
    for item in &mut fetched.candidates {
        let Ok(url) = Url::parse(item.url.trim()) else {
            continue;
        };
        if let Some(lead) = supplied.get(&key(&url)) {
            item.url = lead.url.to_string();
            item.source.clone_from(&lead.source);
            item.published_at = Some(lead.published_at.clone());
            matched += 1;
        }
    }
    let offers: HashMap<_, _> = leads
        .iter()
        .map(|lead| (lead.url.as_str(), &lead.source))
        .collect();
    fetched.payload["official"] =
        json!({"offered": leads.len(), "matched": matched, "offers":offers});
}

#[cfg(test)]
mod tests;
