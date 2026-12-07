//! Workspace view of the catalogue: each provider's standing, pages and last check, recent
//! changes, and switches to pause a provider or hide a model. Values and providers are
//! never edited here; they come only from the providers' pages and the weekly pass.
use crate::{
    auth,
    db::{Db, row},
    error::{ApiJson, AppError, Result},
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, patch},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, time::SystemTime};

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/admin/llm", get(overview))
        .route("/api/admin/llm/vendors/{id}", patch(update_vendor))
        .route(
            "/api/admin/llm/models/{vendor}/{model}",
            patch(update_model),
        )
}

row! {
    #[derive(Serialize)]
    struct VendorStatus {
        id: String,
        name: String,
        region: String,
        homepage: String,
        enabled: bool,
        /// `active`, `candidate` or `offline`.
        state: String,
        /// `seed` or `discovered`.
        origin: String,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        held_since: Option<SystemTime>,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        checked_at: Option<SystemTime>,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        verified_at: Option<SystemTime>,
        error: Option<String>,
        models: i64,
        sources: Value,
    }
}

row! {
    #[derive(Serialize)]
    struct ModelStatus {
        vendor_id: String,
        model_id: String,
        name: String,
        hidden: bool,
        #[serde(default, with = "crate::clock::rfc3339::option")]
        removed_at: Option<SystemTime>,
        #[serde(skip)]
        status: String,
        #[serde(skip)]
        priced: bool,
        #[serde(skip)]
        listed: bool,
        /// Whether the public page shows it: the newest priced version of its line, set once
        /// every model is read.
        shown: bool,
    }
}

row! {
    #[derive(Serialize)]
    struct ChangeRow {
        vendor_id: String,
        model_id: Option<String>,
        kind: String,
        #[serde(with = "crate::clock::rfc3339")]
        detected_at: SystemTime,
    }
}

async fn overview(State(state): State<AppState>, user: auth::User) -> Result<Json<Value>> {
    auth::require_admin(&user)?;
    let vendors: Vec<VendorStatus> = state
        .pool
        .all(
            "SELECT v.id, v.name, v.region, v.homepage, v.enabled, v.state, v.origin,
                    v.held_since, v.checked_at, v.verified_at, v.error,
                    (SELECT COUNT(*) FROM llm_models m WHERE m.vendor_id = v.id AND m.removed_at IS NULL) AS models,
                    COALESCE((SELECT jsonb_agg(jsonb_build_object(
                        'kind', s.kind, 'url', s.url, 'currency', s.currency,
                        'checked_at', s.checked_at, 'changed_at', s.changed_at, 'failures', s.failures, 'error', s.error
                    ) ORDER BY s.sort_weight, s.id) FROM llm_sources s WHERE s.vendor_id = v.id), '[]') AS sources
             FROM llm_vendors v
             ORDER BY CASE v.state WHEN 'active' THEN 0 WHEN 'candidate' THEN 1 ELSE 2 END,
                      v.sort_weight, v.id",
            &[],
        )
        .await?;
    let mut models: Vec<ModelStatus> = state
        .pool
        .all(
            "SELECT m.vendor_id, m.model_id, m.name, m.status, m.hidden, m.removed_at,
                    jsonb_array_length(m.prices) > 0 AS priced,
                    v.enabled AND v.state = 'active' AND NOT m.hidden AND m.removed_at IS NULL AS listed,
                    false AS shown
             FROM llm_models m JOIN llm_vendors v ON v.id = m.vendor_id
             ORDER BY v.sort_weight, m.removed_at IS NOT NULL, m.model_id",
            &[],
        )
        .await?;
    let shown: HashSet<(String, String)> = super::current(&models, |model| {
        (
            model.vendor_id.as_str(),
            model.model_id.as_str(),
            model.status.as_str(),
            model.priced && model.listed,
        )
    })
    .into_iter()
    .map(|(vendor, model)| (vendor.to_owned(), model.to_owned()))
    .collect();
    for model in &mut models {
        model.shown = shown.contains(&(model.vendor_id.clone(), model.model_id.clone()));
    }
    let changes: Vec<ChangeRow> = state
        .pool
        .all(
            "SELECT vendor_id, model_id, kind, detected_at
             FROM llm_changes ORDER BY detected_at DESC, id DESC LIMIT 30",
            &[],
        )
        .await?;
    Ok(Json(
        json!({"vendors": vendors, "models": models, "changes": changes}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VendorPatch {
    enabled: Option<bool>,
}

async fn update_vendor(
    State(state): State<AppState>,
    user: auth::User,
    Path(id): Path<String>,
    ApiJson(patch): ApiJson<VendorPatch>,
) -> Result<Json<Value>> {
    auth::require_admin(&user)?;
    let updated = state
        .pool
        .run(
            "UPDATE llm_vendors SET enabled = COALESCE($2, enabled) WHERE id = $1",
            &[&id, &patch.enabled],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::NotFound("服务商不存在".into()));
    }
    Ok(Json(json!({"id": id})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelPatch {
    hidden: Option<bool>,
}

async fn update_model(
    State(state): State<AppState>,
    user: auth::User,
    Path((vendor, model)): Path<(String, String)>,
    ApiJson(patch): ApiJson<ModelPatch>,
) -> Result<Json<Value>> {
    auth::require_admin(&user)?;
    let updated = state
        .pool
        .run(
            "UPDATE llm_models SET hidden = COALESCE($3, hidden) WHERE vendor_id = $1 AND model_id = $2",
            &[&vendor, &model, &patch.hidden],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::NotFound("模型不存在".into()));
    }
    Ok(Json(json!({"vendor_id": vendor, "model_id": model})))
}
