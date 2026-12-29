//! X confirms that a post is public and names its author. FxTwitter's public status
//! API supplies the post text and the attachment metadata missing from oEmbed.

use crate::{
    error::{AppError, Result},
    fetch::{MAX_SOURCE, NewItem, NewsWindow},
    media, reads,
    state::AppState,
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use std::{
    sync::atomic::{AtomicI64, Ordering},
    time::{Duration, SystemTime},
};
use url::Url;

// Bound the combined load of the photograph feeds, catalogues and article writers.
static LOOKUPS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

/// Photographs are shown at X's medium size, up to 1200 pixels on the longer side; ones much
/// smaller than that look soft when opened.
const MIN_LONGER_SIDE: u32 = 1000;
const MEDIUM_SIDE: u32 = 1200;
/// A single deleted post is normal. A batch of otherwise valid links all missing is suspect.
const MISSING_BATCH: usize = 3;

#[derive(Deserialize)]
pub(crate) struct Embed {
    pub html: String,
    pub author_name: String,
    url: String,
}

#[derive(Deserialize)]
struct Response {
    code: u16,
    status: Option<Record>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Record {
    Status {
        id: String,
        #[serde(flatten)]
        post: Box<Post>,
    },
    Tombstone,
}

/// Only the focal status is read, never a quote, reply, or another post in the thread.
#[derive(Debug, Deserialize)]
pub(crate) struct Post {
    #[serde(rename = "created_timestamp", deserialize_with = "timestamp")]
    created_at: SystemTime,
    #[serde(rename = "author")]
    pub user: Author,
    possibly_sensitive: Option<bool>,
    text: String,
    #[serde(default)]
    pub lang: String,
    media: Media,
    pub likes: Option<u64>,
}

fn timestamp<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<SystemTime, D::Error> {
    let seconds = u64::deserialize(deserializer)?;
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .ok_or_else(|| serde::de::Error::custom("invalid post timestamp"))
}

#[derive(Debug, Deserialize)]
pub(crate) struct Author {
    pub name: String,
    screen_name: String,
    protected: bool,
}

#[derive(Debug, Deserialize)]
struct Media {
    #[serde(default)]
    photos: Vec<Photo>,
    #[serde(default)]
    all: Vec<Attachment>,
}

#[derive(Debug, Deserialize)]
struct Attachment {
    sensitive_media_warning: Option<IgnoredAny>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Photo {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    pub width: u32,
    pub height: u32,
    sensitive_media_warning: Option<IgnoredAny>,
}

impl Photo {
    /// Apply the mirror's minimum dimension at the size we actually request.
    pub(crate) fn fits_medium(&self) -> bool {
        let long = self.width.max(self.height).max(MEDIUM_SIDE);
        let short = self.width.min(self.height);
        u64::from(short) * u64::from(MEDIUM_SIDE)
            >= u64::from(long) * u64::from(media::MIN_IMAGE_DIMENSION)
    }

    pub(crate) fn suitable_for_feed(&self) -> bool {
        self.width.max(self.height) >= MIN_LONGER_SIDE && self.fits_medium()
    }
}

impl Post {
    /// The author's account when it is a plain X handle.
    pub(crate) fn account(&self) -> Option<&str> {
        let account = self.user.screen_name.as_str();
        (!account.is_empty()
            && account
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then_some(account)
    }

    /// X marks the post, or one of its photographs, as sensitive.
    pub(crate) fn sensitive(&self) -> bool {
        self.possibly_sensitive == Some(true)
            || self
                .media
                .photos
                .iter()
                .any(|photo| photo.sensitive_media_warning.is_some())
            || self
                .media
                .all
                .iter()
                .any(|attachment| attachment.sensitive_media_warning.is_some())
    }

    /// What every X feed checks before taking a post: a real author, no sensitive mark, and
    /// a time inside the window. Returns the post's address and credit line.
    pub(crate) fn admit(
        &self,
        id: &str,
        window: NewsWindow,
    ) -> std::result::Result<(String, String), &'static str> {
        let account = self.account().ok_or("X 帖子作者无效")?;
        if self.sensitive() {
            return Err("X 标记为敏感内容");
        }
        if !window.contains(self.created_at) {
            return Err("发布时间不在采集窗口内");
        }
        Ok((
            format!("https://x.com/{account}/status/{id}"),
            format!("{} @{account}", self.user.name.trim()),
        ))
    }

    /// Rewrites the item with X's record of the post: its address, author and time.
    pub(crate) fn adopt(&self, item: &mut NewItem, url: String) {
        item.url = url;
        item.source = self.user.name.trim().chars().take(MAX_SOURCE).collect();
        item.published_at = Some(self.created_at);
    }

    /// The photographs in the post's order with their media keys.
    pub(crate) fn photos(&self) -> impl Iterator<Item = (String, &Photo)> {
        self.media
            .photos
            .iter()
            .filter(|photo| photo.kind == "photo")
            .filter_map(|photo| Some((media_key(&photo.url)?, photo)))
    }

    pub(crate) fn words(&self) -> String {
        self.text
            .split_inclusive(char::is_whitespace)
            .filter(|word| !word.trim_start().starts_with("https://t.co/"))
            .collect::<String>()
            .trim()
            .to_owned()
    }
}

#[derive(Clone, Copy)]
enum Api {
    Embed,
    Metadata,
}

impl Api {
    fn unavailable(self, detail: &str) -> AppError {
        // Surface outages even for optional catalogue and article pictures. Limit
        // each upstream to one warning per minute across concurrent callers.
        static EMBED_WARNING: AtomicI64 = AtomicI64::new(0);
        static METADATA_WARNING: AtomicI64 = AtomicI64::new(0);
        let (source, last) = match self {
            Self::Embed => ("X oEmbed", &EMBED_WARNING),
            Self::Metadata => ("FxTwitter", &METADATA_WARNING),
        };
        let now = crate::clock::unix_seconds(SystemTime::now());
        let at = last.load(Ordering::Relaxed);
        if (now - at >= 60 || now < at)
            && last
                .compare_exchange(at, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            tracing::warn!(source, detail, "X post lookup failed");
        }
        AppError::ServiceUnavailable(format!("{source} {detail}").into())
    }
}

/// Only the official endpoint can report a missing post. By the time we ask
/// FxTwitter the post has already been confirmed, so a 404 there is a lookup error.
async fn download(state: &AppState, url: Url, api: Api) -> Result<Vec<u8>> {
    let host = url.host_str().expect("fixed API host").to_owned();
    match reads::download(state, url, reads::Content::Json).await {
        Ok((end, bytes)) if end.host_str() == Some(&host) => Ok(bytes),
        Ok(_) => Err(api.unavailable("重定向到了其他站点")),
        Err(AppError::Http(error)) => match error.status() {
            Some(reqwest::StatusCode::NOT_FOUND) if matches!(api, Api::Embed) => {
                Err(AppError::NotFound("X 帖子无法读取".into()))
            }
            Some(status) => Err(api.unavailable(&format!("HTTP {status}"))),
            None if error.is_timeout() => Err(api.unavailable("请求超时")),
            None => Err(api.unavailable("连接失败")),
        },
        Err(_) => Err(api.unavailable("响应类型或大小异常")),
    }
}

pub(crate) fn post_id(url: &str) -> Option<String> {
    reads::x_status(&Url::parse(url).ok()?)
}

/// Reads only needs the official embed. Its canonical URL is also our independent
/// check of the post id and author before accepting any third-party metadata.
pub(crate) async fn oembed(state: &AppState, id: &str) -> Result<Embed> {
    let mut url = Url::parse("https://publish.x.com/oembed").expect("fixed oEmbed URL");
    url.query_pairs_mut()
        .append_pair("url", &format!("https://x.com/i/status/{id}"))
        .append_pair("omit_script", "true")
        .append_pair("dnt", "true");
    let bytes = download(state, url, Api::Embed).await?;
    let embed: Embed =
        serde_json::from_slice(&bytes).map_err(|_| Api::Embed.unavailable("返回格式异常"))?;
    if post_id(&embed.url).as_deref() != Some(id) {
        return Err(Api::Embed.unavailable("帖子编号不符"));
    }
    Ok(embed)
}

pub(crate) async fn read_post(state: &AppState, id: &str) -> Result<Post> {
    let _slot = LOOKUPS.acquire().await.expect("never closed");
    let embed = oembed(state, id).await?;
    let url =
        Url::parse(&format!("https://api.fxtwitter.com/2/status/{id}")).expect("numeric post id");
    let bytes = download(state, url, Api::Metadata).await?;
    verified(id, embed, &bytes)
}

fn verified(id: &str, embed: Embed, bytes: &[u8]) -> Result<Post> {
    let reply: Response =
        serde_json::from_slice(bytes).map_err(|_| Api::Metadata.unavailable("返回格式异常"))?;
    if reply.code != 200 {
        return Err(Api::Metadata.unavailable(&format!("返回错误码 {}", reply.code)));
    }
    let record = reply
        .status
        .ok_or_else(|| Api::Metadata.unavailable("缺少帖子数据"))?;
    let Record::Status {
        id: actual,
        mut post,
    } = record
    else {
        return Err(Api::Metadata.unavailable("未返回已确认的公开帖子"));
    };
    if post.user.protected {
        return Err(AppError::Forbidden("X 帖子作者已设置保护".into()));
    }
    if actual != id
        || !author(&embed.url).is_some_and(|name| {
            post.account()
                .is_some_and(|account| account.eq_ignore_ascii_case(&name))
        })
    {
        return Err(Api::Metadata.unavailable("帖子编号或作者与 X 不符"));
    }
    // A text-only post can omit this field. Never assume an unmarked photograph is safe.
    if !post.media.photos.is_empty() && post.possibly_sensitive.is_none() {
        return Err(Api::Metadata.unavailable("照片缺少敏感标记"));
    }
    if post.media.photos.iter().any(|photo| {
        photo.kind == "photo"
            && (photo.width == 0 || photo.height == 0 || media_key(&photo.url).is_none())
    }) {
        return Err(Api::Metadata.unavailable("照片地址或尺寸无效"));
    }
    post.user.name = embed.author_name;
    Ok(*post)
}

/// Missing posts and editorial rejections are routine. Keep operational errors separate.
pub(crate) enum Skip {
    InvalidUrl,
    Missing,
    Rejected(&'static str),
    Failed(String),
}

impl From<&'static str> for Skip {
    fn from(reason: &'static str) -> Self {
        Self::Rejected(reason)
    }
}

impl From<AppError> for Skip {
    fn from(error: AppError) -> Self {
        match error {
            AppError::NotFound(_) => Self::Missing,
            AppError::Forbidden(_) => Self::Rejected("X 帖子作者已设置保护"),
            error => Self::Failed(error.to_string()),
        }
    }
}

#[derive(Default)]
pub(crate) struct Skips {
    rows: Vec<Value>,
    missing: usize,
    rejected: usize,
    failed: usize,
    first_error: Option<String>,
}

impl Skips {
    pub fn push(&mut self, url: String, skip: Skip) {
        let reason = match skip {
            Skip::InvalidUrl => "X 帖子地址无效".to_owned(),
            Skip::Missing => {
                self.missing += 1;
                "X 帖子无法读取".to_owned()
            }
            Skip::Rejected(reason) => {
                self.rejected += 1;
                reason.to_owned()
            }
            Skip::Failed(error) => {
                self.failed += 1;
                self.first_error.get_or_insert_with(|| error.clone());
                error
            }
        };
        self.rows.push(json!({ "url": url, "reason": reason }));
    }

    pub fn finish(self, topic: &str, payload: &mut Value, kept: usize) -> Option<String> {
        payload["skipped"] = Value::Array(self.rows);
        if let Some(error) = self.first_error {
            tracing::warn!(topic, kept, failed = self.failed, %error, "photo collection encountered errors");
            return (kept == 0)
                .then(|| format!("本轮未收录，{} 条处理出错，首个错误为 {error}", self.failed));
        }
        if kept == 0 && self.rejected == 0 && self.missing >= MISSING_BATCH {
            tracing::warn!(
                topic,
                missing = self.missing,
                "all X oEmbed lookups returned HTTP 404"
            );
            return Some(format!(
                "X oEmbed 对全部 {} 条帖子返回 HTTP 404",
                self.missing
            ));
        }
        None
    }
}

/// The address of a photograph at the size the topics show.
pub(crate) fn photo_url(key: &str) -> String {
    format!("https://pbs.twimg.com/media/{key}?format=jpg&name=medium")
}

/// The media key of a photograph address, `pbs.twimg.com/media/<key>.jpg` or
/// `pbs.twimg.com/media/<key>?format=jpg`.
pub(crate) fn media_key(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    if !crate::media::is_public_origin(&url) || url.host_str() != Some("pbs.twimg.com") {
        return None;
    }
    let name = url.path().strip_prefix("/media/")?;
    if name.contains('/') {
        return None;
    }
    let key = name.split_once('.').map_or(name, |(key, _)| key);
    (!key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| key.to_owned())
}

/// The account of a post address, `x.com/<account>/status/<id>`, in lower case.
pub(crate) fn author(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let mut parts = url.path_segments()?;
    let account = parts.next()?;
    (!account.is_empty() && account != "i" && parts.next() == Some("status"))
        .then(|| account.to_ascii_lowercase())
}

#[cfg(test)]
pub(crate) mod tests;
