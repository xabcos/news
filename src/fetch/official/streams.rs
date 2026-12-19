//! Public subscriptions shared across topics. Keep discussion dates on the
//! discussion page, never on the older project or article it links to.
use super::{Content, Lead, Result, github, parse_time};
use crate::{clock, error::AppError, feeds, media};
use serde_json::Value;
use url::Url;

#[derive(Clone, Copy)]
pub(super) enum Stream {
    Feed(&'static str),
    Latest(&'static str),
    Models(&'static str),
    Crossref,
    SemanticScholar,
    HackerNews,
    Lobsters,
    DeepSeek,
}

use Stream::*;

pub(super) struct Source {
    pub name: &'static str,
    pub topics: &'static [&'static str],
    stream: Stream,
}

pub(super) const fn source(
    name: &'static str,
    topics: &'static [&'static str],
    stream: Stream,
) -> Source {
    Source {
        name,
        topics,
        stream,
    }
}

pub(super) const SOURCES: &[Source] = &[
    source(
        "arXiv",
        &["frontier"],
        Feed(
            "https://export.arxiv.org/api/query?search_query=cat:quant-ph+OR+cat:physics.plasm-ph+OR+cat:astro-ph.EP+OR+cat:cond-mat.mtrl-sci&start=0&max_results=32&sortBy=submittedDate&sortOrder=descending",
        ),
    ),
    source("Science · Crossref", &["frontier"], Crossref),
    source("Semantic Scholar", &["frontier"], SemanticScholar),
    source("Hacker News", &["buzz", "github"], HackerNews),
    source("Lobsters", &["buzz", "github"], Lobsters),
    source(
        "OpenAI",
        &["overseas-ai", "agents"],
        Feed("https://openai.com/news/rss.xml"),
    ),
    source(
        "Google DeepMind",
        &["overseas-ai", "frontier"],
        Feed("https://deepmind.google/blog/rss.xml"),
    ),
    source(
        "Google AI",
        &["overseas-ai"],
        Feed("https://blog.google/technology/ai/rss/"),
    ),
    source(
        "Hugging Face",
        &["overseas-ai", "china-ai"],
        Feed("https://huggingface.co/blog/feed.xml"),
    ),
    source(
        "Anthropic",
        &["overseas-ai", "agents"],
        Latest("anthropics/claude-code"),
    ),
    source(
        "OpenAI Codex",
        &["overseas-ai", "agents"],
        Latest("openai/codex"),
    ),
    source("DeepSeek", &["china-ai"], DeepSeek),
    source("Qwen Code", &["china-ai"], Latest("qwenlm/qwen-code")),
    source("Kimi Code", &["china-ai"], Latest("moonshotai/kimi-cli")),
    source("Qwen", &["china-ai"], Models("Qwen")),
    source("Z.ai", &["china-ai"], Models("zai-org")),
    source("MiniMax", &["china-ai"], Models("MiniMaxAI")),
];

impl Source {
    pub(super) fn relevant(&self, topic: &str, lead: &Lead) -> bool {
        match (topic, self.stream) {
            ("github", HackerNews | Lobsters) => lead
                .discussed_url
                .as_ref()
                .and_then(github::repository)
                .is_some(),
            ("china-ai", Feed(_)) if self.name == "Hugging Face" => {
                let label = format!("{} {}", lead.title, lead.url.path()).to_ascii_lowercase();
                [
                    "deepseek",
                    "qwen",
                    "kimi",
                    "glm",
                    "baidu",
                    "ernie",
                    "moonshot",
                    "tencent",
                    "hunyuan",
                    "minimax",
                    "bytedance",
                    "doubao",
                    "zai-org",
                    "alibaba",
                    "internlm",
                    "minicpm",
                    "xiaomi",
                    "stepfun",
                ]
                .iter()
                .any(|name| label.contains(name))
            }
            _ => true,
        }
    }

    pub(super) async fn download<F: Future<Output = Result<Vec<u8>>> + Send>(
        &self,
        read: &impl Fn(String, Content) -> F,
    ) -> Result<Vec<Lead>> {
        let address = match self.stream {
            Feed(url) => {
                let bytes = read(url.into(), Content::Feed).await?;
                return self.feed(&Url::parse(url).expect("fixed feed URL"), &bytes);
            }
            Latest(repo) => {
                // Fast moving CLIs can publish many alphas between stable versions.
                let url = format!("https://api.github.com/repos/{repo}/releases/latest");
                let bytes = read(url, Content::Json).await?;
                let release: github::Release = serde_json::from_slice(&bytes)?;
                let mut lead = release.lead(repo);
                if let Some(lead) = &mut lead {
                    lead.source = self.name.into();
                }
                return Ok(lead.into_iter().collect());
            }
            DeepSeek => {
                let home = "https://api-docs.deepseek.com";
                let index = read(home.into(), Content::Html).await?;
                let latest = news_path(&index)
                    .ok_or_else(|| AppError::BadRequest("未找到 DeepSeek 公告".into()))?;
                let page = read(format!("{home}{latest}"), Content::Html).await?;
                return Ok(announcements(&page));
            }
            Models(author) => format!("https://huggingface.co/api/models?author={author}&sort=createdAt&direction=-1&limit=15"),
            Crossref => "https://api.crossref.org/journals/0036-8075/works?filter=type:journal-article&sort=published&order=desc&rows=25&select=DOI,title,published".into(),
            SemanticScholar => {
                let today = clock::format_utc(std::time::SystemTime::now(), "%Y-%m-%d");
                format!("https://api.semanticscholar.org/graph/v1/paper/search/bulk?query=quantum+computing&fields=title,url,publicationDate,externalIds&sort=publicationDate:desc&publicationDateOrYear=:{today}")
            }
            HackerNews => "https://hn.algolia.com/api/v1/search_by_date?tags=story&numericFilters=points%3E30&hitsPerPage=80".into(),
            Lobsters => "https://lobste.rs/hottest.json".into(),
        };
        let bytes = read(address, Content::Json).await?;
        self.json(&serde_json::from_slice(&bytes)?)
    }

    fn feed(&self, base: &Url, bytes: &[u8]) -> Result<Vec<Lead>> {
        Ok(feeds::parse(base, bytes)?
            .filter_map(|entry| {
                let date = clock::format_rfc3339(entry.published?);
                let text = entry
                    .summary
                    .map(|html| feeds::plain(&html, 900))
                    .unwrap_or_default();
                self.lead(entry.url, &entry.title, &date, text)
            })
            .take(40)
            .collect())
    }

    fn lead(&self, url: Url, title: &str, date: &str, text: String) -> Option<Lead> {
        if !media::is_public_origin(&url) || title.trim().is_empty() {
            return None;
        }
        Some(Lead {
            discussed_url: None,
            url,
            title: title.trim().into(),
            source: self.name.into(),
            published_at: clock::format_rfc3339(parse_time(date)?),
            text,
        })
    }

    fn json(&self, data: &Value) -> Result<Vec<Lead>> {
        let rows = match self.stream {
            Crossref => &data["message"]["items"],
            SemanticScholar => &data["data"],
            HackerNews => &data["hits"],
            _ => data,
        }
        .as_array()
        .ok_or_else(|| AppError::BadRequest("来源缺少条目列表".into()))?;
        Ok(rows
            .iter()
            .filter_map(|row| self.row(row))
            .take(80)
            .collect())
    }

    fn row(&self, row: &Value) -> Option<Lead> {
        let str_at = |key: &str| row[key].as_str();
        let doi = |id: &str| Url::parse(&format!("https://doi.org/{id}")).ok();
        match self.stream {
            Crossref => {
                let parts = row["published"]["date-parts"][0].as_array()?;
                let [y, m, d] = parts.as_slice() else {
                    return None;
                };
                let date = format!("{:04}-{:02}-{:02}", y.as_u64()?, m.as_u64()?, d.as_u64()?);
                self.lead(
                    doi(str_at("DOI")?)?,
                    &feeds::plain(row["title"][0].as_str()?, 200),
                    &date,
                    String::new(),
                )
            }
            SemanticScholar => {
                let ids = &row["externalIds"];
                let url = if let Some(id) = ids["DOI"].as_str() {
                    doi(id)?
                } else if let Some(id) = ids["ArXiv"].as_str() {
                    Url::parse(&format!("https://arxiv.org/abs/{id}")).ok()?
                } else {
                    Url::parse(str_at("url")?).ok()?
                };
                self.lead(
                    url,
                    str_at("title")?,
                    str_at("publicationDate")?,
                    String::new(),
                )
            }
            HackerNews | Lobsters => {
                let (url, score, comments) = match self.stream {
                    HackerNews => {
                        let id = str_at("objectID")?.parse::<u64>().ok()?;
                        (
                            Url::parse(&format!("https://news.ycombinator.com/item?id={id}"))
                                .ok()?,
                            "points",
                            "num_comments",
                        )
                    }
                    _ => {
                        let url = Url::parse(str_at("comments_url")?).ok()?;
                        if url.host_str()? != "lobste.rs" {
                            return None;
                        }
                        (url, "score", "comment_count")
                    }
                };
                let target = str_at("url")
                    .and_then(|s| Url::parse(s).ok())
                    .filter(|url| media::is_public_origin(url) && url.as_str().len() <= 512);
                let text = format!(
                    "讨论得分 {}，评论 {}。讨论时间仅指发帖，核实原文日期后再报道。",
                    row[score].as_u64()?,
                    row[comments].as_u64()?,
                );
                let mut lead = self.lead(url, str_at("title")?, str_at("created_at")?, text)?;
                lead.discussed_url = target;
                Some(lead)
            }
            Models(author) => {
                let id = str_at("id")?;
                let (owner, model) = id.split_once('/')?;
                if owner != author || model.contains('/') || row["private"] != false {
                    return None;
                }
                self.lead(
                    Url::parse(&format!("https://huggingface.co/{id}")).ok()?,
                    id,
                    str_at("createdAt")?,
                    "官方模型仓库的创建时间，公开发布情况和技术细节须查证模型卡和公告。".into(),
                )
            }
            _ => None,
        }
    }
}

// The current news link changes with each release. Only follow a local numeric path.
fn news_links(html: &[u8]) -> Vec<(String, String)> {
    let page = scraper::Html::parse_document(&String::from_utf8_lossy(html));
    let selector = scraper::Selector::parse("a[href^='/news/news']").unwrap();
    page.select(&selector)
        .filter_map(|link| {
            let href = link.attr("href")?;
            href.strip_prefix("/news/news")?
                .trim_end_matches('/')
                .parse::<u32>()
                .ok()?;
            Some((href.into(), link.text().collect::<String>().trim().into()))
        })
        .collect()
}

fn news_path(html: &[u8]) -> Option<String> {
    news_links(html)
        .into_iter()
        .find(|(_, text)| text == "News")
        .map(|(url, _)| url)
}

fn announcements(html: &[u8]) -> Vec<Lead> {
    news_links(html)
        .into_iter()
        .filter_map(|(path, text)| {
            let (title, date) = text.rsplit_once(' ')?;
            let date = date.replace('/', "-");
            parse_time(&date)?;
            Some(Lead {
                discussed_url: None,
                url: Url::parse(&format!("https://api-docs.deepseek.com{path}")).ok()?,
                source: "DeepSeek".into(),
                title: title.into(),
                published_at: date,
                text: String::new(),
            })
        })
        .take(24)
        .collect()
}
