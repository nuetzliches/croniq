//! Schedules (trigger definitions) CRUD endpoints.
//!
//! DSL-defined triggers are synthesized from `state.dsl_jobs` with a synthetic
//! ID (`dsl:{job_key}`) and the `managed_by: "dsl"` marker. Mutating these is
//! refused since the Croniqfile owns them.

use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{Query, State},
    http::StatusCode,
};
use chrono::Utc;
use croniq_auth::CallerContext;
use croniq_auth::context::Scope;
use croniq_scheduler::input::unset_if_empty;
use croniq_store::models::TriggerDefinition;
use serde::Deserialize;
use uuid::Uuid;

use super::ServerState;
use crate::api::auth_middleware::require_scope;
use crate::api::calendars::{ValidationError, bad_input};
use crate::api::jobs::is_dsl_managed;
use crate::loader::{ResolvedCalendars, synth_trigger_def_from_dsl};

/// Shorthand for the structured error shape shared with the calendars API,
/// so validation messages (e.g. an unknown calendar name) reach the UI.
fn verr(
    status: StatusCode,
    error: &'static str,
    message: String,
) -> (StatusCode, Json<ValidationError>) {
    (status, Json(ValidationError { error, message }))
}

/// Write-time guard for schedule create/update (issue #393): a non-empty
/// calendar name that is neither a DSL nor a store calendar is rejected with
/// 400 so a typo surfaces immediately instead of as a silently paused job.
/// Known-but-broken calendars (compile errors) are accepted — they fail
/// closed at attach time, matching DSL semantics where the file still loads.
fn check_calendar_known(
    calendar: Option<&str>,
    resolved: &ResolvedCalendars,
) -> Result<(), (StatusCode, Json<ValidationError>)> {
    let Some(name) = calendar else { return Ok(()) };
    if name.is_empty()
        || resolved.calendars.contains_key(name)
        || resolved.errors.contains_key(name)
    {
        return Ok(());
    }
    Err(verr(
        StatusCode::BAD_REQUEST,
        "unknown_calendar",
        format!("calendar '{name}' is not defined"),
    ))
}

/// Reject a `timezone` that is not an IANA zone name (issue #426).
///
/// The loader already fails such a trigger closed (it loads paused with a
/// `config_error`), but a row that can never run should not be accepted in the
/// first place — the caller learns about the typo at the request that made it
/// rather than from a paused job hours later. An empty string means "unset",
/// matching `check_calendar_known`.
fn check_timezone_valid(timezone: Option<&str>) -> Result<(), (StatusCode, Json<ValidationError>)> {
    croniq_scheduler::input::check_timezone(timezone).map_err(bad_input)
}

/// Reject a `cron_expression` or `window` the loader cannot build (review
/// 2026-10-24, P-6).
///
/// The loader fails such a row closed rather than refusing it:
/// `trigger_from_definition` answers `None` for an unparseable expression, so
/// `sync_job` sent `RemoveJob` and a `201` left the job silently out of the
/// scheduler, with no `config_fault` to say why. A typo in `window` was worse,
/// because it parsed as "no window" and the job fired around the clock. Both
/// are refused here with the same checks the MCP tools run.
fn check_schedule_fields(
    cron_expression: Option<&str>,
    window: Option<&str>,
) -> Result<(), (StatusCode, Json<ValidationError>)> {
    croniq_scheduler::input::check_schedule(cron_expression).map_err(bad_input)?;
    croniq_scheduler::input::check_window(window).map_err(bad_input)
}

#[derive(Deserialize, Default)]
pub struct ListQuery {
    pub job_key: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateTriggerRequest {
    pub job_key: String,
    pub cron_expression: Option<String>,
    pub timezone: Option<String>,
    pub calendar: Option<String>,
    pub window: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// `GET /v1/schedules`
pub async fn handle_list(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<TriggerDefinition>>, StatusCode> {
    require_scope(&ctx, Scope::SCHEDULES_READ)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut triggers = store
        .list_triggers(q.job_key.as_deref())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if let Some(dsl) = state.dsl_jobs.as_ref() {
        let guard = dsl.read().await;
        let now = Utc::now();
        for cfg in guard.iter() {
            if let Some(ref filter) = q.job_key
                && cfg.key != *filter
            {
                continue;
            }
            // DSL is authoritative for its job_key — don't emit a stored row
            // and a DSL row for the same job.
            triggers.retain(|t| t.job_key != cfg.key);
            triggers.push(synth_trigger_def_from_dsl(cfg, now));
        }
    }

    Ok(Json(triggers))
}

/// `GET /v1/schedules/{trigger_id}`
pub async fn handle_get(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(trigger_id): axum::extract::Path<String>,
) -> Result<Json<TriggerDefinition>, StatusCode> {
    require_scope(&ctx, Scope::SCHEDULES_READ)?;
    if let Some(job_key) = trigger_id.strip_prefix("dsl:")
        && let Some(dsl) = state.dsl_jobs.as_ref()
    {
        let guard = dsl.read().await;
        if let Some(cfg) = guard.iter().find(|j| j.key == job_key) {
            return Ok(Json(synth_trigger_def_from_dsl(cfg, Utc::now())));
        }
        return Err(StatusCode::NOT_FOUND);
    }

    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    store
        .get_trigger(&trigger_id)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

/// `POST /v1/schedules`
pub async fn handle_create(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    Json(req): Json<CreateTriggerRequest>,
) -> Result<(StatusCode, Json<TriggerDefinition>), (StatusCode, Json<ValidationError>)> {
    require_scope(&ctx, Scope::SCHEDULES_WRITE).map_err(|s| {
        verr(
            s,
            "forbidden",
            format!("missing scope: {}", Scope::SCHEDULES_WRITE),
        )
    })?;
    let store = state.store.as_ref().ok_or_else(|| {
        verr(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_store",
            "store unavailable".into(),
        )
    })?;

    // A schedule is how a key reaches the scheduler, the logs and the runners
    // (security review 2026-12-15, see `check_job_key`).
    croniq_scheduler::input::check_job_key(&req.job_key).map_err(bad_input)?;

    // Refuse to shadow a DSL trigger — the Croniqfile owns scheduling for this job.
    if let Some(dsl) = state.dsl_jobs.as_ref()
        && dsl.read().await.iter().any(|j| j.key == req.job_key)
    {
        return Err(verr(
            StatusCode::CONFLICT,
            "dsl_managed",
            format!("job '{}' is scheduled by the Croniqfile", req.job_key),
        ));
    }

    check_schedule_fields(req.cron_expression.as_deref(), req.window.as_deref())?;
    let resolved = state.resolved_calendars().await;
    check_calendar_known(req.calendar.as_deref(), &resolved)?;
    check_timezone_valid(req.timezone.as_deref())?;

    let now = Utc::now();
    let trigger = TriggerDefinition {
        trigger_id: Uuid::new_v4().to_string(),
        job_key: req.job_key,
        cron_expression: req.cron_expression,
        // The checks above pass `""` as unset; store it as such (review
        // 2026-12-15), as the update handler does.
        timezone: unset_if_empty(req.timezone),
        calendar: unset_if_empty(req.calendar),
        window: unset_if_empty(req.window),
        not_before: None,
        not_after: None,
        enabled: req.enabled,
        managed_by: "api".into(),
        created_at: now,
        updated_at: now,
    };
    store.create_trigger(&trigger).map_err(|_| {
        verr(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            "failed to persist schedule".into(),
        )
    })?;

    // Push to live scheduler through the one function that owns that. The
    // calendar gate is resolved and attached there (issue #393); an
    // unresolvable reference fails closed (paused trigger + config_error fault)
    // under `strict_calendars`.
    //
    // This used to build the config here with `job_config_from_definition(…,
    // None)`, which meant creating a schedule handed the scheduler a job with
    // the default 5m timeout and 3 retries instead of the job's own — and did
    // it for a job that may be deactivated, since nothing here read
    // `is_active` (issue #711).
    crate::api::job_sync::sync_job_with(
        &state,
        &trigger.job_key,
        crate::api::job_sync::Known {
            edited: Some(&trigger),
            // Compiled above to validate the reference; nothing has touched a
            // calendar since (issue #731).
            calendars: Some(&resolved),
        },
    )
    .await;

    Ok((StatusCode::CREATED, Json(trigger)))
}

#[derive(Deserialize)]
pub struct UpdateTriggerRequest {
    /// Optional — omitted fields are left untouched. Note: only the
    /// editable fields are exposed; `job_key`, `created_at`, and
    /// `managed_by` cannot be changed via update.
    pub cron_expression: Option<String>,
    pub timezone: Option<String>,
    pub enabled: Option<bool>,
    /// Optional calendar **name** that gates execution. Empty string
    /// clears the gate (same convention as `timezone`).
    pub calendar: Option<String>,
    /// Daily window like `"02:00..06:00"`. Empty string clears it, same
    /// convention as `timezone` and `calendar`.
    ///
    /// `CreateTriggerRequest` has always had this; update did not, so an
    /// operator could set a window when creating a schedule and never change
    /// it again. The field was accepted and dropped rather than refused,
    /// which is why the dashboard reported success on an edit that did
    /// nothing (issue #657).
    pub window: Option<String>,
}

/// `PUT /v1/schedules/{trigger_id}`
///
/// Update an API-managed schedule's cron expression, timezone, or
/// enabled flag. DSL-managed schedules (any with the `dsl:` prefix or
/// `managed_by != "api"`) return 409 — those are owned by the
/// Croniqfile and must be edited there. Unknown trigger ids return
/// 404. Omitted body fields preserve their current value so callers
/// can patch a single field without re-sending the whole record.
pub async fn handle_update(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(trigger_id): axum::extract::Path<String>,
    Json(req): Json<UpdateTriggerRequest>,
) -> Result<Json<TriggerDefinition>, (StatusCode, Json<ValidationError>)> {
    require_scope(&ctx, Scope::SCHEDULES_WRITE).map_err(|s| {
        verr(
            s,
            "forbidden",
            format!("missing scope: {}", Scope::SCHEDULES_WRITE),
        )
    })?;
    if trigger_id.starts_with("dsl:") {
        return Err(verr(
            StatusCode::CONFLICT,
            "dsl_managed",
            "DSL-managed schedules are owned by the Croniqfile".into(),
        ));
    }
    let store = state.store.as_ref().ok_or_else(|| {
        verr(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_store",
            "store unavailable".into(),
        )
    })?;

    let not_found = || {
        verr(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no schedule with id '{trigger_id}'"),
        )
    };
    let mut existing = store
        .get_trigger(&trigger_id)
        .map_err(|_| {
            verr(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                "failed to load schedule".into(),
            )
        })?
        .ok_or_else(not_found)?;

    // DSL-managed rows are filtered by the `dsl:` trigger_id prefix
    // above; we additionally guard against a stored row whose
    // `managed_by` says `dsl` (defensive, not expected). Every other
    // origin (`api`, `runner`, future operator imports) is editable.
    //
    // And against an API row whose *job* the Croniqfile has since taken over
    // (review 2026-10-24, P-2). `POST` refuses a DSL key, but only at create
    // time: add the job to the file later and the old row stays. Editing it
    // pushed an `AddJob` that replaced the Croniqfile's trigger in the running
    // scheduler, so the API overrode a resource the file declares.
    if existing.managed_by == "dsl" || is_dsl_managed(&state, &existing.job_key).await {
        return Err(verr(
            StatusCode::CONFLICT,
            "dsl_managed",
            "DSL-managed schedules are owned by the Croniqfile".into(),
        ));
    }

    // Only the fields this request sends: a row written before the check
    // existed must still be editable (to disable it, say) without first
    // having its old expression fixed.
    check_schedule_fields(req.cron_expression.as_deref(), req.window.as_deref())?;
    if let Some(cron) = req.cron_expression {
        existing.cron_expression = Some(cron);
    }
    if let Some(tz) = req.timezone {
        // Empty string clears the override — same convention as create.
        existing.timezone = if tz.is_empty() { None } else { Some(tz) };
    }
    if let Some(cal) = req.calendar {
        // Same convention: empty string clears the calendar gate.
        existing.calendar = if cal.is_empty() { None } else { Some(cal) };
    }
    if let Some(window) = req.window {
        // And again for the daily window.
        existing.window = if window.is_empty() {
            None
        } else {
            Some(window)
        };
    }
    if let Some(enabled) = req.enabled {
        existing.enabled = enabled;
    }

    let resolved = state.resolved_calendars().await;
    check_calendar_known(existing.calendar.as_deref(), &resolved)?;
    check_timezone_valid(existing.timezone.as_deref())?;

    let now = Utc::now();
    existing.updated_at = now;

    let updated = store.update_trigger(&existing).map_err(|_| {
        verr(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            "failed to persist schedule".into(),
        )
    })?;
    if !updated {
        // Row vanished between get and update (race) — surface as 404
        // rather than success so the caller knows the write didn't land.
        return Err(not_found());
    }

    // Push the new trigger to the live scheduler, through the one function
    // that owns that (issue #653). It re-reads the job's rows and derives the
    // command, which replaces the hand-rolled RemoveJob+AddJob that used to
    // live here — and fixes the same `job_config_from_definition(…, None)`
    // #653 found elsewhere: editing a schedule reset the job's `timeout` and
    // `max_retries` to the system defaults in the scheduler, because the
    // rebuilt config was never given the job's own row to read them from.
    crate::api::job_sync::sync_job_with(
        &state,
        &existing.job_key,
        crate::api::job_sync::Known {
            // The row this request edited. Without it the sync looks the job's
            // triggers up and takes the oldest enabled one, so editing the
            // newer of two schedules pushed the older one's expression — the
            // #713 shape, on the one endpoint whose example it was, left
            // unconverted when the others were fixed.
            edited: Some(&existing),
            // Compiled above to validate the reference (issue #731).
            calendars: Some(&resolved),
        },
    )
    .await;
    if !existing.enabled {
        // A disabled schedule can't be faulted — it isn't running at all.
        state.set_config_fault(&existing.job_key, None);
    }

    Ok(Json(existing))
}

/// `DELETE /v1/schedules/{trigger_id}`
pub async fn handle_delete(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(trigger_id): axum::extract::Path<String>,
) -> StatusCode {
    if let Err(s) = require_scope(&ctx, Scope::SCHEDULES_WRITE) {
        return s;
    }
    // DSL triggers carry a synthetic prefix — refuse to delete them.
    if trigger_id.starts_with("dsl:") {
        return StatusCode::CONFLICT;
    }

    let Some(store) = state.store.as_ref() else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    // Look up the job_key before deleting so the live scheduler can be told
    // to drop the trigger — otherwise a deleted schedule keeps firing until
    // the next restart/reload (found while fixing #393).
    let job_key = store
        .get_trigger(&trigger_id)
        .ok()
        .flatten()
        .map(|t| t.job_key);
    // A leftover API row for a job the Croniqfile now declares (P-2): deleting
    // it sent `RemoveJob` for that key, and the file's job stopped firing until
    // the next reload. The row is the API's, but the key is not.
    if let Some(ref key) = job_key
        && is_dsl_managed(&state, key).await
    {
        return StatusCode::CONFLICT;
    }
    match store.delete_trigger(&trigger_id) {
        Ok(_) => {
            if let Some(job_key) = job_key {
                if let Some(ref tx) = state.scheduler_tx {
                    let _ = tx.send(crate::scheduler::SchedulerCommand::RemoveJob {
                        job_key: job_key.clone(),
                    });
                }
                state.set_config_fault(&job_key, None);
            }
            StatusCode::NO_CONTENT
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ServerState, server_router};
    use crate::store::{DynStore, sqlite_store};
    use axum::body::Body;
    use axum::http::Request;
    use croniq_config::compile::JobConfig;
    use croniq_runner::AppState;
    use croniq_store::sqlite::SqliteStore;
    use http_body_util::BodyExt;
    use tokio::sync::{RwLock, mpsc};
    use tower::util::ServiceExt;

    fn make_store() -> DynStore {
        sqlite_store(SqliteStore::in_memory().unwrap())
    }

    fn dsl_job(key: &str) -> JobConfig {
        crate::loader::load_str(&format!("job {key} {{ every 5 minutes }}"))
            .unwrap()
            .runtime
            .jobs
            .pop()
            .unwrap()
    }

    fn make_state(dsl: Vec<JobConfig>, store: DynStore) -> Arc<ServerState> {
        let runner = AppState::new();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut state =
            ServerState::with_auth(runner, tx, Some(crate::api::test_auth::jwt()), Some(store));
        {
            let s = Arc::get_mut(&mut state).unwrap();
            s.dsl_jobs = Some(Arc::new(RwLock::new(dsl)));
        }
        state
    }

    async fn body_json(app: axum::Router, method: &str, uri: &str) -> (u16, serde_json::Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .header("authorization", crate::api::test_auth::admin_bearer())
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    async fn status_of(app: axum::Router, method: &str, uri: &str) -> u16 {
        app.oneshot(
            Request::builder()
                .header("authorization", crate::api::test_auth::admin_bearer())
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
        .as_u16()
    }

    #[tokio::test]
    async fn list_schedules_unions_dsl_with_store() {
        let store = make_store();
        store
            .create_trigger(&TriggerDefinition {
                trigger_id: Uuid::new_v4().to_string(),
                job_key: "api:job".into(),
                cron_expression: Some("30s".into()),
                timezone: None,
                calendar: None,
                window: None,
                not_before: None,
                not_after: None,
                enabled: true,
                managed_by: "api".into(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .unwrap();

        let state = make_state(vec![dsl_job("dsl:only")], store);
        let (status, body) = body_json(server_router(state), "GET", "/v1/schedules").await;

        assert_eq!(status, 200);
        let arr = body.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        let dsl_row = arr
            .iter()
            .find(|t| t["job_key"] == "dsl:only")
            .expect("dsl row");
        assert_eq!(dsl_row["managed_by"], "dsl");
        assert_eq!(dsl_row["trigger_id"], "dsl:dsl:only");
    }

    #[tokio::test]
    async fn get_dsl_schedule_by_synthetic_id() {
        let state = make_state(vec![dsl_job("dsl:one")], make_store());
        let (status, body) =
            body_json(server_router(state), "GET", "/v1/schedules/dsl:dsl:one").await;
        assert_eq!(status, 200);
        assert_eq!(body["managed_by"], "dsl");
        assert_eq!(body["job_key"], "dsl:one");
    }

    #[tokio::test]
    async fn delete_dsl_schedule_returns_409() {
        let state = make_state(vec![dsl_job("dsl:one")], make_store());
        let status = status_of(server_router(state), "DELETE", "/v1/schedules/dsl:dsl:one").await;
        assert_eq!(status, 409);
    }

    async fn put_json(
        app: axum::Router,
        uri: &str,
        body: serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .header("authorization", crate::api::test_auth::admin_bearer())
                    .method("PUT")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    fn seed_api_trigger(store: &DynStore, job_key: &str, cron: &str) -> String {
        let id = Uuid::new_v4().to_string();
        let now = Utc::now() - chrono::Duration::seconds(60);
        store
            .create_trigger(&TriggerDefinition {
                trigger_id: id.clone(),
                job_key: job_key.into(),
                cron_expression: Some(cron.into()),
                timezone: None,
                calendar: None,
                window: None,
                not_before: None,
                not_after: None,
                enabled: true,
                managed_by: "api".into(),
                created_at: now,
                updated_at: now,
            })
            .unwrap();
        id
    }

    #[tokio::test]
    async fn update_api_schedule_changes_cron_and_timezone() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "30s");
        let state = make_state(vec![], store.clone());
        let (status, body) = put_json(
            server_router(state),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({
                "cron_expression": "1m",
                "timezone": "Europe/Vienna",
            }),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["cron_expression"], "1m");
        assert_eq!(body["timezone"], "Europe/Vienna");
        // Persisted — re-read through the store, not the response.
        let row = store.get_trigger(&id).unwrap().unwrap();
        assert_eq!(row.cron_expression.as_deref(), Some("1m"));
        assert_eq!(row.timezone.as_deref(), Some("Europe/Vienna"));
        assert_eq!(row.job_key, "api:job");
        assert!(row.updated_at > row.created_at);
    }

    #[tokio::test]
    async fn update_dsl_schedule_returns_409() {
        let state = make_state(vec![dsl_job("dsl:one")], make_store());
        let (status, _) = put_json(
            server_router(state),
            "/v1/schedules/dsl:dsl:one",
            serde_json::json!({ "cron_expression": "1m" }),
        )
        .await;
        assert_eq!(status, 409);
    }

    #[tokio::test]
    async fn update_unknown_trigger_returns_404() {
        let state = make_state(vec![], make_store());
        let (status, _) = put_json(
            server_router(state),
            "/v1/schedules/00000000-0000-0000-0000-000000000000",
            serde_json::json!({ "cron_expression": "1m" }),
        )
        .await;
        assert_eq!(status, 404);
    }

    #[tokio::test]
    async fn update_toggles_enabled_and_preserves_unset_fields() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "30s");
        let state = make_state(vec![], store.clone());
        let (status, body) = put_json(
            server_router(state),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "enabled": false }),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["enabled"], false);
        // Cron untouched because the body omitted it.
        assert_eq!(body["cron_expression"], "30s");
    }

    // ─── Calendar gate attachment (#393) ────────────────────────────────────

    use crate::scheduler::SchedulerCommand;

    /// Like `make_state`, but wires a live scheduler channel so tests can
    /// assert on the `AddJob`/`RemoveJob` the handlers push. The existing
    /// `make_state` leaves `scheduler_tx = None`, so the push path is skipped.
    fn make_state_sched(
        dsl: Vec<JobConfig>,
        store: DynStore,
    ) -> (Arc<ServerState>, mpsc::UnboundedReceiver<SchedulerCommand>) {
        let runner = AppState::new();
        let (comp_tx, _comp_rx) = mpsc::unbounded_channel();
        let (sched_tx, sched_rx) = mpsc::unbounded_channel();
        let mut state = ServerState::with_auth(
            runner,
            comp_tx,
            Some(crate::api::test_auth::jwt()),
            Some(store),
        );
        {
            let s = Arc::get_mut(&mut state).unwrap();
            s.dsl_jobs = Some(Arc::new(RwLock::new(dsl)));
            s.scheduler_tx = Some(sched_tx);
        }
        (state, sched_rx)
    }

    /// Seed a store-managed (API) calendar. `rules` is Croniqfile calendar-body
    /// DSL, one directive per line.
    fn seed_calendar(store: &DynStore, name: &str, rules: &str) {
        let now = Utc::now();
        store
            .create_calendar(&croniq_store::models::CalendarDefinition {
                calendar_id: Uuid::new_v4().to_string(),
                name: name.into(),
                timezone: None,
                rules: rules.into(),
                managed_by: "api".into(),
                created_at: now,
                updated_at: now,
            })
            .unwrap();
    }

    async fn post_json(
        app: axum::Router,
        uri: &str,
        body: serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .header("authorization", crate::api::test_auth::admin_bearer())
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    /// A job may hold more than one trigger, and the sync's fallback lookup
    /// takes the *oldest* enabled one. So editing the newer of two schedules
    /// pushed the older one's expression: the API answered with the new
    /// schedule while the scheduler ran the old one, and the next edit flipped
    /// it back.
    ///
    /// That is issue #713, which was fixed everywhere except here — on the one
    /// endpoint whose example it was. `handle_create` was converted to name the
    /// row it wrote; this handler was left calling the lookup.
    #[tokio::test]
    async fn editing_a_schedule_pushes_that_schedule_not_the_oldest() {
        let store = make_store();
        // Older first, so the fallback lookup would find this one.
        seed_api_trigger(&store, "etl:nightly", "1h");
        let newer = seed_api_trigger(&store, "etl:nightly", "30m");
        let (state, mut sched_rx) = make_state_sched(vec![], Arc::clone(&store));

        let (status, _) = put_json(
            server_router(state),
            &format!("/v1/schedules/{newer}"),
            serde_json::json!({ "cron_expression": "10m" }),
        )
        .await;
        assert_eq!(status, 200);

        match sched_rx.try_recv().expect("nothing reached the scheduler") {
            SchedulerCommand::AddJob { job, .. } => assert_eq!(
                job.schedule_summary, "10m",
                "the scheduler must run the schedule the request edited"
            ),
            other => panic!("expected AddJob, got {other:?}"),
        }
    }

    /// Review 2026-12-15, finding 5's sibling: `POST /v1/schedules` treated
    /// an empty `timezone`, `calendar` or `window` as unset in its checks and
    /// stored `""` — a zone the loader cannot parse and a calendar it cannot
    /// find, either of which paused the job.
    #[tokio::test]
    async fn create_schedule_with_empty_optional_fields_stores_none() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_sched(vec![], Arc::clone(&store));

        let (status, body) = post_json(
            server_router(state),
            "/v1/schedules",
            serde_json::json!({
                "job_key": "api:blank",
                "cron_expression": "1m",
                "timezone": "",
                "calendar": "",
                "window": "",
            }),
        )
        .await;
        assert_eq!(status, 201, "{body}");
        let stored = &store.list_triggers(Some("api:blank")).unwrap()[0];
        assert_eq!(stored.timezone, None);
        assert_eq!(stored.calendar, None);
        assert_eq!(stored.window, None);
        match sched_rx.try_recv().expect("AddJob pushed") {
            SchedulerCommand::AddJob { trigger, .. } => assert_eq!(
                trigger.state,
                croniq_scheduler::trigger::TriggerState::Armed
            ),
            other => panic!("expected AddJob, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn create_schedule_with_store_calendar_attaches_gate() {
        let store = make_store();
        seed_calendar(&store, "biz", "include weekly weekday");
        let (state, mut sched_rx) = make_state_sched(vec![], store);

        let (status, _) = post_json(
            server_router(state),
            "/v1/schedules",
            serde_json::json!({
                "job_key": "api:gated",
                "cron_expression": "1m",
                "calendar": "biz",
            }),
        )
        .await;
        assert_eq!(status, 201);

        let cmd = sched_rx.try_recv().expect("AddJob pushed");
        match cmd {
            SchedulerCommand::AddJob { trigger, .. } => {
                assert!(
                    trigger.calendar.is_some(),
                    "store calendar must be compiled and attached"
                );
                assert_eq!(
                    trigger.state,
                    croniq_scheduler::trigger::TriggerState::Armed
                );
            }
            other => panic!("expected AddJob, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn create_schedule_with_unknown_calendar_returns_400() {
        let store = make_store();
        let (state, _rx) = make_state_sched(vec![], store);

        let (status, body) = post_json(
            server_router(state),
            "/v1/schedules",
            serde_json::json!({
                "job_key": "api:typo",
                "cron_expression": "1m",
                "calendar": "does-not-exist",
            }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "unknown_calendar");
    }

    #[tokio::test]
    async fn update_schedule_to_unknown_calendar_returns_400() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        let (state, _rx) = make_state_sched(vec![], store);

        let (status, _) = put_json(
            server_router(state),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "calendar": "nope" }),
        )
        .await;
        assert_eq!(status, 400);
    }

    /// `window` was in `CreateTriggerRequest` and not in the update one, so it
    /// could be set once and never changed. serde dropped the field silently
    /// rather than refusing it, which is why the dashboard reported success on
    /// an edit that did nothing (issue #657).
    #[tokio::test]
    async fn update_schedule_sets_the_window() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        let state = make_state(vec![], Arc::clone(&store));

        let (status, _) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "window": "02:00..06:00" }),
        )
        .await;

        assert_eq!(status, 200);
        assert_eq!(
            store.get_trigger(&id).unwrap().unwrap().window.as_deref(),
            Some("02:00..06:00"),
        );
    }

    /// The clear convention, which the three optional string fields share: an
    /// empty string clears, an omitted field leaves the value alone. `null`
    /// deserialises to `None` and so means "leave alone" — that is what the
    /// dashboard was sending when an operator emptied a field, so clearing a
    /// timezone or a calendar through the UI was a no-op that reported success.
    #[tokio::test]
    async fn an_empty_string_clears_and_an_absent_field_does_not() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        seed_calendar(&store, "biz", "include weekly weekday");
        let state = make_state(vec![], Arc::clone(&store));

        // Set all three.
        let (status, _) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({
                "timezone": "Europe/Vienna",
                "calendar": "biz",
                "window": "02:00..06:00",
            }),
        )
        .await;
        assert_eq!(status, 200);

        // An unrelated edit leaves them alone.
        let (status, _) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "cron_expression": "5m" }),
        )
        .await;
        assert_eq!(status, 200);
        let kept = store.get_trigger(&id).unwrap().unwrap();
        assert_eq!(kept.timezone.as_deref(), Some("Europe/Vienna"));
        assert_eq!(kept.calendar.as_deref(), Some("biz"));
        assert_eq!(kept.window.as_deref(), Some("02:00..06:00"));

        // Empty strings clear them.
        let (status, _) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "timezone": "", "calendar": "", "window": "" }),
        )
        .await;
        assert_eq!(status, 200);
        let cleared = store.get_trigger(&id).unwrap().unwrap();
        assert_eq!(cleared.timezone, None);
        assert_eq!(cleared.calendar, None);
        assert_eq!(cleared.window, None);
    }

    /// Editing a schedule rebuilt the job's scheduler config from the trigger
    /// row alone, so the job's own `timeout` and `max_retries` were replaced by
    /// the system defaults in the running scheduler — the same
    /// `job_config_from_definition(…, None)` defect #653 fixed elsewhere.
    #[tokio::test]
    async fn editing_a_schedule_keeps_the_jobs_own_timeout() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        let now = Utc::now();
        store
            .create_job_definition(&croniq_store::models::JobDefinition {
                job_key: "api:job".into(),
                description: None,
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: now,
                updated_at: now,
                timeout: Some("90s".into()),
                max_retries: Some(7),
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec![],
            })
            .unwrap();
        let (state, mut sched_rx) = make_state_sched(vec![], store);

        let (status, _) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "cron_expression": "5m" }),
        )
        .await;
        assert_eq!(status, 200);

        match sched_rx.try_recv().expect("AddJob") {
            SchedulerCommand::AddJob { job, .. } => {
                assert_eq!(job.timeout.as_deref(), Some("90s"));
                assert_eq!(job.retry.max_attempts, 7);
            }
            other => panic!("expected AddJob, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn update_schedule_calendar_sets_then_clears_fault() {
        // Strict is the default. Point the schedule at a missing calendar via
        // a direct store edit (bypassing the write-time 400 guard), then let
        // an update to a valid calendar heal the recorded fault.
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        seed_calendar(&store, "biz", "include weekly weekday");
        // Simulate a pre-existing fault (e.g. calendar deleted out from under
        // the schedule): record it, then update the schedule onto "biz".
        let (state, mut sched_rx) = make_state_sched(vec![], store);
        state.set_config_fault("api:job", Some("calendar 'gone' is not defined".into()));

        let (status, _) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "calendar": "biz" }),
        )
        .await;
        assert_eq!(status, 200);
        assert!(
            state.config_faults.read().unwrap().get("api:job").is_none(),
            "resolving onto a valid calendar must clear the fault"
        );
        // One AddJob, and its trigger carries the gate.
        //
        // This used to be RemoveJob followed by AddJob. The pair was always
        // redundant — the scheduler stores by `job_key`, so an AddJob replaces
        // in place (`scheduler.rs`: `self.triggers.insert(key, …)`) — and
        // routing through `job_sync::sync_job` leaves the single command that
        // does the work (issue #653).
        match sched_rx.try_recv().expect("AddJob") {
            SchedulerCommand::AddJob { trigger, .. } => assert!(trigger.calendar.is_some()),
            other => panic!("expected AddJob, got {other:?}"),
        }
        assert!(
            sched_rx.try_recv().is_err(),
            "one command per edit, not two"
        );
    }

    #[tokio::test]
    async fn delete_schedule_sends_removejob() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        let (state, mut sched_rx) = make_state_sched(vec![], store);

        let status = status_of(
            server_router(state),
            "DELETE",
            &format!("/v1/schedules/{id}"),
        )
        .await;
        assert_eq!(status, 204);
        match sched_rx.try_recv().expect("RemoveJob pushed") {
            SchedulerCommand::RemoveJob { job_key } => assert_eq!(job_key, "api:job"),
            other => panic!("expected RemoveJob, got {other:?}"),
        }
    }

    /// An unparseable expression was stored with `201`, and the sync then took
    /// the job out of the scheduler without a word (review 2026-10-24, P-6).
    #[tokio::test]
    async fn create_schedule_with_unparseable_cron_returns_400() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_sched(vec![], Arc::clone(&store));

        let (status, body) = post_json(
            server_router(state),
            "/v1/schedules",
            serde_json::json!({ "job_key": "api:typo", "cron_expression": "jeden Tag" }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "invalid_schedule");
        assert!(store.list_triggers(Some("api:typo")).unwrap().is_empty());
        assert!(
            sched_rx.try_recv().is_err(),
            "nothing may reach the scheduler"
        );
    }

    /// Security review 2026-12-15: a schedule is how a job key reaches the
    /// scheduler, the logs and the runners, so the key is checked here too.
    #[tokio::test]
    async fn create_schedule_refuses_an_invalid_job_key() {
        for (label, key) in crate::api::invalid_job_keys() {
            let store = make_store();
            let (state, mut sched_rx) = make_state_sched(vec![], Arc::clone(&store));

            let (status, body) = post_json(
                server_router(state),
                "/v1/schedules",
                serde_json::json!({ "job_key": key, "cron_expression": "5m" }),
            )
            .await;
            assert_eq!(status, 400, "{label}: {body}");
            assert_eq!(body["error"], "invalid_job_key", "{label}: {body}");
            let message = body["message"].as_str().unwrap_or_default();
            assert!(!message.contains('\n'), "{label}: {message:?}");
            assert!(!message.contains('\u{1b}'), "{label}: {message:?}");
            assert!(
                store.list_triggers(None).unwrap().is_empty(),
                "{label}: a trigger was stored"
            );
            assert!(
                sched_rx.try_recv().is_err(),
                "{label}: the scheduler was told"
            );
        }
    }

    /// A `window` typo parsed as "no window", so the job fired around the clock.
    #[tokio::test]
    async fn create_schedule_with_malformed_window_returns_400() {
        let store = make_store();
        let (state, _rx) = make_state_sched(vec![], Arc::clone(&store));

        let (status, body) = post_json(
            server_router(state),
            "/v1/schedules",
            serde_json::json!({
                "job_key": "api:windowed",
                "cron_expression": "5m",
                "window": "02:00-06:00",
            }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "invalid_window");
        assert!(
            store
                .list_triggers(Some("api:windowed"))
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn update_schedule_with_unparseable_cron_returns_400_and_keeps_the_row() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:job", "1m");
        let (state, mut sched_rx) = make_state_sched(vec![], Arc::clone(&store));

        let (status, body) = put_json(
            server_router(state),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "cron_expression": "every day at 25:00" }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "invalid_schedule");
        let row = store.get_trigger(&id).unwrap().unwrap();
        assert_eq!(row.cron_expression.as_deref(), Some("1m"));
        assert!(sched_rx.try_recv().is_err());
    }

    /// A row written before the check existed can still be switched off: only
    /// the fields a request sends are checked.
    #[tokio::test]
    async fn disabling_a_legacy_row_with_a_bad_expression_still_works() {
        let store = make_store();
        let id = seed_api_trigger(&store, "api:legacy", "jeden Tag");
        let (state, _rx) = make_state_sched(vec![], Arc::clone(&store));

        let (status, body) = put_json(
            server_router(state),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "enabled": false }),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["enabled"], false);
    }

    /// `POST` refuses a DSL key only at create time. Once the Croniqfile takes
    /// the job over, the old API row must not be able to replace or remove the
    /// file's trigger in the running scheduler (review 2026-10-24, P-2).
    #[tokio::test]
    async fn api_row_for_a_job_the_croniqfile_now_owns_is_read_only() {
        let store = make_store();
        let id = seed_api_trigger(&store, "dsl:taken", "1m");
        let (state, mut sched_rx) =
            make_state_sched(vec![dsl_job("dsl:taken")], Arc::clone(&store));

        let (status, body) = put_json(
            server_router(Arc::clone(&state)),
            &format!("/v1/schedules/{id}"),
            serde_json::json!({ "cron_expression": "10m" }),
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], "dsl_managed");

        let status = status_of(
            server_router(Arc::clone(&state)),
            "DELETE",
            &format!("/v1/schedules/{id}"),
        )
        .await;
        assert_eq!(status, 409);
        assert!(store.get_trigger(&id).unwrap().is_some());
        assert!(
            sched_rx.try_recv().is_err(),
            "the Croniqfile's trigger must be left alone"
        );
    }

    /// The sync itself also leaves a Croniqfile key alone, for the paths that
    /// reach it without a handler's check (a calendar edit, an MCP tool).
    #[tokio::test]
    async fn sync_job_ignores_a_croniqfile_key() {
        let store = make_store();
        seed_api_trigger(&store, "dsl:taken", "1m");
        let (state, mut sched_rx) =
            make_state_sched(vec![dsl_job("dsl:taken")], Arc::clone(&store));

        crate::api::job_sync::sync_job(&state, "dsl:taken").await;
        assert!(sched_rx.try_recv().is_err());
    }
}
