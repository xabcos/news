use super::{Content, Lead, Result, Round, parse_time};
use crate::{fetch::clean_url, media};
use scraper::{Html, Selector};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

const GREENHOUSE: &str = "https://boards-api.greenhouse.io/v1/boards";
const NVIDIA: &str = "https://nvidia.wd5.myworkdayjobs.com/NVIDIAExternalCareerSite";

/// Board IDs survive tracking parameters, changes of language and changes to a job's slug.
pub(super) fn posting_id(url: &Url) -> Option<String> {
    let id = match url.host_str()? {
        "nvidia.wd5.myworkdayjobs.com" => {
            let (_, tail) = url.path().rsplit_once("_JR")?;
            let number = tail.split(['-', '/']).next()?;
            return number.parse::<u64>().ok().map(|n| format!("nvidia:JR{n}"));
        }
        "boards.greenhouse.io" | "job-boards.greenhouse.io" => url
            .path()
            .trim_end_matches('/')
            .rsplit_once("/jobs/")?
            .1
            .parse::<u64>()
            .ok()?,
        "databricks.com" | "www.databricks.com" | "careers.withwaymo.com" => url
            .query_pairs()
            .find(|(k, _)| k == "gh_jid")?
            .1
            .parse()
            .ok()?,
        _ => return None,
    };
    Some(format!("greenhouse:{id}"))
}

fn technical(title: &str) -> bool {
    let title = title.to_ascii_lowercase();
    [
        "engineer",
        "research",
        "scientist",
        "architect",
        "developer",
        "hardware",
        "software",
        "compiler",
        "chip",
        "robotic",
        "machine learning",
        "security",
        "silicon",
        "systems",
    ]
    .iter()
    .any(|term| title.contains(term))
}

// Keep room for qualifications even when a board starts with a long company profile.
fn excerpt(content: &str) -> String {
    let html = Html::parse_fragment(content);
    let text = html.root_element().text().collect::<Vec<_>>().join(" ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 3200 {
        return text;
    }
    let lower = text.to_ascii_lowercase();
    // Anchor on a qualification heading, not a stray mention of requirements
    // in a benefits policy. Include the work described just before the heading.
    let skills = [
        "minimum qualifications",
        "required qualifications",
        "you have:",
        "what we look for",
        "what we need to see",
        "desirable skills",
        "what you bring",
        "qualifications:",
        "requirements:",
    ]
    .iter()
    .filter_map(|label| lower.find(label))
    .filter(|&at| text.len() - at > 180)
    .min();
    let start = if let Some(at) = skills {
        text[..at]
            .char_indices()
            .rev()
            .nth(1199)
            .map_or(0, |(i, _)| i)
    } else {
        lower.find("about the role").unwrap_or(0)
    };
    text[start..].chars().take(3200).collect()
}

fn open_through(deadline: &Value, round: &Round) -> bool {
    deadline
        .as_str()
        .and_then(parse_time)
        .is_none_or(|at| at > round.window.end)
}

async fn greenhouse<F: Future<Output = Result<Vec<u8>>> + Send>(
    board: &str,
    company: &str,
    round: &Round,
    read: &impl Fn(String, Content) -> F,
) -> Vec<Lead> {
    let base = format!("{GREENHOUSE}/{board}/jobs");
    let Ok(bytes) = read(base.clone(), Content::Json).await else {
        return vec![];
    };
    let Ok(list) = serde_json::from_slice::<Value>(&bytes) else {
        return vec![];
    };
    let Some(jobs) = list["jobs"].as_array() else {
        return vec![];
    };
    // updated_at can refer to an edit of an old posting.
    let mut fresh: Vec<_> = jobs
        .iter()
        .filter_map(|job| {
            let id = job["id"].as_u64()?;
            let title = job["title"].as_str()?;
            let at = parse_time(job["first_published"].as_str()?)?;
            let url = Url::parse(job["absolute_url"].as_str()?).ok()?;
            (technical(title)
                && round.window.contains(at)
                && open_through(&job["application_deadline"], round)
                && media::is_public_origin(&url)
                && !round.seen(&url))
            .then_some((at, id, title))
        })
        .collect();
    fresh.sort_unstable_by(|a, b| b.cmp(a));
    let mut leads = vec![];
    let mut titles = HashSet::new();
    for (_, id, _) in fresh
        .into_iter()
        .filter(|(_, _, title)| titles.insert(*title))
        .take(2)
    {
        let Ok(bytes) = read(format!("{base}/{id}"), Content::Json).await else {
            continue;
        };
        if let Some(lead) = greenhouse_detail(&bytes, id, company, round) {
            leads.push(lead);
        }
    }
    leads
}

fn greenhouse_detail(bytes: &[u8], id: u64, company: &str, round: &Round) -> Option<Lead> {
    let job: Value = serde_json::from_slice(bytes).ok()?;
    let url = Url::parse(job["absolute_url"].as_str()?).ok()?;
    let date = job["first_published"].as_str()?;
    if job["id"].as_u64()? != id
        || posting_id(&url)? != format!("greenhouse:{id}")
        || !media::is_public_origin(&url)
        || !round.fresh(date)
        || !open_through(&job["application_deadline"], round)
    {
        return None;
    }
    // Greenhouse supplies entity-escaped HTML.
    let body = Html::parse_fragment(job["content"].as_str()?);
    let text = excerpt(&body.root_element().text().collect::<Vec<_>>().join(" "));
    if text.is_empty() {
        return None;
    }
    Some(Lead {
        discussed_url: None,
        url: clean_url(&url),
        source: company.into(),
        title: job["title"].as_str()?.into(),
        published_at: date.into(),
        text: format!(
            "{}\n{text}",
            job["location"]["name"].as_str().unwrap_or_default()
        ),
    })
}

// The sitemap only supplies links. Read the date and description from the
// JobPosting on the job page itself, never from sitemap order or lastmod.
fn workday_links(bytes: &[u8], round: &Round) -> Vec<Url> {
    let xml = Html::parse_fragment(std::str::from_utf8(bytes).unwrap_or_default());
    let mut links: Vec<_> = xml
        .select(&Selector::parse("loc").unwrap())
        .filter_map(|entry| {
            let url = Url::parse(entry.text().next()?.trim()).ok()?;
            let id = posting_id(&url)?;
            (url.as_str().starts_with(&format!("{NVIDIA}/job/"))
                && technical(url.path())
                && !round.seen(&url))
            .then_some((id, url))
        })
        .collect();
    links.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    links.dedup_by(|a, b| a.0 == b.0);
    links.into_iter().take(5).map(|(_, url)| url).collect()
}

fn workday_detail(bytes: &[u8], url: &Url, round: &Round) -> Option<Lead> {
    let html = Html::parse_document(std::str::from_utf8(bytes).ok()?);
    let scripts = Selector::parse(r#"script[type="application/ld+json"]"#).unwrap();
    let job = html
        .select(&scripts)
        .filter_map(|entry| serde_json::from_str::<Value>(entry.text().next()?).ok())
        .find(|data| data["@type"] == "JobPosting")?;
    let date = job["datePosted"].as_str()?;
    let id = job["identifier"]["value"].as_str()?;
    if posting_id(url)? != format!("nvidia:{id}")
        || !round.fresh(date)
        || !open_through(&job["validThrough"], round)
    {
        return None;
    }
    let text = excerpt(job["description"].as_str()?);
    if text.is_empty() {
        return None;
    }
    Some(Lead {
        discussed_url: None,
        url: url.clone(),
        source: "NVIDIA".into(),
        title: job["title"].as_str()?.into(),
        published_at: date.into(),
        text: format!(
            "{}\n{text}",
            job["jobLocation"]["address"]["addressLocality"]
                .as_str()
                .unwrap_or_default()
        ),
    })
}

async fn nvidia<F: Future<Output = Result<Vec<u8>>> + Send>(
    round: &Round,
    read: &impl Fn(String, Content) -> F,
) -> Vec<Lead> {
    let Ok(xml) = read(format!("{NVIDIA}/siteMap.xml"), Content::Feed).await else {
        return vec![];
    };
    let mut leads = vec![];
    for url in workday_links(&xml, round) {
        let Ok(bytes) = read(url.to_string(), Content::Html).await else {
            continue;
        };
        if let Some(lead) = workday_detail(&bytes, &url, round) {
            leads.push(lead);
            if leads.len() == 2 {
                break;
            }
        }
    }
    leads
}

pub(super) async fn collect<F: Future<Output = Result<Vec<u8>>> + Send>(
    round: &Round,
    read: &impl Fn(String, Content) -> F,
) -> Vec<Lead> {
    let (anthropic, cloudflare, databricks, waymo, nvidia) = tokio::join!(
        greenhouse("anthropic", "Anthropic", round, read),
        greenhouse("cloudflare", "Cloudflare", round, read),
        greenhouse("databricks", "Databricks", round, read),
        greenhouse("waymo", "Waymo", round, read),
        nvidia(round, read)
    );
    [anthropic, cloudflare, databricks, waymo, nvidia]
        .into_iter()
        .flatten()
        .collect()
}
