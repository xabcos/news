use super::{Content, Lead, Result, Round};
use crate::{clock, error::AppError, media};
use serde::Deserialize;
use url::Url;

// Anonymous calls share the host's quota. Follow a rotating slice of repos
// already covered by the editor; discovery of new projects stays with search.
const REPOS_PER_RUN: usize = 10;

pub(super) fn repository(url: &Url) -> Option<String> {
    if !media::is_public_origin(url) || url.host_str() != Some("github.com") {
        return None;
    }
    let mut path = url.path_segments()?;
    let (owner, repo) = (path.next()?, path.next()?);
    if [owner, repo].iter().any(|s| {
        s.is_empty()
            || s.len() > 100
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    }) {
        return None;
    }
    match path.next() {
        None | Some("" | "releases" | "issues" | "pull" | "tree" | "blob") => {
            Some(format!("{owner}/{repo}").to_ascii_lowercase())
        }
        _ => None,
    }
}

// Owner and repository are case-insensitive. A tag's spelling is significant.
pub(super) fn release_id(url: &Url) -> Option<String> {
    let repo = repository(url)?;
    let tag = url
        .path()
        .splitn(4, '/')
        .nth(3)?
        .strip_prefix("releases/tag/")?
        .trim_end_matches('/');
    (!tag.is_empty()).then(|| format!("release:{repo}/{tag}"))
}

#[derive(Deserialize)]
pub(super) struct Release {
    html_url: String,
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    body: Option<String>,
}

impl Release {
    pub(super) fn lead(self, repo: &str) -> Option<Lead> {
        let date = self.published_at?;
        if self.draft || self.prerelease {
            return None;
        }
        let url = Url::parse(&self.html_url).ok()?;
        if repository(&url)? != repo || release_id(&url).is_none() {
            return None;
        }
        Some(Lead {
            discussed_url: None,
            url,
            title: format!("{repo} {}", self.tag_name),
            source: repo.into(),
            published_at: date,
            text: self.body.unwrap_or_default().chars().take(1600).collect(),
        })
    }
}

pub(super) async fn collect<F: Future<Output = Result<Vec<u8>>> + Send>(
    round: &Round,
    known: &[Url],
    interval: i32,
    read: &impl Fn(String, Content) -> F,
) -> Vec<Lead> {
    let mut repos: Vec<_> = known.iter().filter_map(repository).collect();
    repos.sort_unstable();
    repos.dedup();
    if repos.len() > REPOS_PER_RUN {
        let slot = clock::unix_seconds(round.window.end) / (60 * i64::from(interval.max(1)));
        let offset = (slot.unsigned_abs() * REPOS_PER_RUN as u64 % repos.len() as u64) as usize;
        repos.rotate_left(offset);
    }

    let mut leads = vec![];
    for repo in repos.iter().take(REPOS_PER_RUN) {
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page=3");
        let bytes = match read(url, Content::Json).await {
            Ok(bytes) => bytes,
            Err(AppError::Http(error))
                if error
                    .status()
                    .is_some_and(|s| matches!(s.as_u16(), 403 | 429)) =>
            {
                break;
            }
            Err(_) => continue,
        };
        if let Ok(releases) = serde_json::from_slice::<Vec<Release>>(&bytes) {
            leads.extend(
                releases
                    .into_iter()
                    .filter_map(|r| r.lead(repo))
                    .filter(|r| round.fresh(&r.published_at) && !round.seen(&r.url))
                    .take(2),
            );
        }
    }
    leads
}
