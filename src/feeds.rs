//! Common RSS and Atom fields. Each consumer decides which dates and sites it accepts.
use crate::{
    clock,
    error::{AppError, Result},
};
use std::time::SystemTime;
use url::Url;

pub(crate) struct Entry {
    pub url: Url,
    pub title: String,
    pub published: Option<SystemTime>,
    pub updated: Option<SystemTime>,
    pub summary: Option<String>,
}

pub(crate) fn plain(html: &str, limit: usize) -> String {
    scraper::Html::parse_fragment(html)
        .root_element()
        .text()
        .collect::<String>()
        .trim()
        .chars()
        .take(limit)
        .collect()
}

pub(crate) fn parse(base: &Url, bytes: &[u8]) -> Result<impl Iterator<Item = Entry>> {
    let feed =
        feed_rs::parser::parse(bytes).map_err(|_| AppError::BadRequest("订阅源格式无效".into()))?;
    Ok(feed.entries.into_iter().filter_map(move |entry| {
        let link = entry.links.iter().find(|link| {
            link.rel.as_deref().is_none_or(|rel| rel == "alternate")
                && link
                    .media_type
                    .as_deref()
                    .is_none_or(|kind| kind == "text/html")
        })?;
        let title = plain(&entry.title?.content, 300);
        if title.is_empty() {
            return None;
        }
        Some(Entry {
            url: base.join(&link.href).ok()?,
            title,
            published: entry
                .published
                .map(|at| clock::from_unix_millis(at.timestamp().as_millisecond())),
            updated: entry
                .updated
                .map(|at| clock::from_unix_millis(at.timestamp().as_millisecond())),
            summary: entry.summary.map(|text| text.content),
        })
    }))
}
