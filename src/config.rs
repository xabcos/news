use crate::error::{AppError, Result};
use std::{collections::HashSet, env, net::SocketAddr, time::Duration};
use url::{Host, Url};

const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8788";

#[derive(Clone)]
pub struct Config {
    pub(crate) bind_addr: SocketAddr,
    pub(crate) database_url: String,
    pub(crate) database_max_connections: u32,
    pub(crate) public_base_url: Url,
    pub(crate) session_cookie_name: String,
    pub(crate) session_ttl: Duration,
    pub(crate) email_login_ttl: Duration,
    pub(crate) email_login_dev_links: bool,
    /// Emails that receive the administrator role on first login.  Other valid
    /// addresses are regular accounts and can use their own `/me/` space.
    pub(crate) admin_emails: HashSet<String>,
    pub(crate) redis_addr: Option<String>,
    pub(crate) redis_password: Option<String>,
    pub(crate) redis_db: i64,
    pub(crate) email_stream_priority: String,
    pub(crate) email_oid: u64,
    pub(crate) email_reply_to: String,
    pub(crate) ypay_base_url: Option<Url>,
    pub(crate) ypay_tenant_code: String,
    pub(crate) ypay_store_api_key: Option<String>,
    pub(crate) payment_webhook_secret: Option<String>,
    pub(crate) ai_base_url: Url,
    pub(crate) ai_api_key: String,
    pub(crate) ai_default_model: String,
    pub(crate) ai_insight_model: String,
    /// The model that writes XABC's 分享 and 解说 from what the searches found.
    pub(crate) ai_writing_model: String,
    pub(crate) ai_image_model: String,
    /// The model asked when a grok request gets no completed answer; none asks no other.
    pub(crate) ai_fallback_model: Option<String>,
    /// When the morning briefing is due: minutes past midnight in Beijing.
    pub(crate) briefing_minute: u32,
    pub(crate) fetch_timeout: Duration,
    pub(crate) max_concurrent_runs: usize,
    pub(crate) scheduler_enabled: bool,
    pub(crate) retention_days: u32,
    pub(crate) tmpfile_base_url: Url,
    pub(crate) tmpfile_api_key: String,
    pub(crate) image_max_bytes: u64,
    pub(crate) image_timeout: Duration,
    /// The research a reader may ask for in a day on the free plan and on Pro; none on the free
    /// plan keeps 调研 to Pro.
    pub(crate) research_free_daily: u8,
    pub(crate) research_pro_daily: u8,
    /// The research XABC writes at once, beside the runs above.
    pub(crate) max_concurrent_research: usize,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let bind_addr = env_value("BIND_ADDR", DEFAULT_BIND_ADDR)
            .parse()
            .map_err(|_| AppError::Config("BIND_ADDR 必须是有效的监听地址".into()))?;
        let database_url = required_env("DATABASE_URL")?;
        database_url
            .parse::<tokio_postgres::Config>()
            .map_err(|_| {
                AppError::Config("DATABASE_URL 必须是有效的 PostgreSQL 连接地址".into())
            })?;
        let database_max_connections = parse_env("DATABASE_MAX_CONNECTIONS", 20_u32)?;
        if !(1..=200).contains(&database_max_connections) {
            return Err(AppError::Config(
                "DATABASE_MAX_CONNECTIONS 必须在 1 到 200 之间".into(),
            ));
        }

        let public_base_url = parse_public_base_url(&required_env("PUBLIC_BASE_URL")?)?;
        let session_cookie_name = env_value("SESSION_COOKIE_NAME", "news_session");
        validate_cookie_name(&session_cookie_name)?;
        let session_days = parse_env("SESSION_TTL_DAYS", 30_u64)?;
        let login_minutes = parse_env("EMAIL_LOGIN_LINK_TTL_MINUTES", 30_u64)?;
        if !(1..=3650).contains(&session_days) {
            return Err(AppError::Config(
                "SESSION_TTL_DAYS 必须在 1 到 3650 之间".into(),
            ));
        }
        if !(5..=1440).contains(&login_minutes) {
            return Err(AppError::Config(
                "EMAIL_LOGIN_LINK_TTL_MINUTES 必须在 5 到 1440 之间".into(),
            ));
        }

        let email_login_dev_links = bool_env("EMAIL_LOGIN_DEV_LINKS", false)?;
        if email_login_dev_links && !is_loopback_url(&public_base_url) {
            return Err(AppError::Config(
                "EMAIL_LOGIN_DEV_LINKS 只能用于 localhost 或回环地址".into(),
            ));
        }
        let admin_emails = env_value("NEWS_ADMIN_EMAILS", "")
            .split(',')
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(|email| email.to_ascii_lowercase())
            .collect::<HashSet<_>>();
        if admin_emails.is_empty() {
            return Err(AppError::Config(
                "NEWS_ADMIN_EMAILS 至少需要一个邮箱".into(),
            ));
        }

        let redis_addr = optional_env("REDIS_ADDR");
        if redis_addr.is_none() && !email_login_dev_links {
            return Err(AppError::Config(
                "生产模式必须配置 REDIS_ADDR 以发送登录邮件".into(),
            ));
        }
        let redis_db = parse_env("REDIS_DB", 1_i64)?;
        if redis_db < 0 {
            return Err(AppError::Config("REDIS_DB 不能为负数".into()));
        }
        let email_stream_priority = env_value("EMAIL_STREAM_PRIORITY", "important");
        if !matches!(
            email_stream_priority.as_str(),
            "critical" | "important" | "default"
        ) {
            return Err(AppError::Config(
                "EMAIL_STREAM_PRIORITY 必须是 critical、important 或 default".into(),
            ));
        }

        let ypay_base_url = optional_env("YPAY_BASE_URL")
            .map(|value| parse_http_url("YPAY_BASE_URL", &value))
            .transpose()?;
        let ypay_store_api_key = optional_env("YPAY_STORE_API_KEY");
        let payment_webhook_secret = optional_env("PAYMENT_WEBHOOK_SECRET");
        let any_ypay = ypay_base_url.is_some()
            || ypay_store_api_key.is_some()
            || payment_webhook_secret.is_some();
        if any_ypay
            && (ypay_base_url.is_none()
                || ypay_store_api_key.is_none()
                || payment_webhook_secret.is_none())
        {
            return Err(AppError::Config(
                "YPAY_BASE_URL、YPAY_STORE_API_KEY、PAYMENT_WEBHOOK_SECRET 必须同时配置".into(),
            ));
        }
        let ypay_tenant_code = env_value("YPAY_TENANT_CODE", "news");
        validate_tenant_code(&ypay_tenant_code)?;

        let scheduler_enabled = bool_env("NEWS_SCHEDULER_ENABLED", true)?;
        let ai_api_key = optional_env("AI_API_KEY").unwrap_or_default();
        if scheduler_enabled && ai_api_key.is_empty() {
            return Err(AppError::Config(
                "启用调度时必须配置 AI_API_KEY（或设置 NEWS_SCHEDULER_ENABLED=false）".into(),
            ));
        }
        let ai_base_url = Url::parse(&env_value("AI_BASE_URL", "https://api.xsirouter.com"))
            .map_err(|_| AppError::Config("AI_BASE_URL 必须是有效的 URL".into()))?;
        let briefing_minute = parse_clock(&env_value("NEWS_BRIEFING_TIME", "06:00"))
            .ok_or_else(|| AppError::Config("NEWS_BRIEFING_TIME 必须是 HH:MM 格式".into()))?;
        let fetch_timeout_secs = parse_env("NEWS_FETCH_TIMEOUT_SECS", 1800_u64)?;
        if !(30..=1800).contains(&fetch_timeout_secs) {
            return Err(AppError::Config(
                "NEWS_FETCH_TIMEOUT_SECS 必须在 30 到 1800 之间".into(),
            ));
        }
        let max_concurrent_runs = parse_env("NEWS_MAX_CONCURRENT_RUNS", 2_usize)?;
        if !(1..=8).contains(&max_concurrent_runs) {
            return Err(AppError::Config(
                "NEWS_MAX_CONCURRENT_RUNS 必须在 1 到 8 之间".into(),
            ));
        }
        let max_concurrent_research = parse_env("NEWS_MAX_CONCURRENT_RESEARCH", 8_usize)?;
        if !(1..=32).contains(&max_concurrent_research) {
            return Err(AppError::Config(
                "NEWS_MAX_CONCURRENT_RESEARCH 必须在 1 到 32 之间".into(),
            ));
        }

        // NEWS always serves media through tmpfile so browser-visible assets stay stable.
        let tmpfile_base_url =
            parse_http_url("TMPFILE_BASE_URL", &required_env("TMPFILE_BASE_URL")?)?;
        let tmpfile_api_key = required_env("TMPFILE_API_KEY")?;
        let image_max_bytes = parse_env("NEWS_IMAGE_MAX_BYTES", 8_u64 * 1024 * 1024)?;
        if !(64 * 1024..=64 * 1024 * 1024).contains(&image_max_bytes) {
            return Err(AppError::Config(
                "NEWS_IMAGE_MAX_BYTES 必须在 65536 到 67108864 之间".into(),
            ));
        }
        let image_timeout_secs = parse_env("NEWS_IMAGE_TIMEOUT_SECS", 30_u64)?;
        if !(5..=600).contains(&image_timeout_secs) {
            return Err(AppError::Config(
                "NEWS_IMAGE_TIMEOUT_SECS 必须在 5 到 600 秒之间".into(),
            ));
        }

        Ok(Self {
            bind_addr,
            database_url,
            database_max_connections,
            public_base_url,
            session_cookie_name,
            session_ttl: Duration::from_secs(session_days * 24 * 60 * 60),
            email_login_ttl: Duration::from_secs(login_minutes * 60),
            email_login_dev_links,
            admin_emails,
            redis_addr,
            // Whitespace is part of a Redis password.
            redis_password: env::var("REDIS_PASS").ok().filter(|s| !s.is_empty()),
            redis_db,
            email_stream_priority,
            email_oid: parse_env("EMAIL_OID", 0_u64)?,
            email_reply_to: env_value("EMAIL_REPLY_TO", ""),
            ypay_base_url,
            ypay_tenant_code,
            ypay_store_api_key,
            payment_webhook_secret,
            ai_base_url,
            ai_api_key,
            ai_default_model: env_value("AI_DEFAULT_MODEL", "grok-4.7"),
            ai_insight_model: env_value("AI_INSIGHT_MODEL", "gpt-6-astra"),
            ai_writing_model: env_value("AI_WRITING_MODEL", "gpt-6.1-terra"),
            ai_image_model: env_value("AI_IMAGE_MODEL", "gpt-image-2.6-flare"),
            ai_fallback_model: optional_env("AI_FALLBACK_MODEL"),
            briefing_minute,
            fetch_timeout: Duration::from_secs(fetch_timeout_secs),
            max_concurrent_runs,
            scheduler_enabled,
            retention_days: parse_env("NEWS_RETENTION_DAYS", 128_u32)?,
            tmpfile_base_url,
            tmpfile_api_key,
            image_max_bytes,
            image_timeout: Duration::from_secs(image_timeout_secs),
            research_free_daily: parse_env("NEWS_RESEARCH_FREE_DAILY", 2)?,
            research_pro_daily: parse_env("NEWS_RESEARCH_PRO_DAILY", 8)?,
            max_concurrent_research,
        })
    }
}

fn parse_http_url(name: &str, value: &str) -> Result<Url> {
    let url = Url::parse(value)
        .map_err(|_| AppError::Config(format!("{name} 必须是有效的 HTTP(S) URL").into()))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AppError::Config(
            format!("{name} 必须是无认证信息的 HTTP(S) URL").into(),
        ));
    }
    Ok(url)
}

fn validate_tenant_code(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(AppError::Config(
            "YPAY_TENANT_CODE 只能包含字母、数字、连字符和下划线".into(),
        ));
    }
    Ok(())
}

fn parse_public_base_url(value: &str) -> Result<Url> {
    let url = parse_http_url("PUBLIC_BASE_URL", value)?;
    if url.path() != "/" {
        return Err(AppError::Config(
            "PUBLIC_BASE_URL 必须是站点根目录的 HTTP(S) URL".into(),
        ));
    }
    if url.scheme() == "http" && !is_loopback_url(&url) {
        return Err(AppError::Config(
            "公开服务必须使用 HTTPS（回环地址除外）".into(),
        ));
    }
    Ok(url)
}

fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

fn validate_cookie_name(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(AppError::Config(
            "SESSION_COOKIE_NAME 只能包含字母、数字、下划线和连字符".into(),
        ));
    }
    Ok(())
}

fn required_env(name: &str) -> Result<String> {
    optional_env(name).ok_or_else(|| AppError::Config(format!("缺少环境变量 {name}").into()))
}

fn optional_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// `HH:MM` on a 24-hour clock (`6:00` too, as chrono read it), as minutes past midnight.
fn parse_clock(text: &str) -> Option<u32> {
    let (hours, minutes) = text.split_once(':')?;
    let digits = |part: &str| {
        ((1..=2).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    let (hours, minutes) = (digits(hours)?, digits(minutes)?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

fn env_value(name: &str, default: &str) -> String {
    optional_env(name).unwrap_or_else(|| default.to_string())
}

fn parse_env<T>(name: &str, default: T) -> Result<T>
where
    T: std::str::FromStr,
{
    match optional_env(name) {
        Some(value) => value
            .parse()
            .map_err(|_| AppError::Config(format!("环境变量 {name} 的值无效").into())),
        None => Ok(default),
    }
}

fn bool_env(name: &str, default: bool) -> Result<bool> {
    match optional_env(name) {
        None => Ok(default),
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" => Ok(false),
            _ => Err(AppError::Config(
                format!("环境变量 {name} 必须是 true 或 false").into(),
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_clock, parse_public_base_url, validate_cookie_name};

    #[test]
    fn reads_the_briefing_time_as_minutes() {
        assert_eq!(parse_clock("06:00"), Some(360));
        assert_eq!(parse_clock("6:05"), Some(365));
        assert_eq!(parse_clock("23:59"), Some(1_439));
        for text in ["24:00", "6", "06:60", "06:0a", "006:00", ":30"] {
            assert_eq!(parse_clock(text), None, "{text}");
        }
    }

    #[test]
    fn accepts_only_root_http_urls() {
        assert!(parse_public_base_url("https://news.example.com/").is_ok());
        // The site root has one form, with or without its slash.
        assert_eq!(
            parse_public_base_url("https://news.example.com")
                .unwrap()
                .as_str(),
            "https://news.example.com/"
        );
        assert!(parse_public_base_url("http://127.0.0.1:8788/").is_ok());
        assert!(parse_public_base_url("https://news.example.com/app").is_err());
        assert!(parse_public_base_url("http://news.example.com/").is_err());
    }

    #[test]
    fn validates_cookie_names() {
        assert!(validate_cookie_name("news_session").is_ok());
        assert!(validate_cookie_name("bad cookie").is_err());
    }
}
