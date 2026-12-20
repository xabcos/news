use crate::{
    auth::{self, PlanLimits, User},
    clock::{self, Day},
    db::{Db, FromRow, row},
    error::{ApiJson, ApiQuery, AppError, Result},
    runner,
    state::AppState,
};
use axum::{
    Extension, Json, Router,
    extract::{FromRequestParts, Path, State},
    http::{StatusCode, request::Parts},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::SystemTime;
use tokio_postgres::{Row, error::SqlState};
use uuid::Uuid;

/// The Beijing date boundary is shared by the user dashboard and scheduler.
/// One editorial direction with its fetch cadence. Hours and weekdays are Beijing's;
/// `weekdays` uses ISO numbering (1 = Monday).
#[derive(Debug, Clone, Serialize)]
pub struct Topic {
    pub id: String,
    /// NULL marks one of the administrator-managed public topics.  Non-NULL
    /// topics belong to exactly one personal account.
    #[serde(skip_serializing)]
    pub owner_user_id: Option<i64>,
    /// Set only on personal API responses when the current plan no longer
    /// covers this retained topic. It is not persisted in the database.
    #[serde(skip_serializing_if = "is_false")]
    pub plan_locked: bool,
    pub name: String,
    pub name_en: String,
    pub description: String,
    pub brief: String,
    pub enabled: bool,
    pub visible: bool,
    pub interval_minutes: i32,
    pub window_start: i32,
    pub window_start_minute: i32,
    pub window_end: i32,
    pub weekdays: Vec<i16>,
    pub model: String,
    pub reasoning_effort: String,
    pub max_items: i32,
    pub lookback_hours: i32,
    pub daily_run_cap: i32,
    pub sort_weight: i32,
    #[serde(default, with = "crate::clock::rfc3339::option")]
    pub next_run_at: Option<SystemTime>,
    #[serde(default, with = "crate::clock::rfc3339::option")]
    pub last_run_at: Option<SystemTime>,
    pub last_status: Option<String>,
    pub consecutive_failures: i32,
    #[serde(with = "crate::clock::rfc3339")]
    pub created_at: SystemTime,
    #[serde(with = "crate::clock::rfc3339")]
    pub updated_at: SystemTime,
}

impl FromRow for Topic {
    fn from_row(row: &Row) -> std::result::Result<Self, tokio_postgres::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            owner_user_id: row.try_get("owner_user_id")?,
            // Not a column: the plan decides it once the topics are listed.
            plan_locked: false,
            name: row.try_get("name")?,
            name_en: row.try_get("name_en")?,
            description: row.try_get("description")?,
            brief: row.try_get("brief")?,
            enabled: row.try_get("enabled")?,
            visible: row.try_get("visible")?,
            interval_minutes: row.try_get("interval_minutes")?,
            window_start: row.try_get("window_start")?,
            window_start_minute: row.try_get("window_start_minute")?,
            window_end: row.try_get("window_end")?,
            weekdays: row.try_get("weekdays")?,
            model: row.try_get("model")?,
            reasoning_effort: row.try_get("reasoning_effort")?,
            max_items: row.try_get("max_items")?,
            lookback_hours: row.try_get("lookback_hours")?,
            daily_run_cap: row.try_get("daily_run_cap")?,
            sort_weight: row.try_get("sort_weight")?,
            next_run_at: row.try_get("next_run_at")?,
            last_run_at: row.try_get("last_run_at")?,
            last_status: row.try_get("last_status")?,
            consecutive_failures: row.try_get("consecutive_failures")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Copy)]
enum TopicScope {
    Personal,
    Public,
}

impl TopicScope {
    fn is_public(self) -> bool {
        matches!(self, Self::Public)
    }
}

/// A workspace request's account and the catalogue it manages. The route prefix sets the
/// scope, and the account's role has to match it.
struct Scoped {
    user: User,
    scope: TopicScope,
}

impl FromRequestParts<AppState> for Scoped {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let scope = *parts
            .extensions
            .get::<TopicScope>()
            .expect("workspace routes carry their scope");
        let user = User::from_request_parts(parts, state).await?;
        match scope {
            TopicScope::Personal => auth::require_personal(&user)?,
            TopicScope::Public => auth::require_admin(&user)?,
        }
        Ok(Self { user, scope })
    }
}

row! {
    #[derive(Debug, Serialize)]
    struct Run {
        id: Uuid,
        triggered_by: String,
        status: String,
        #[serde(with = "crate::clock::rfc3339")]
        started_at: SystemTime,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        finished_at: Option<SystemTime>,
        model: String,
        input_tokens: i32,
        cached_tokens: i32,
        output_tokens: i32,
        reasoning_tokens: i32,
        web_search_calls: i32,
        x_search_calls: i32,
        cost_ticks: i64,
        returned_count: i32,
        new_count: i32,
        dup_count: i32,
        dropped_count: i32,
        error: Option<String>,
    }
}

row! {
    #[derive(Debug, Serialize)]
    struct Item {
        id: Uuid,
        topic_id: String,
        day: Day,
        title: String,
        summary: String,
        title_en: String,
        summary_en: String,
        url: String,
        source: String,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        published_at: Option<SystemTime>,
        tags: Vec<String>,
        tags_en: Vec<String>,
        importance: i16,
        #[serde(with = "crate::clock::rfc3339")]
        first_seen_at: SystemTime,
        seen_count: i32,
        hidden: bool,
        pinned: bool,
    }
}

/// Every editable column, all optional: a PATCH body, or the settings part of a create.
#[derive(Debug, Deserialize)]
struct TopicFields {
    name: Option<String>,
    name_en: Option<String>,
    description: Option<String>,
    brief: Option<String>,
    enabled: Option<bool>,
    visible: Option<bool>,
    interval_minutes: Option<i32>,
    window_start: Option<i32>,
    window_start_minute: Option<i32>,
    window_end: Option<i32>,
    weekdays: Option<Vec<i16>>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    max_items: Option<i32>,
    lookback_hours: Option<i32>,
    daily_run_cap: Option<i32>,
    sort_weight: Option<i32>,
}

impl TopicFields {
    /// Personal topics keep their plan's daily cap and the same daytime schedule on
    /// creation and edit. Unset service fields use the INSERT defaults or stay unchanged.
    fn for_scope(self, scope: TopicScope, limits: PlanLimits) -> Self {
        if scope.is_public() {
            return self;
        }
        Self {
            window_start: Some(6),
            window_start_minute: Some(0),
            window_end: Some(24),
            weekdays: Some(vec![1, 2, 3, 4, 5, 6, 7]),
            model: None,
            reasoning_effort: None,
            max_items: None,
            lookback_hours: None,
            daily_run_cap: Some(limits.daily_run_cap),
            sort_weight: None,
            ..self
        }
    }
}

#[derive(Debug, Deserialize)]
struct CreateTopic {
    #[serde(default)]
    id: Option<String>,
    #[serde(flatten)]
    fields: TopicFields,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateItem {
    hidden: Option<bool>,
    pinned: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct RunsQuery {
    limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ItemsQuery {
    day: Option<Day>,
}

/// Returns the limits currently effective for a topic owner. Public topics are
/// administrator-managed and retain the original service-wide daily guard.
pub(crate) async fn limits_for_topic(state: &AppState, topic: &Topic) -> Result<PlanLimits> {
    let Some(owner_user_id) = topic.owner_user_id else {
        return Ok(PlanLimits {
            max_topics: i64::MAX,
            min_interval_minutes: 15,
            daily_run_cap: topic.daily_run_cap.max(1),
        });
    };
    let pro_until = state
        .pool
        .optional_value::<Option<SystemTime>>(
            "SELECT pro_until FROM users WHERE id = $1",
            &[&owner_user_id],
        )
        .await?
        .flatten();
    Ok(
        if pro_until.is_some_and(|until| until > SystemTime::now()) {
            auth::PRO_LIMITS
        } else {
            auth::FREE_LIMITS
        },
    )
}

/// A downgraded account keeps its old topics, but only the oldest topics that
/// fit the current plan remain runnable. Deleting one naturally promotes the
/// next topic without another subscription-state column.
pub(crate) async fn personal_topic_allowed(
    db: &impl Db,
    topic: &Topic,
    max_topics: i64,
) -> Result<bool> {
    let Some(owner_user_id) = topic.owner_user_id else {
        return Ok(true);
    };
    let position = db
        .value::<i64>(
            "SELECT COUNT(*) FROM topics
             WHERE owner_user_id = $1
               AND (created_at < $2 OR (created_at = $2 AND id <= $3))",
            &[&owner_user_id, &topic.created_at, &topic.id],
        )
        .await?;
    Ok(position <= max_topics)
}

/// Wakes the topics that fit a newly active plan. Topics that were retained
/// while a user was on Free have no due slot; setting only NULL slots avoids
/// disturbing an already scheduled cadence.
pub(crate) async fn wake_personal_topics(
    state: &AppState,
    user_id: i64,
    max_topics: i64,
) -> Result<()> {
    state
        .pool
        .run(
            "WITH allowed AS (
                 SELECT id FROM topics
                 WHERE owner_user_id = $1
                 ORDER BY created_at, id
                 LIMIT $2
             )
             UPDATE topics
             SET next_run_at = COALESCE(next_run_at, NOW())
             WHERE enabled AND id IN (SELECT id FROM allowed)",
            &[&user_id, &max_topics],
        )
        .await?;
    Ok(())
}

async fn load_topic(state: &AppState, id: &str, user: &User, scope: TopicScope) -> Result<Topic> {
    let topic = if scope.is_public() {
        state
            .pool
            .optional::<Topic>(
                "SELECT * FROM topics WHERE id = $1 AND owner_user_id IS NULL",
                &[&id],
            )
            .await?
    } else {
        state
            .pool
            .optional::<Topic>(
                "SELECT * FROM topics WHERE id = $1 AND owner_user_id = $2",
                &[&id, &user.id],
            )
            .await?
    };
    topic.ok_or_else(|| AppError::NotFound("主题不存在".into()))
}

fn generated_topic_id() -> String {
    // UUID's compact hexadecimal form fits the existing 32-character slug
    // constraint and prevents a personal topic from colliding with a public id.
    Uuid::new_v4().simple().to_string()
}

fn validate_interval(interval: Option<i32>, limits: PlanLimits) -> Result<()> {
    if interval.is_some_and(|minutes| minutes < limits.min_interval_minutes) {
        return Err(AppError::BadRequest(
            format!(
                "当前套餐的最小抓取间隔是 {} 分钟",
                limits.min_interval_minutes
            )
            .into(),
        ));
    }
    Ok(())
}

/// `/api/me` is one personal account; `/api/admin` is the public editorial catalogue.
pub(crate) fn router() -> Router<AppState> {
    let scoped = |scope: TopicScope| {
        Router::new()
            .route("/topics", get(list_topics).post(create_topic))
            .route("/topics/{id}", patch(update_topic).delete(delete_topic))
            .route("/topics/{id}/run", post(run_topic))
            .route("/topics/{id}/runs", get(list_runs))
            .route("/topics/{id}/items", get(list_items))
            .route("/items/{id}", patch(update_item).delete(delete_item))
            .route("/status", get(status))
            .layer(Extension(scope))
    };
    Router::new()
        .nest("/api/me", scoped(TopicScope::Personal))
        .nest("/api/admin", scoped(TopicScope::Public))
}

// ---------------------------------------------------------------------------
// Schedule
// ---------------------------------------------------------------------------

/// An interval covering a whole day means "once per active day, at the start time".
const DAILY_INTERVAL_MINUTES: i32 = 1440;

/// When the topic should run next. `last` is the run the cadence continues from;
/// `None` (a new or re-enabled topic) asks for the first run as soon as the window allows.
/// Failures back off exponentially from 15 minutes, never beyond the normal interval, and
/// a topic that has hit its daily cap waits for the next day's window. When
/// `window_end` is earlier than `window_start`, the window crosses midnight and
/// weekdays are attached to the day on which the window starts. A daily topic that last
/// succeeded waits for the next start time instead, so neither the time a run happened to
/// start nor a manual run moves its clock time. Neither the interval nor a failure backoff
/// goes below `min_interval_minutes`, the plan's floor, so a backoff never schedules a free
/// topic at 15 minutes only for the same admission policy to reject it.
pub fn next_run_with_min_interval(
    topic: &Topic,
    now: SystemTime,
    last: Option<SystemTime>,
    today_runs: i64,
    min_interval_minutes: i32,
) -> SystemTime {
    let delay = clock::MINUTE
        * effective_run_delay_minutes(
            topic.interval_minutes,
            topic.consecutive_failures,
            min_interval_minutes,
        ) as u32;
    let daily = topic.interval_minutes >= DAILY_INTERVAL_MINUTES && topic.consecutive_failures <= 0;
    let mut candidate = match last {
        Some(at) if daily => next_start_after(topic, at),
        Some(at) => at + delay,
        None => now,
    }
    .max(now);
    let start = window_start_time(topic);
    let overnight = topic.window_start > topic.window_end;
    if today_runs >= i64::from(topic.daily_run_cap) {
        let anchor_day =
            if overnight && ((clock::beijing_minute(now) / 60) as i32) < topic.window_end {
                Day::of(now).pred()
            } else {
                Day::of(now)
            };
        candidate = candidate.max(next_window_start(topic, anchor_day.succ()));
    }
    loop {
        let day = Day::of(candidate);
        let minute = clock::beijing_minute(candidate);
        let hour = (minute / 60) as i32;
        if overnight {
            // After midnight, the active window belongs to the previous day's
            // start date. The daytime gap rolls forward to the next start.
            let anchor_day = if hour < topic.window_end {
                day.pred()
            } else {
                day
            };
            let in_window = minute >= start || hour < topic.window_end;
            if in_window && topic.weekdays.contains(&(anchor_day.weekday() as i16)) {
                break;
            }
            candidate = next_window_start(topic, day);
        } else {
            let weekday = day.weekday() as i16;
            if !topic.weekdays.contains(&weekday) || hour >= topic.window_end {
                candidate = next_window_start(topic, day.succ());
            } else if minute < start {
                candidate = next_window_start(topic, day);
            } else {
                break;
            }
        }
    }
    candidate
}

/// Returns the delay admission should enforce after the last run. Failed runs
/// retry with exponential backoff, while successful runs keep the configured
/// cadence. The plan floor applies to both paths.
pub(crate) fn effective_run_delay_minutes(
    interval_minutes: i32,
    consecutive_failures: i32,
    min_interval_minutes: i32,
) -> i64 {
    let interval = i64::from(interval_minutes.max(min_interval_minutes));
    if consecutive_failures <= 0 {
        // A daily topic follows its start time; only the floor separates two of its runs.
        return if interval_minutes >= DAILY_INTERVAL_MINUTES {
            i64::from(min_interval_minutes)
        } else {
            interval
        };
    }
    let backoff = 15_i64 * 2_i64.pow((consecutive_failures.clamp(1, 7) - 1) as u32);
    interval.min(backoff).max(i64::from(min_interval_minutes))
}

/// The time of day the window opens, in minutes past midnight.
fn window_start_time(topic: &Topic) -> u32 {
    topic.window_start as u32 * 60 + topic.window_start_minute as u32
}

fn next_window_start(topic: &Topic, from: Day) -> SystemTime {
    let mut day = from;
    loop {
        let weekday = day.weekday() as i16;
        if topic.weekdays.contains(&weekday) {
            return day.at(window_start_time(topic));
        }
        day = day.succ();
    }
}

/// The first window start strictly after `at`.
fn next_start_after(topic: &Topic, at: SystemTime) -> SystemTime {
    if clock::beijing_minute(at) < window_start_time(topic) {
        next_window_start(topic, Day::of(at))
    } else {
        next_window_start(topic, Day::of(at).succ())
    }
}

// ---------------------------------------------------------------------------
// Admin API
// ---------------------------------------------------------------------------

async fn status(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
) -> Result<Json<serde_json::Value>> {
    let mut running = state.in_flight().iter().cloned().collect::<Vec<_>>();
    let since = Day::today().start();
    let (runs, cost_ticks) = if scope.is_public() {
        let public = state
            .pool
            .values::<String>("SELECT id FROM topics WHERE owner_user_id IS NULL", &[])
            .await?
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        running.retain(|id| public.contains(id));
        state.pool.one::<(i64, i64)>(
            "SELECT COUNT(runs.*), COALESCE(SUM(runs.cost_ticks), 0)::BIGINT FROM runs JOIN topics ON topics.id = runs.topic_id WHERE topics.owner_user_id IS NULL AND runs.started_at >= $1",
            &[&since],
        )
        .await?
    } else {
        let owned = state
            .pool
            .values::<String>(
                "SELECT id FROM topics WHERE owner_user_id = $1",
                &[&user.id],
            )
            .await?
            .into_iter()
            .collect::<std::collections::HashSet<_>>();
        running.retain(|id| owned.contains(id));
        state.pool.one::<(i64, i64)>(
            "SELECT COUNT(*), COALESCE(SUM(runs.cost_ticks), 0)::BIGINT FROM runs JOIN topics ON topics.id = runs.topic_id WHERE topics.owner_user_id = $1 AND runs.started_at >= $2",
            &[&user.id, &since],
        )
        .await?
    };
    let mut response = json!({
        "running": running,
        "today": { "runs": runs, "cost_ticks": cost_ticks },
        "timezone": clock::ZONE,
        "now": clock::format_rfc3339(SystemTime::now()),
    });
    if scope.is_public() {
        // The total is an O(1) counter maintained by a database trigger.  The weekly
        // range uses the partial last-login index and is refreshed with the existing
        // admin status poll, so the browser does not need another request.
        let (registered, active_7d) = state.pool.one::<(i64, i64)>(
            "SELECT registered_count, (SELECT COUNT(*) FROM users WHERE status AND last_login_at >= NOW() - INTERVAL '7 days') FROM user_metrics WHERE id = TRUE",
            &[],
        )
        .await?;
        response["users"] = json!({
            "active_7d": active_7d,
            "registered": registered,
        });
        // Where 调研, 分享, 时代 and 追踪 stand among the topics, which the list marks.
        response["articles_weight"] = json!(crate::site::ARTICLES_WEIGHT);
    }
    Ok(Json(response))
}

async fn list_topics(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
) -> Result<Json<Vec<Topic>>> {
    let mut topics = if scope.is_public() {
        state
            .pool
            .all::<Topic>(
                "SELECT * FROM topics WHERE owner_user_id IS NULL ORDER BY sort_weight, created_at",
                &[],
            )
            .await?
    } else {
        state
            .pool
            .all::<Topic>(
                "SELECT * FROM topics WHERE owner_user_id = $1 ORDER BY created_at, id",
                &[&user.id],
            )
            .await?
    };
    if !scope.is_public() {
        let max_topics = user.limits().max_topics as usize;
        for (index, topic) in topics.iter_mut().enumerate() {
            topic.plan_locked = index >= max_topics;
        }
    }
    Ok(Json(topics))
}

async fn create_topic(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    ApiJson(request): ApiJson<CreateTopic>,
) -> Result<(StatusCode, Json<Topic>)> {
    if !scope.is_public() && !user.can_create_personal_topic() {
        return Err(AppError::Forbidden(
            "创建抓取任务需要 Pro 套餐，请先购买".into(),
        ));
    }
    let limits = user.limits();
    let f = request.fields.for_scope(scope, limits);
    let name = f
        .name
        .ok_or_else(|| AppError::BadRequest("需要 name".into()))?;
    let brief = f
        .brief
        .ok_or_else(|| AppError::BadRequest("需要 brief".into()))?;
    let interval = f.interval_minutes.unwrap_or(if scope.is_public() {
        60
    } else {
        limits.min_interval_minutes
    });
    if !scope.is_public() {
        validate_interval(Some(interval), limits)?;
    }
    let id = if scope.is_public() {
        request.id.unwrap_or_else(generated_topic_id)
    } else {
        generated_topic_id()
    };
    if ["insight", crate::bookmarks::TOPIC]
        .iter()
        .any(|taken| id.trim().eq_ignore_ascii_case(taken))
    {
        return Err(AppError::BadRequest("该 ID 已用于站内入口".into()));
    }
    let owner_user_id = (!scope.is_public()).then_some(user.id);
    let model = f.model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    // The connection returns to the pool once committed, before the reloads below.
    let topic = {
        let mut client = state.pool.get().await?;
        let transaction = client.transaction().await?;
        if !scope.is_public() {
            // Serialising the count and insert keeps two tabs from creating a
            // second topic at the same time without requiring a trigger.
            transaction
                .run("SELECT pg_advisory_xact_lock($1)", &[&user.id])
                .await?;
            let count = transaction
                .value::<i64>(
                    "SELECT COUNT(*) FROM topics WHERE owner_user_id = $1",
                    &[&user.id],
                )
                .await?;
            if count >= limits.max_topics {
                return Err(AppError::TooManyRequests(
                    format!("当前套餐最多创建 {} 个主题", limits.max_topics).into(),
                ));
            }
        }
        let topic = transaction
            .one::<Topic>(
                r#"
            INSERT INTO topics (
                id, owner_user_id, name, name_en, description, brief, enabled, interval_minutes, window_start,
                window_end, weekdays, model, reasoning_effort, max_items, lookback_hours,
                daily_run_cap, sort_weight, visible, window_start_minute
            ) VALUES (
                LOWER(BTRIM($1)), $2, BTRIM($3), BTRIM(COALESCE($4, '')), BTRIM(COALESCE($5, '')), BTRIM($6),
                COALESCE($7, TRUE), $8, COALESCE($9, 6), COALESCE($10, 24),
                COALESCE($11::smallint[], '{1,2,3,4,5}'), COALESCE(NULLIF(BTRIM($12), ''), $18), COALESCE($13, 'low'),
                COALESCE($14, 8), COALESCE($15, 24), COALESCE($16, 24), COALESCE($17, 0), COALESCE($19, TRUE),
                COALESCE($20, 0)
            )
            RETURNING *
            "#,
                &[
                    &id,
                    &owner_user_id,
                    &name,
                    &f.name_en,
                    &f.description,
                    &brief,
                    &f.enabled,
                    &interval,
                    &f.window_start,
                    &f.window_end,
                    &f.weekdays,
                    &model,
                    &f.reasoning_effort,
                    &f.max_items,
                    &f.lookback_hours,
                    &f.daily_run_cap,
                    &f.sort_weight,
                    &state.config.ai_default_model,
                    &f.visible,
                    &f.window_start_minute,
                ],
            )
            .await
            .map_err(map_db_error)?;
        transaction.commit().await?;
        topic
    };
    // Both follow the committed row even when one of them fails.
    let reloaded = if scope.is_public() {
        state.digest.reload_topics(&state).await
    } else {
        Ok(())
    };
    let topic = runner::reschedule_or_defer(&state, &topic).await?;
    reloaded?;
    Ok((StatusCode::CREATED, Json(topic)))
}

async fn update_topic(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<String>,
    ApiJson(f): ApiJson<TopicFields>,
) -> Result<Json<Topic>> {
    // Resolve ownership before applying the patch; an inaccessible id is
    // intentionally indistinguishable from a missing one.
    let current = load_topic(&state, &id, &user, scope).await?;
    let limits = if scope.is_public() {
        PlanLimits {
            max_topics: i64::MAX,
            min_interval_minutes: 15,
            daily_run_cap: current.daily_run_cap,
        }
    } else {
        user.limits()
    };
    validate_interval(f.interval_minutes, limits)?;
    let f = f.for_scope(scope, limits);
    // COALESCE merges the provided fields in the database, so no read-before-write is
    // needed and the schema's CHECK constraints validate exactly what changed.
    let topic = state
        .pool
        .optional::<Topic>(
            r#"
        UPDATE topics SET
            name = COALESCE(BTRIM($2), name),
            name_en = COALESCE(BTRIM($3), name_en),
            description = COALESCE(BTRIM($4), description),
            brief = COALESCE(BTRIM($5), brief),
            enabled = COALESCE($6, enabled),
            interval_minutes = COALESCE($7, interval_minutes),
            window_start = COALESCE($8, window_start),
            window_end = COALESCE($9, window_end),
            weekdays = COALESCE($10, weekdays),
            model = COALESCE(NULLIF(BTRIM($11), ''), model),
            reasoning_effort = COALESCE($12, reasoning_effort),
            max_items = COALESCE($13, max_items),
            lookback_hours = COALESCE($14, lookback_hours),
            daily_run_cap = COALESCE($15, daily_run_cap),
            sort_weight = COALESCE($16, sort_weight),
            visible = COALESCE($19, visible),
            window_start_minute = COALESCE($20, window_start_minute),
            updated_at = NOW()
        WHERE id = $1 AND (($17 AND owner_user_id IS NULL) OR (NOT $17 AND owner_user_id = $18))
        RETURNING *
        "#,
            &[
                &id,
                &f.name,
                &f.name_en,
                &f.description,
                &f.brief,
                &f.enabled,
                &f.interval_minutes,
                &f.window_start,
                &f.window_end,
                &f.weekdays,
                &f.model,
                &f.reasoning_effort,
                &f.max_items,
                &f.lookback_hours,
                &f.daily_run_cap,
                &f.sort_weight,
                &scope.is_public(),
                &user.id,
                &f.visible,
                &f.window_start_minute,
            ],
        )
        .await
        .map_err(map_db_error)?
        .ok_or_else(|| AppError::NotFound("主题不存在".into()))?;
    // Both follow the committed row even when one of them fails.
    let reloaded = if scope.is_public() {
        if current.enabled != topic.enabled || current.visible != topic.visible {
            state.digest.forget_topic(&id).await;
        }
        state.digest.reload_topics(&state).await
    } else {
        Ok(())
    };
    let topic = runner::reschedule_or_defer(&state, &topic).await?;
    reloaded?;
    Ok(Json(topic))
}

async fn delete_topic(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<String>,
) -> Result<Response> {
    // The connection returns to the pool once committed, before the reloads below.
    {
        let mut client = state.pool.get().await?;
        let transaction = client.transaction().await?;
        if !scope.is_public() {
            // Keep deletion and the quota-promotion wake-up ordered with create and
            // run admission for this account.
            transaction
                .run("SELECT pg_advisory_xact_lock($1)", &[&user.id])
                .await?;
        }
        let deleted = transaction
            .run(
                "DELETE FROM topics WHERE id = $1 AND (($2 AND owner_user_id IS NULL) OR (NOT $2 AND owner_user_id = $3))",
                &[&id, &scope.is_public(), &user.id],
            )
            .await?;
        if deleted == 0 {
            return Err(AppError::NotFound("主题不存在".into()));
        }
        transaction.commit().await?;
    }
    if scope.is_public() {
        state.digest.forget_topic(&id).await;
        state.digest.reload_topics(&state).await?;
    } else {
        if let Err(error) = wake_personal_topics(&state, user.id, user.limits().max_topics).await {
            tracing::warn!(%error, user_id = user.id, "failed to wake personal topics");
        }
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn run_topic(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<serde_json::Value>)> {
    let topic = load_topic(&state, &id, &user, scope).await?;
    let run_id = runner::start(&state, &topic, "manual").await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "run_id": run_id }))))
}

async fn list_runs(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<RunsQuery>,
) -> Result<Json<Vec<Run>>> {
    load_topic(&state, &id, &user, scope).await?;
    let runs = state
        .pool
        .all::<Run>(
            "SELECT id, triggered_by, status, started_at, finished_at, model,
                    input_tokens, cached_tokens, output_tokens, reasoning_tokens,
                    web_search_calls, x_search_calls, cost_ticks, returned_count,
                    new_count, dup_count, dropped_count, error
             FROM runs WHERE topic_id = $1 ORDER BY started_at DESC LIMIT $2",
            &[&id, &query.limit.unwrap_or(50).clamp(1, 200)],
        )
        .await?;
    Ok(Json(runs))
}

async fn list_items(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<String>,
    ApiQuery(query): ApiQuery<ItemsQuery>,
) -> Result<Json<Vec<Item>>> {
    load_topic(&state, &id, &user, scope).await?;
    let day = match query.day {
        Some(day) => day,
        None => state
            .pool
            .value::<Option<Day>>("SELECT MAX(day) FROM items WHERE topic_id = $1", &[&id])
            .await?
            .unwrap_or_else(Day::today),
    };
    let items = state
        .pool
        .all::<Item>(
            "SELECT id, topic_id, day, title, summary, title_en, summary_en, url, source,
                    published_at, tags, tags_en, importance, first_seen_at,
                    seen_count, hidden, pinned
             FROM items WHERE topic_id = $1 AND day = $2
             ORDER BY pinned DESC, published_at DESC NULLS LAST, first_seen_at DESC",
            &[&id, &day],
        )
        .await?;
    Ok(Json(items))
}

async fn update_item(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<Uuid>,
    ApiJson(request): ApiJson<UpdateItem>,
) -> Result<Json<Item>> {
    // The connection returns to the pool once committed, before the refresh below.
    let item = {
        let mut client = state.pool.get().await?;
        let transaction = client.transaction().await?;
        let item = transaction
            .optional::<Item>(
                "UPDATE items SET hidden = COALESCE($2, hidden), pinned = COALESCE($3, pinned)
                 WHERE id = $1 AND EXISTS (
                     SELECT 1 FROM topics WHERE topics.id = items.topic_id
                     AND (($4 AND topics.owner_user_id IS NULL) OR (NOT $4 AND topics.owner_user_id = $5))
                 )
                 RETURNING id, topic_id, day, title, summary, title_en, summary_en, url, source,
                           published_at, tags, tags_en, importance, first_seen_at,
                           seen_count, hidden, pinned",
                &[
                    &id,
                    &request.hidden,
                    &request.pinned,
                    &scope.is_public(),
                    &user.id,
                ],
            )
            .await?
            .ok_or_else(|| AppError::NotFound("条目不存在".into()))?;
        if request.hidden.is_some() || request.pinned.is_some() {
            transaction
                .run(
                    "UPDATE topics SET feed_revision = feed_revision + 1 WHERE id = $1",
                    &[&item.topic_id],
                )
                .await?;
        }
        transaction.commit().await?;
        item
    };
    if scope.is_public() {
        republish(&state, &item.topic_id, item.day).await;
    }
    Ok(Json(item))
}

async fn delete_item(
    State(state): State<AppState>,
    Scoped { user, scope }: Scoped,
    Path(id): Path<Uuid>,
) -> Result<Response> {
    // The connection returns to the pool once committed, before the refresh below.
    let (topic_id, day) = {
        let mut client = state.pool.get().await?;
        let transaction = client.transaction().await?;
        let (topic_id, day) = transaction.optional::<(String, Day)>(
            "DELETE FROM items WHERE id = $1 AND EXISTS (SELECT 1 FROM topics WHERE topics.id = items.topic_id AND (($2 AND topics.owner_user_id IS NULL) OR (NOT $2 AND topics.owner_user_id = $3))) RETURNING topic_id, day",
            &[&id, &scope.is_public(), &user.id],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("条目不存在".into()))?;
        // An item deleted by hand is taken down, unlike one pruned by age: its bookmarks go too.
        transaction
            .run("DELETE FROM bookmarks WHERE target = $1", &[&id])
            .await?;
        transaction
            .run(
                "UPDATE topics SET feed_revision = feed_revision + 1 WHERE id = $1",
                &[&topic_id],
            )
            .await?;
        transaction.commit().await?;
        (topic_id, day)
    };
    if scope.is_public() {
        republish(&state, &topic_id, day).await;
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Shows readers an edit that is already committed. Should reloading the day fail, the
/// topic's kept days go, so the next read loads them again instead of serving the old ones.
async fn republish(state: &AppState, topic: &str, day: Day) {
    if let Err(error) = state.digest.refresh(state, topic, day).await {
        tracing::warn!(%error, topic, "feed refresh after an edit failed");
        state.digest.forget_topic(topic).await;
    }
}

/// Translates the schema's own guarantees back into the API's error contract, so the
/// checks live once, in the database.
fn map_db_error(error: AppError) -> AppError {
    let code = error.sql_state();
    if code == Some(&SqlState::UNIQUE_VIOLATION) {
        AppError::Conflict("主题 ID 已存在".into())
    } else if code == Some(&SqlState::CHECK_VIOLATION) {
        AppError::BadRequest(
            match error.constraint() {
                Some("topics_id_valid") => "主题 ID 只能包含小写字母、数字和连字符，最长 32 位",
                Some("topics_name_valid") => "名称不能为空且不超过 60 字",
                Some("topics_name_en_valid") => "英文名称不超过 60 字",
                Some("topics_description_valid") => "说明不超过 200 字",
                Some("topics_brief_valid") => "方向描述不能为空且不超过 8192 字",
                Some("topics_interval_valid") => "间隔必须在 15 到 1440 分钟之间",
                Some("topics_window_minute_valid") => "开始分钟必须在 0 到 59 之间",
                Some("topics_window_valid") => {
                    "时间窗必须有效；结束时间早于开始时间表示跨午夜，且两者不能相同"
                }
                Some("topics_weekdays_valid") => "星期必须是 1 到 7 的非空列表",
                Some("topics_model_valid") => "模型名称无效",
                Some("topics_effort_valid") => "reasoning_effort 必须是 low、medium 或 high",
                Some("topics_max_items_valid") => "每次条数必须在 1 到 30 之间",
                Some("topics_lookback_valid") => "回看时长必须在 1 到 72 小时之间",
                Some("topics_cap_valid") => "每日上限必须在 1 到 96 之间",
                _ => "请求内容不符合要求",
            }
            .into(),
        )
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Topic, TopicFields, TopicScope, effective_run_delay_minutes, next_run_with_min_interval,
    };
    use crate::{auth::PRO_LIMITS, clock::Day};
    use std::time::SystemTime;

    #[test]
    fn personal_topics_keep_their_cadence_and_use_the_plan_schedule() {
        let fields = || -> TopicFields {
            serde_json::from_value(serde_json::json!({
                "interval_minutes": 120, "window_start": 8, "window_start_minute": 15,
                "window_end": 18, "weekdays": [1, 3], "model": "custom", "reasoning_effort": "high",
                "max_items": 10, "lookback_hours": 3, "daily_run_cap": 96, "sort_weight": 7
            }))
            .unwrap()
        };
        let personal = fields().for_scope(TopicScope::Personal, PRO_LIMITS);
        assert_eq!(personal.interval_minutes, Some(120));
        assert_eq!(personal.daily_run_cap, Some(PRO_LIMITS.daily_run_cap));
        assert_eq!(personal.window_start, Some(6));
        assert_eq!(personal.window_start_minute, Some(0));
        assert_eq!(personal.window_end, Some(24));
        assert_eq!(personal.weekdays, Some(vec![1, 2, 3, 4, 5, 6, 7]));
        assert!(personal.model.is_none() && personal.reasoning_effort.is_none());
        assert!(personal.max_items.is_none() && personal.lookback_hours.is_none());
        assert!(personal.sort_weight.is_none());

        let public = fields().for_scope(TopicScope::Public, PRO_LIMITS);
        assert_eq!(public.model.as_deref(), Some("custom"));
        assert_eq!(public.daily_run_cap, Some(96));
        assert_eq!(public.weekdays, Some(vec![1, 3]));
        assert_eq!(public.sort_weight, Some(7));
    }

    /// The scheduler with the 15-minute floor.
    fn next_run(
        topic: &Topic,
        now: SystemTime,
        last: Option<SystemTime>,
        today_runs: i64,
    ) -> SystemTime {
        next_run_with_min_interval(topic, now, last, today_runs, 15)
    }

    fn topic() -> Topic {
        Topic {
            id: "ai".into(),
            owner_user_id: None,
            plan_locked: false,
            name: "AI".into(),
            name_en: String::new(),
            description: String::new(),
            brief: "AI".into(),
            enabled: true,
            visible: true,
            interval_minutes: 60,
            window_start: 6,
            window_start_minute: 0,
            window_end: 24,
            weekdays: vec![1, 2, 3, 4, 5],
            model: "grok-4.7".into(),
            reasoning_effort: "low".into(),
            max_items: 8,
            lookback_hours: 24,
            daily_run_cap: 24,
            sort_weight: 0,
            next_run_at: None,
            last_run_at: None,
            last_status: None,
            consecutive_failures: 0,
            created_at: SystemTime::now(),
            updated_at: SystemTime::now(),
        }
    }

    fn overnight_topic() -> Topic {
        let mut topic = topic();
        topic.id = "overnight".into();
        topic.window_start = 22;
        topic.window_end = 6;
        topic.interval_minutes = 60;
        topic
    }

    // 2026-09-03 is a Thursday.
    fn local(y: i64, m: u32, d: u32, h: u32, min: u32) -> SystemTime {
        Day::from_ymd(y, m, d).expect("valid date").at(h * 60 + min)
    }

    #[test]
    fn continues_the_cadence_inside_the_window() {
        let now = local(2026, 9, 3, 10, 5);
        assert_eq!(
            next_run(&topic(), now, Some(local(2026, 9, 3, 10, 0)), 5),
            local(2026, 9, 3, 11, 0)
        );
        // A first run happens right away.
        assert_eq!(next_run(&topic(), now, None, 0), now);
    }

    #[test]
    fn waits_for_the_window_and_skips_the_weekend() {
        // Late Thursday evening: the next slot is Friday 06:00.
        assert_eq!(
            next_run(
                &topic(),
                local(2026, 9, 3, 23, 30),
                Some(local(2026, 9, 3, 23, 30)),
                1
            ),
            local(2026, 9, 4, 6, 0)
        );
        // Friday night rolls to Monday.
        assert_eq!(
            next_run(
                &topic(),
                local(2026, 9, 4, 23, 30),
                Some(local(2026, 9, 4, 23, 30)),
                1
            ),
            local(2026, 9, 7, 6, 0)
        );
        // Before the window opens.
        assert_eq!(
            next_run(&topic(), local(2026, 9, 3, 4, 0), None, 0),
            local(2026, 9, 3, 6, 0)
        );
    }

    #[test]
    fn supports_overnight_windows_and_assigns_after_midnight_to_start_day() {
        let overnight = overnight_topic();
        // Thursday's window starts at 22:00.
        assert_eq!(
            next_run(
                &overnight,
                local(2026, 9, 3, 21, 0),
                Some(local(2026, 9, 3, 21, 0)),
                1
            ),
            local(2026, 9, 3, 22, 0)
        );
        // Friday 02:00 still belongs to Thursday's allowed window.
        assert_eq!(
            next_run(
                &overnight,
                local(2026, 9, 4, 2, 0),
                Some(local(2026, 9, 4, 1, 0)),
                1
            ),
            local(2026, 9, 4, 2, 0)
        );
        // The daytime gap resumes at Friday 22:00.
        assert_eq!(
            next_run(
                &overnight,
                local(2026, 9, 4, 7, 0),
                Some(local(2026, 9, 4, 5, 0)),
                1
            ),
            local(2026, 9, 4, 22, 0)
        );
        // Saturday morning is still Friday's window; after it closes, skip to Monday.
        assert_eq!(
            next_run(
                &overnight,
                local(2026, 9, 5, 7, 0),
                Some(local(2026, 9, 5, 5, 0)),
                1
            ),
            local(2026, 9, 7, 22, 0)
        );
        // A cap reached after midnight waits for that day's next start, not the following day.
        let mut capped = overnight;
        capped.daily_run_cap = 1;
        assert_eq!(
            next_run(
                &capped,
                local(2026, 9, 4, 2, 0),
                Some(local(2026, 9, 4, 1, 0)),
                1
            ),
            local(2026, 9, 4, 22, 0)
        );
    }

    #[test]
    fn backs_off_after_failures_and_respects_the_daily_cap() {
        let mut failing = topic();
        failing.consecutive_failures = 1;
        let at = local(2026, 9, 3, 10, 0);
        assert_eq!(
            next_run(&failing, at, Some(at), 1),
            local(2026, 9, 3, 10, 15)
        );
        failing.consecutive_failures = 3;
        assert_eq!(
            next_run(&failing, at, Some(at), 1),
            local(2026, 9, 3, 11, 0)
        );

        assert_eq!(
            next_run(&topic(), at, Some(at), 24),
            local(2026, 9, 4, 6, 0)
        );
    }

    #[test]
    fn admission_delay_matches_failure_backoff() {
        assert_eq!(effective_run_delay_minutes(120, 0, 15), 120);
        assert_eq!(effective_run_delay_minutes(120, 1, 15), 15);
        assert_eq!(effective_run_delay_minutes(120, 3, 15), 60);
        assert_eq!(effective_run_delay_minutes(60, 1, 120), 120);
        // A daily topic keeps its start time, so only the floor spaces manual runs.
        assert_eq!(effective_run_delay_minutes(1440, 0, 15), 15);
        assert_eq!(effective_run_delay_minutes(1440, 2, 15), 30);
    }

    fn daily_topic() -> Topic {
        let mut topic = topic();
        topic.interval_minutes = 1440;
        topic.window_start = 4;
        topic.window_start_minute = 30;
        topic.weekdays = vec![1, 2, 3, 4, 5, 6, 7];
        topic.daily_run_cap = 3;
        topic
    }

    #[test]
    fn daily_topics_keep_their_start_minute() {
        let daily = daily_topic();
        // A run that started late does not move tomorrow's slot.
        assert_eq!(
            next_run(
                &daily,
                local(2026, 9, 3, 4, 41),
                Some(local(2026, 9, 3, 4, 31)),
                1
            ),
            local(2026, 9, 4, 4, 30)
        );
        // Manual runs before and after the start leave the daily slot in place.
        assert_eq!(
            next_run(
                &daily,
                local(2026, 9, 3, 2, 5),
                Some(local(2026, 9, 3, 2, 0)),
                1
            ),
            local(2026, 9, 3, 4, 30)
        );
        assert_eq!(
            next_run(
                &daily,
                local(2026, 9, 3, 15, 1),
                Some(local(2026, 9, 3, 15, 0)),
                2
            ),
            local(2026, 9, 4, 4, 30)
        );
        // After downtime the missed day runs as soon as the window allows.
        assert_eq!(
            next_run(
                &daily,
                local(2026, 9, 5, 9, 0),
                Some(local(2026, 9, 3, 4, 30)),
                0
            ),
            local(2026, 9, 5, 9, 0)
        );
        // Before the start minute a new topic waits for it.
        assert_eq!(
            next_run(&daily, local(2026, 9, 3, 4, 10), None, 0),
            local(2026, 9, 3, 4, 30)
        );
    }

    #[test]
    fn daily_topics_retry_failures_and_respect_weekdays() {
        let mut failing = daily_topic();
        failing.consecutive_failures = 1;
        let at = local(2026, 9, 3, 4, 30);
        assert_eq!(
            next_run(&failing, at, Some(at), 1),
            local(2026, 9, 3, 4, 45)
        );
        failing.consecutive_failures = 3;
        assert_eq!(
            next_run(
                &failing,
                local(2026, 9, 3, 5, 50),
                Some(local(2026, 9, 3, 5, 45)),
                3
            ),
            local(2026, 9, 4, 4, 30)
        );
        let mut weekdays = daily_topic();
        weekdays.weekdays = vec![1, 2, 3, 4, 5];
        // Friday's run is followed by Monday's.
        assert_eq!(
            next_run(
                &weekdays,
                local(2026, 9, 4, 4, 35),
                Some(local(2026, 9, 4, 4, 30)),
                1
            ),
            local(2026, 9, 7, 4, 30)
        );
        // A narrow window closes at its end hour.
        let mut narrow = daily_topic();
        narrow.window_end = 5;
        assert_eq!(
            next_run(&narrow, local(2026, 9, 3, 5, 10), None, 0),
            local(2026, 9, 4, 4, 30)
        );
    }

    #[test]
    fn start_minutes_apply_to_regular_and_overnight_windows() {
        let mut regular = topic();
        regular.window_start_minute = 15;
        assert_eq!(
            next_run(&regular, local(2026, 9, 3, 6, 5), None, 0),
            local(2026, 9, 3, 6, 15)
        );
        let mut overnight = overnight_topic();
        overnight.window_start_minute = 30;
        assert_eq!(
            next_run(&overnight, local(2026, 9, 3, 22, 10), None, 0),
            local(2026, 9, 3, 22, 30)
        );
        assert_eq!(
            next_run(&overnight, local(2026, 9, 4, 2, 0), None, 0),
            local(2026, 9, 4, 2, 0)
        );
    }
}
