//! croniq-server binary: the main server process.
//!
//! Usage:
//! ```sh
//! croniq-server --config Croniqfile --listen :4000 --data-dir ./.data
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use croniq_runner::AppState;
use croniq_server::{
    CompletionProcessor, SchedulerLoop, WatchdogLoop,
    api::{ServerState, server_router},
    duration::parse_duration_secs,
    loader::{load_file, restore_queued_executions, restore_trigger_states},
    reload,
    store::{DynStore, sqlite_store},
    telemetry,
};
use croniq_store::sqlite::SqliteStore;
use tokio::sync::mpsc;

/// A pending configuration reload and where it came from.
///
/// Only an explicit request — SIGHUP, or `POST /v1/admin/reload-config` —
/// re-reads the API clients the environment declares. The file watcher is for
/// the Croniqfile alone: it fires on every write, including the partial one a
/// secret manager makes halfway through replacing a key file.
#[derive(Debug, Clone)]
struct ReloadRequest {
    path: std::path::PathBuf,
    reconcile_credentials: bool,
}

#[derive(Parser)]
// `version` picks up CARGO_PKG_VERSION, which the release workflow rewrites
// in-place to the pushed tag — so `--version` reports the same value the
// `GET /version` endpoint and the MCP handshake do (issue #407).
#[command(
    name = "croniq-server",
    version,
    about = "Croniq distributed job scheduler",
    long_about = "Croniq distributed job scheduler.\n\
\n\
Logging is controlled via the RUST_LOG environment variable using the\n\
tracing-subscriber EnvFilter syntax. Examples:\n\
\n\
    RUST_LOG=info                       # default in Docker / docker-compose\n\
    RUST_LOG=debug                      # verbose, includes per-tick logs\n\
    RUST_LOG=info,croniq_scheduler=debug  # mixed: info globally, debug for scheduler\n\
    RUST_LOG=warn                       # production-quiet\n\
\n\
Unset RUST_LOG behaves as `info`."
)]
struct Cli {
    /// Path to the Croniqfile configuration.
    #[arg(short, long, default_value = "Croniqfile")]
    config: PathBuf,

    /// Address and port to listen on.
    #[arg(short, long, default_value = ":4000")]
    listen: String,

    /// Directory for persistent data (SQLite database).
    /// Defaults to `$CRONIQ_DATA_DIR` when set, otherwise `./.data`. The
    /// Docker entrypoint relies on the env-var path for first-run init, so
    /// the server resolves it the same way to keep both ends in sync.
    #[arg(short, long, default_value = "./.data", env = "CRONIQ_DATA_DIR")]
    data_dir: PathBuf,

    /// Address and port for the Prometheus metrics endpoint (e.g. ":9900").
    /// If not set, metrics are not exposed.
    #[arg(long)]
    metrics: Option<String>,

    /// Watch the Croniqfile for changes and hot-reload on modification.
    #[arg(long)]
    watch: bool,

    /// Directory containing the UI static files to serve.
    /// If set, serves files at / and falls back to index.html for SPA routing.
    #[arg(long)]
    ui_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

/// Optional subcommands. With none, `croniq-server` runs the server — the
/// default and overwhelmingly common case.
#[derive(clap::Subcommand)]
enum Command {
    /// Check the resolved configuration for missing / risky settings, print a
    /// report, and exit (non-zero if any critical finding). Does not start the
    /// server or bind any port.
    Doctor,
}

#[tokio::main]
async fn main() -> Result<()> {
    let (telemetry_guard, console_hub) = telemetry::init()?;

    let cli = Cli::parse();

    tracing::info!(config = %cli.config.display(), "loading Croniqfile");
    let mut loaded = match load_file(&cli.config) {
        Ok(loaded) => loaded,
        // A config that fails to load is the most critical finding `doctor` can
        // report, so it renders in the findings format and exits non-zero
        // rather than surfacing as an error chain (issue #402).
        Err(e) if matches!(cli.command, Some(Command::Doctor)) => {
            report_doctor_load_failure(&cli.config, &e)
        }
        Err(e) => {
            return Err(anyhow::Error::new(e))
                .with_context(|| format!("failed to load {}", cli.config.display()));
        }
    };

    let job_count = loaded.runtime.jobs.len();
    let active = loaded.triggers.len();
    // Jobs paused because a referenced calendar did not resolve (issue #361).
    // The per-job ERROR was already logged by the loader; surface the count in
    // the summary so a fail-closed startup does not read as fully healthy.
    let calendar_faults = loaded.calendar_faults.len();
    tracing::info!(
        jobs = job_count,
        triggers = active,
        calendar_faults,
        "configuration loaded"
    );

    // Issue #880: a per-server refresh-cookie name, so two croniq servers on
    // one host (devstack lanes on `localhost`) keep separate sessions. An
    // unusable name stops the boot instead of falling back to the shared one.
    // Resolved before the `doctor` return so doctor reports it too.
    let refresh_cookie_name = croniq_server::api::refresh_cookie::name_from_env();

    // `croniq-server doctor`: report config health and exit without binding
    // ports, opening the DB, or starting any task.
    if matches!(cli.command, Some(Command::Doctor)) {
        return run_doctor(&loaded.runtime, refresh_cookie_name.err());
    }
    let refresh_cookie_name = refresh_cookie_name.map_err(anyhow::Error::msg)?;
    // Review 2026-10-24, A-3: which peers' `X-Forwarded-For` the login
    // throttle believes. A typo stops the boot rather than silently keying
    // every login on the proxy's address.
    let trusted_proxies = croniq_server::api::login_throttle::TrustedProxies::from_env()
        .map_err(anyhow::Error::msg)?;

    // Resolve UI sign-in method gates (issue #138). DSL beats env beats default.
    // The both-disabled check must run before we bind the HTTP listener so the
    // operator sees a clear startup error instead of a quiet lockout.
    let password_login_enabled = resolve_password_login_enabled(&loaded.runtime);
    if !password_login_enabled
        && croniq_server::oidc::config_from_dsl_and_env(loaded.runtime.oidc.as_ref()).is_err()
    {
        anyhow::bail!(
            "refusing to start: password login is disabled but no working OIDC config was found.\n\
             Either re-enable password login in the Croniqfile (auth {{ password {{ enabled true }} }})\n\
             or configure OIDC via CRONIQ_OIDC_ISSUER / CRONIQ_OIDC_CLIENT_ID / \
             CRONIQ_OIDC_CLIENT_SECRET / CRONIQ_OIDC_REDIRECT_URL."
        );
    }
    if !password_login_enabled {
        tracing::info!("password login disabled by configuration — only OIDC will accept logins");
    }

    // Enforced 2FA (auth { totp { required true } } / CRONIQ_REQUIRE_TOTP).
    // Non-enrolled users are walked through inline enrolment on next sign-in
    // rather than locked out; surfaced loudly at boot anyway so operators know
    // the gate is active and remember the recovery path if the worst happens.
    let require_totp = resolve_require_totp(&loaded.runtime);
    if require_totp {
        tracing::warn!("{}", croniq_server::diagnostics::ENFORCED_TOTP_BOOT_NOTICE);
    }

    // Open (or create) the persistence store. The backend is chosen from
    // `server { db … }` (the CRONIQ_DB env var overrides it): `sqlite`
    // (default) opens the embedded DB under --data-dir, while a `postgres://…`
    // DSN connects to PostgreSQL (requires a build with `--features postgres`).
    // An unrecognised value — or a Postgres DSN on a SQLite-only build — is a
    // hard boot error, never a silent fall-back to SQLite.
    let store: DynStore = open_store(&loaded.runtime.server.db, &cli.data_dir)?;

    // Reconcile the API clients the environment declares (#217, #471):
    // create the ones that are missing, and — behind
    // CRONIQ_API_KEY_RECONCILE=1 — sync scopes and rotate keys that differ.
    // A malformed declaration is a boot error rather than a credential
    // quietly missing from a deployment that looks like it came up fine.
    {
        let inputs = croniq_server::api_client_env::ReconcileInputs::from_env()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        croniq_server::api_client_env::reconcile(&*store, &inputs)
            .context("failed to reconcile environment-declared API clients")?;
    }

    // Shared runner state (registry + queue) with lease TTL from config
    let lease_ttl_secs = match loaded.runtime.pull_api.as_ref() {
        Some(p) => parse_duration_secs(&p.lease_ttl).map_err(|e| {
            anyhow::anyhow!(
                "invalid pull_api.lease_ttl in {}: {e}",
                cli.config.display()
            )
        })?,
        None => 120,
    };
    let runner_state = AppState::with_lease_ttl(lease_ttl_secs);

    // Dedup window for POST /v1/trigger idempotency keys (issue #279),
    // from `pull_api { trigger_dedup_window … }`. Same resolution pattern
    // as lease_ttl above; falls back to the 10-minute default when no
    // pull_api block is present.
    let trigger_dedup_window_secs = match loaded.runtime.pull_api.as_ref() {
        Some(p) => parse_duration_secs(&p.trigger_dedup_window).map_err(|e| {
            anyhow::anyhow!(
                "invalid pull_api.trigger_dedup_window in {}: {e}",
                cli.config.display()
            )
        })?,
        None => croniq_server::api::DEFAULT_TRIGGER_DEDUP_WINDOW_SECS,
    };

    // Whether a work-protocol `runner_id` is bound to the credential that
    // first claimed it, from `pull_api { runner_identity_binding … }`.
    // Defaults to on — including when no pull_api block is present — so a
    // fresh install is fenced without having to opt in.
    let runner_identity_binding = match loaded
        .runtime
        .pull_api
        .as_ref()
        .map(|p| p.runner_identity_binding.as_str())
    {
        None | Some("strict") => true,
        Some("off") => false,
        Some(other) => {
            return Err(anyhow::anyhow!(
                "invalid pull_api.runner_identity_binding {other:?} in {}: expected \"strict\" or \"off\"",
                cli.config.display()
            ));
        }
    };

    // Restore queued executions from DB into the in-memory work queue.
    // This ensures executions survive server restarts.
    let restored = restore_queued_executions(&*store, &loaded.runtime.jobs, &runner_state).await;
    tracing::info!(restored, "queued executions restored from database");

    // Completion channel: HTTP complete → processor task
    let (completion_tx, mut completion_rx) = mpsc::unbounded_channel();

    // Server state wrapping runner + completion channel + JWT auth.
    // JWT secret resolution: CRONIQ_JWT_SECRET env > $DATA_DIR/jwt.secret
    // (auto-created on first boot). Shared with the CLI via
    // `croniq_auth::jwt_secret::ensure` so CLI-side TOTP encryption and
    // server-side decryption always agree on the same secret.
    let jwt_secret = croniq_auth::jwt_secret::ensure(&cli.data_dir).unwrap_or_else(|e| {
        tracing::error!(error = %e, "could not resolve JWT secret");
        std::process::exit(1);
    });
    // A rotation of that secret also rotates the at-rest key for stored TOTP
    // seeds, which used to cost every enrolled user a re-enrolment (issue
    // #531). Naming the outgoing value in CRONIQ_JWT_SECRET_PREVIOUS (or its
    // _FILE sibling) makes the rotation an administrative step instead: sweep
    // the stored seeds now, before the server accepts traffic, so nothing is
    // left under the old key by the time anyone logs in.
    let previous_jwt_secret =
        croniq_server::env_secret::env_or_file(croniq_server::totp_rewrap::PREVIOUS_SECRET_VAR);
    if let Some(previous) = previous_jwt_secret.as_deref() {
        croniq_server::totp_rewrap::run_and_log(&store, &jwt_secret, previous);
    }

    // The previous secret rides along on JwtConfig for unwrapping only — never
    // to sign or validate a token. It is the safety net for a row the sweep
    // above could not write back.
    let jwt_config = Some(
        croniq_auth::jwt::JwtConfig::new(jwt_secret).with_previous_secret(previous_jwt_secret),
    );
    // Scheduler command channel for live job registration via API
    let (scheduler_cmd_tx, mut scheduler_cmd_rx) =
        mpsc::unbounded_channel::<croniq_server::scheduler::SchedulerCommand>();

    // Apply DSL adoptions on startup: anything in dsl_adoptions is owned by
    // the API store, so the in-memory DSL view must drop it. Without this,
    // an adopted resource would resurface every time the server restarts.
    let adopted_jobs: std::collections::HashSet<String> = store
        .list_adoptions("job")
        .unwrap_or_default()
        .into_iter()
        .map(|a| a.resource_key)
        .collect();
    let adopted_calendars: std::collections::HashSet<String> = store
        .list_adoptions("calendar")
        .unwrap_or_default()
        .into_iter()
        .map(|a| a.resource_key)
        .collect();

    let dsl_jobs_initial: Vec<_> = loaded
        .runtime
        .jobs
        .iter()
        .filter(|j| !adopted_jobs.contains(&j.key))
        .cloned()
        .collect();
    let dsl_calendars_initial: Vec<_> = loaded
        .runtime
        .calendars
        .iter()
        .filter(|c| !adopted_calendars.contains(&c.name))
        .cloned()
        .collect();
    if !adopted_jobs.is_empty() || !adopted_calendars.is_empty() {
        tracing::info!(
            jobs = adopted_jobs.len(),
            calendars = adopted_calendars.len(),
            "skipping DSL definitions superseded by API adoptions"
        );
    }

    // Shared snapshots of DSL jobs and calendars — kept in sync by the
    // scheduler task on Croniqfile reload so the REST API can union DSL
    // entries into `/v1/jobs`, `/v1/schedules`, and `/v1/calendars`.
    let dsl_jobs_shared = Arc::new(tokio::sync::RwLock::new(dsl_jobs_initial.clone()));
    let dsl_calendars_shared = Arc::new(tokio::sync::RwLock::new(dsl_calendars_initial.clone()));

    let config_path_abs = cli
        .config
        .canonicalize()
        .unwrap_or_else(|_| cli.config.clone());

    // Scheduler liveness signal (issue #248). Shared between the scheduler
    // task (writer) and the `/metrics` endpoint (reader).
    let scheduler_heartbeat = Arc::new(croniq_server::scheduler::SchedulerHeartbeat::default());

    let mut server_state = ServerState::with_auth(
        Arc::clone(&runner_state),
        completion_tx,
        jwt_config,
        Some(Arc::clone(&store)),
    );
    // Inject scheduler_tx, dsl_jobs, config_path, password-login
    // flag, the public app base URL, the EmailSender, and the merged
    // alerts config into the shared state. The EmailSender is resolved
    // once here so both
    // the user-management endpoints (invitations / password-reset)
    // and the alerts evaluator share the same SMTP transport —
    // operators only configure it once. Must happen BEFORE the
    // MCP/metrics tasks take their own Arc::clone of `server_state`
    // — Arc::get_mut requires a unique strong-ref.
    {
        let s = Arc::get_mut(&mut server_state).unwrap();
        s.scheduler_tx = Some(scheduler_cmd_tx);
        s.dsl_jobs = Some(Arc::clone(&dsl_jobs_shared));
        s.dsl_calendars = Some(Arc::clone(&dsl_calendars_shared));
        s.policy_dsl_adopt_on_mutate.store(
            loaded.runtime.policy.dsl_adopt_on_mutate,
            std::sync::atomic::Ordering::Relaxed,
        );
        s.policy_strict_calendars.store(
            loaded.runtime.policy.strict_calendars,
            std::sync::atomic::Ordering::Relaxed,
        );
        // Surface jobs paused by an unresolved calendar reference (issue #361)
        // so `GET /v1/jobs/states` and `/metrics` can report them.
        *s.config_faults.write().unwrap() = std::mem::take(&mut loaded.calendar_faults);
        s.config_path = Some(config_path_abs.clone());
        s.password_login_enabled = password_login_enabled;
        s.app_base_url = resolve_app_base_url(loaded.runtime.server.app_url.as_deref());
        s.refresh_cookie_name = refresh_cookie_name;
        s.login_throttle.trusted_proxies = trusted_proxies;
        s.require_totp = require_totp;
        s.retention_configured = croniq_server::diagnostics::retention_configured(&loaded.runtime);
        // Snapshot what a reload cannot change, so every reload path can warn
        // about edits that need a restart (issue #406).
        s.boot_only_settings = Some(reload::BootOnlySettings::from_runtime(&loaded.runtime));
        s.email_sender = croniq_server::email::build_from_dsl_and_env(loaded.runtime.smtp.as_ref());
        // Issue #140 PR-5: surface the effective alerts config
        // (after CRONIQ_ON_FAILURE_CMD synthesis) so the read-only
        // `GET /v1/alerts/config` endpoint can serve it.
        s.alerts = croniq_server::alerts::merge_legacy_env_hook(loaded.runtime.alerts.clone());
        // Issue #141: wire the in-memory tracing fan-out into ServerState
        // so the Live Console SSE endpoint can subscribe.
        s.console_hub = Some(Arc::clone(&console_hub));
        // Issue #248: expose the scheduler liveness signal via /metrics.
        s.scheduler_heartbeat = Some(Arc::clone(&scheduler_heartbeat));
        // Issue #279: dedup window for POST /v1/trigger idempotency keys.
        s.trigger_dedup_window_secs = trigger_dedup_window_secs;
        s.runner_identity_binding = runner_identity_binding;
    }
    if !runner_identity_binding {
        tracing::warn!(
            "pull_api.runner_identity_binding is off — the work protocol trusts the \
             runner_id in the request body, so any credential holding a work:* scope \
             can act as any runner"
        );
    }
    // Issue #231: prune orphan alert-rule overrides whose DSL rule no
    // longer exists (FK-cascade-by-name). The alerts config is loaded at
    // boot only, so boot is the cascade point.
    {
        let valid: Vec<String> = server_state
            .alerts
            .rules
            .iter()
            .map(|r| r.name.clone())
            .collect();
        match store.prune_alert_rule_overrides(&valid) {
            Ok(pruned) if !pruned.is_empty() => tracing::info!(
                target: "croniq::alerts",
                count = pruned.len(),
                rules = ?pruned,
                "pruned orphan alert-rule overrides (DSL rule removed)"
            ),
            Ok(_) => {}
            Err(e) => tracing::warn!(
                target: "croniq::alerts",
                error = %e,
                "could not prune orphan alert-rule overrides at boot"
            ),
        }
    }
    if let Some(url) = &server_state.app_base_url {
        tracing::info!(app_base_url = %url, "public base URL pinned (server.app_url / CRONIQ_APP_URL)");
    }
    if server_state.refresh_cookie_name != croniq_server::api::refresh_cookie::DEFAULT_COOKIE_NAME {
        tracing::info!(
            cookie = %server_state.refresh_cookie_name,
            "dashboard refresh cookie renamed (CRONIQ_REFRESH_COOKIE)"
        );
    }
    // Surface configuration health at boot (missing SMTP, unpinned URL, …).
    // The same checks back `croniq-server doctor` and GET /v1/system/diagnostics.
    {
        use croniq_server::diagnostics::{
            DiagnosticsInput, RuntimeFacts, Severity, retention_configured, run_diagnostics,
        };
        let input = DiagnosticsInput::from_runtime(RuntimeFacts {
            app_base_url_configured: server_state.app_base_url.is_some(),
            email_delivery_active: server_state.email_sender.delivers(),
            totp_enforced: require_totp,
            retention_configured: retention_configured(&loaded.runtime),
            store: server_state.store.as_ref(),
            jwt_secret: server_state.jwt_config.as_ref().map(|c| c.secret.as_str()),
            previous_jwt_secret: server_state
                .jwt_config
                .as_ref()
                .and_then(|c| c.previous_secret.as_deref()),
        });
        for d in run_diagnostics(&input) {
            let remedy = d.remedy.as_deref().unwrap_or("");
            match d.severity {
                Severity::Critical => {
                    tracing::error!(id = d.id, remedy, "{} — {}", d.title, d.detail)
                }
                Severity::Warning => {
                    tracing::warn!(id = d.id, remedy, "{} — {}", d.title, d.detail)
                }
                Severity::Info => tracing::info!(id = d.id, "{} — {}", d.title, d.detail),
            }
        }
    }
    let reload_counters = Arc::clone(&server_state.reload_counters);

    // ── Reload signalling: file watcher (optional) + SIGHUP ─────────────────
    //
    // The payload carries where the request came from, because the two
    // sources mean different things. A watcher tick is the Croniqfile
    // changing on disk; SIGHUP is an operator saying "re-read your
    // configuration", which since #471 includes the credentials the
    // environment declares. Re-reading secret files on every stray watcher
    // event would install whatever a half-written file happened to contain.
    let (reload_tx, mut reload_rx) = mpsc::unbounded_channel::<ReloadRequest>();

    if cli.watch {
        match croniq_server::watcher::watch_config(&config_path_abs) {
            Ok(raw_rx) => {
                let (path_tx, mut path_rx) = mpsc::unbounded_channel::<std::path::PathBuf>();
                tokio::spawn(croniq_server::watcher::debounced_reload_loop(
                    raw_rx,
                    std::time::Duration::from_millis(500),
                    path_tx,
                ));
                // Watcher-driven reloads are Croniqfile-only: implicit
                // trigger, implicit scope.
                let watch_tx = reload_tx.clone();
                tokio::spawn(async move {
                    while let Some(path) = path_rx.recv().await {
                        if watch_tx
                            .send(ReloadRequest {
                                path,
                                reconcile_credentials: false,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                tracing::info!(path = %config_path_abs.display(), "watching Croniqfile for changes");
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not start file watcher — hot-reload disabled");
            }
        }
    }

    // SIGHUP → re-read Croniqfile (unix only). Matches the long-standing
    // daemon convention: `kill -HUP <pid>` reloads config without restart.
    #[cfg(unix)]
    {
        let sighup_tx = reload_tx.clone();
        let sighup_path = config_path_abs.clone();
        tokio::spawn(async move {
            let mut signal =
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!(error = %e, "could not register SIGHUP handler");
                        return;
                    }
                };
            while signal.recv().await.is_some() {
                tracing::info!("SIGHUP received — requesting config reload");
                // Explicit operator request: re-read env-declared API
                // clients too, which is how a `<VAR>_FILE`-backed key is
                // rotated without restarting the process (#471).
                if sighup_tx
                    .send(ReloadRequest {
                        path: sighup_path.clone(),
                        reconcile_credentials: true,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
    }
    let _ = reload_tx; // keep sender alive even when no watcher/SIGHUP fires (not applicable on non-unix)

    // ── Scheduler task ────────────────────────────────────────────────────────
    let scheduler_store = Arc::clone(&store);
    // Drop adopted DSL keys from the scheduler's view too — otherwise the
    // adopted job would still fire from the in-memory trigger built by the
    // loader, alongside (or instead of) the API-managed copy.
    let mut jobs: Vec<_> = loaded
        .runtime
        .jobs
        .clone()
        .into_iter()
        .filter(|j| !adopted_jobs.contains(&j.key))
        .collect();
    let mut triggers: std::collections::HashMap<_, _> = loaded
        .triggers
        .into_iter()
        .filter(|(k, _)| !adopted_jobs.contains(k))
        .collect();

    // Reconcile API/runner-registered jobs from DB (not in Croniqfile)
    {
        use croniq_server::loader::{
            job_config_from_definition, resolve_calendars, trigger_from_definition,
        };

        let now = chrono::Utc::now();
        if let Ok(api_triggers) = store.list_triggers(None) {
            // Resolve calendar gates against the union of DSL and store
            // calendars so API-registered jobs are gated like DSL ones
            // (issue #393). Unresolvable references fail closed under
            // `strict_calendars`: the trigger comes back paused and the
            // reason lands in `config_faults` next to the DSL faults.
            let resolved = resolve_calendars(
                &dsl_calendars_initial,
                &store.list_calendars().unwrap_or_default(),
                loaded.runtime.policy.strict_calendars,
            );
            let mut api_count = 0;
            let mut inactive_count = 0;
            for def in &api_triggers {
                if def.managed_by == "dsl" || !def.enabled {
                    continue;
                }
                if triggers.contains_key(&def.job_key) {
                    continue;
                } // Croniqfile takes precedence

                // The job's own row, for two reasons (issue #653). It carries
                // `is_active`, which nothing in the scheduler reads — so a job
                // deactivated through the API came back firing after a restart.
                // And it carries `timeout`, `max_retries` and the dead-letter
                // settings, which `job_config_from_definition` fills from the
                // system defaults when handed `None`: every API-registered job
                // silently reverted to a 5m timeout and 3 retries on restart.
                //
                // A store error stops the boot rather than reading as "no
                // row", which skipped the `is_active` check and reset the
                // settings above (review 2026-10-24, D-9). A restart retries.
                let job_def = store
                    .get_job_definition(&def.job_key)
                    .with_context(|| format!("reading the job definition of `{}`", def.job_key))?;
                if job_def.as_ref().is_some_and(|j| !j.is_active) {
                    inactive_count += 1;
                    continue;
                }

                if let Some(built) = trigger_from_definition(def, &resolved, now) {
                    let job_config = job_config_from_definition(def, job_def.as_ref());
                    jobs.push(job_config);
                    triggers.insert(def.job_key.clone(), built.trigger);
                    if let Some(reason) = built.config_fault {
                        server_state
                            .config_faults
                            .write()
                            .unwrap()
                            .insert(def.job_key.clone(), reason);
                    }
                    api_count += 1;
                } else if def.cron_expression.is_some() {
                    // A stored schedule the loader cannot build. The API
                    // refuses such values on write; this is a row written
                    // before it did — e.g. `*/5 2 * * *`, which read as a
                    // plain 5-minute interval until #1004. Name it rather
                    // than drop the job without a word.
                    tracing::warn!(
                        job_key = %def.job_key,
                        schedule = ?def.cron_expression,
                        "API-registered job left out of the scheduler: its stored schedule does \
                         not parse. Re-register it with interval shorthand or a Croniqfile \
                         schedule line (`croniq convert` translates cron)."
                    );
                }
            }
            if api_count > 0 {
                tracing::info!(api_count, "API-registered jobs restored from database");
            }
            if inactive_count > 0 {
                tracing::info!(
                    inactive_count,
                    "API-registered jobs left out of the scheduler — marked inactive"
                );
            }
        }
    }

    // Restore persisted trigger states (once-jobs, next_fire_at) from the DB.
    // Must happen before the scheduler loop starts, and after the API- and
    // runner-registered jobs above have joined the map (issue #850). Run
    // before them, it saw only the Croniqfile's triggers: every API job was
    // rebuilt from now — an `every` schedule started over at each boot and
    // never fired on a server restarted more often than its interval — while
    // `job_states` kept the old process's fire time, which the dashboard then
    // reported as overdue. It also logged every API job as a state row
    // without a job.
    restore_trigger_states(&mut triggers, &*store, chrono::Utc::now());
    tracing::info!("trigger states restored from database");

    // Share a snapshot of the triggers map with the API layer so the
    // dashboard forecast endpoint can compute upcoming fires.
    let trigger_snapshot = Arc::new(tokio::sync::RwLock::new(triggers.clone()));
    Arc::get_mut(&mut server_state).unwrap().triggers = Some(Arc::clone(&trigger_snapshot));

    // Capture handles for the MCP HTTP transport. Must happen after the last
    // `Arc::get_mut(&mut server_state)` so the unique-ref invariant holds; the
    // clone here is harmless thereafter. Defaults to enabled when the
    // Croniqfile has no `mcp { ... }` block.
    let mcp_enabled = loaded.runtime.mcp.as_ref().is_none_or(|m| m.enabled);
    let mcp_state = Arc::clone(&server_state);
    let mcp_runner = Arc::clone(&runner_state);
    let mcp_store = Arc::clone(&store);
    // The live list, not a copy: a reload must reach the MCP tools too
    // (review 2026-10-24, P-1).
    let mcp_jobs = Arc::clone(&dsl_jobs_shared);
    let mcp_triggers = Arc::clone(&trigger_snapshot);

    // Load the persisted maintenance switch into the shared in-memory cache
    // (the store stays the source of truth) so the switch survives restarts,
    // then hand the scheduler a clone so its tick can freeze dispatch.
    if let Ok(m) = store.get_maintenance()
        && let Ok(mut guard) = server_state.maintenance.write()
    {
        *guard = m;
    }

    let mut scheduler_loop =
        SchedulerLoop::new(triggers, jobs, scheduler_store, Arc::clone(&runner_state));
    scheduler_loop.set_maintenance_handle(Arc::clone(&server_state.maintenance));

    let scheduler_reload_store = Arc::clone(&store);
    let scheduler_reload_snapshot = Arc::clone(&trigger_snapshot);
    let scheduler_reload_dsl = Arc::clone(&dsl_jobs_shared);
    let scheduler_reload_dsl_cals = Arc::clone(&dsl_calendars_shared);
    let scheduler_reload_policy = Arc::clone(&server_state.policy_dsl_adopt_on_mutate);
    let scheduler_reload_strict = Arc::clone(&server_state.policy_strict_calendars);
    let scheduler_reload_faults = Arc::clone(&server_state.config_faults);
    let scheduler_reload_counters = Arc::clone(&reload_counters);
    // Boot-only settings never change while the process runs, so the watcher /
    // SIGHUP path owns a plain copy to diff each reload against (issue #406).
    let scheduler_reload_boot_only = server_state.boot_only_settings.clone();

    let scheduler_task_heartbeat = Arc::clone(&scheduler_heartbeat);
    // Read side of the ephemeral tallies (issue #541): the scheduler and the
    // poll path both count into the shared runner state; the heartbeat below
    // drains it.
    let scheduler_task_runner = Arc::clone(&runner_state);
    let scheduler_handle = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // A single tick should finish in microseconds; a tick that runs this
        // long means a wedged queue lock (issue #248). Bound it so one stuck
        // tick is logged + skipped instead of wedging the whole loop forever —
        // and leave the heartbeat stale so the liveness metric reflects the
        // stall.
        //
        // The timeout can only fire at an `.await`. The tick's store calls are
        // synchronous (SQLite behind a std `Mutex`, the Postgres actor behind a
        // blocking channel), so a store call that hangs never yields: this
        // timeout does not cover it, and the tick keeps the worker thread
        // until the call returns. What still reports that stall is the
        // heartbeat, which is only stamped after a tick completes — a stale
        // `croniq_scheduler_last_tick_timestamp` is the signal (review
        // 2026-10-24, D-4). Moving the store writes off the runtime needs the
        // tick split around them; it is not done here.
        const TICK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
        // ~5 minutes at the 1 s tick cadence. A positive "scheduler is alive"
        // signal at INFO, independent of whether any job fired.
        const HEARTBEAT_EVERY_TICKS: u64 = 300;
        let mut ticks_since_heartbeat: u64 = 0;
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    let now = chrono::Utc::now();
                    match tokio::time::timeout(TICK_TIMEOUT, scheduler_loop.tick(now)).await {
                        Ok(result) => {
                            scheduler_task_heartbeat.record_tick(now);
                            scheduler_task_heartbeat
                                .record_maintenance_skips(&result.maintenance_skipped);
                            ticks_since_heartbeat += 1;
                            if !result.fired.is_empty() {
                                tracing::debug!(count = result.fired.len(), "scheduler tick: jobs fired");
                            }
                            if ticks_since_heartbeat >= HEARTBEAT_EVERY_TICKS {
                                ticks_since_heartbeat = 0;
                                // Ephemeral fires only log at `DEBUG` per fire, so
                                // this `INFO` line is the observable trace they
                                // leave (issue #275) — now with what became of
                                // each fire, not just how many there were
                                // (issue #541). Draining resets the interval.
                                let ephemeral = croniq_server::scheduler::render_ephemeral_stats(
                                    &scheduler_task_runner.take_ephemeral_stats().await,
                                );
                                tracing::info!(
                                    ticks_total = scheduler_task_heartbeat.ticks_total(),
                                    triggers = scheduler_loop.triggers.len(),
                                    ephemeral = %ephemeral,
                                    "scheduler heartbeat — alive"
                                );
                            }
                        }
                        Err(_elapsed) => {
                            // Tick dropped at its timeout (lock guards release on
                            // drop). Deliberately do NOT update the heartbeat, so
                            // a wedged scheduler shows up as a stale
                            // croniq_scheduler_last_tick_timestamp instead of
                            // looking healthy.
                            tracing::error!(
                                timeout_secs = TICK_TIMEOUT.as_secs(),
                                "scheduler tick exceeded timeout and was skipped — a hung store/lock keeps the liveness metric stale"
                            );
                        }
                    }
                }
                Some(request) = reload_rx.recv() => {
                    let path = request.path;
                    tracing::info!(path = %path.display(), "Croniqfile reload requested");
                    match reload::build_plan(
                        &path,
                        &scheduler_reload_store,
                        &scheduler_reload_snapshot,
                        &scheduler_reload_dsl,
                    ).await {
                        Ok(plan) => {
                            let diff = plan.diff.clone();
                            // Warn before applying: a reload that looks
                            // successful must not hide the parts of the edit it
                            // silently drops (issue #406).
                            let pending_restart = scheduler_reload_boot_only
                                .as_ref()
                                .map(|running| running.changes_vs(&plan.boot_only))
                                .unwrap_or_default();
                            reload::log_pending_restart(&pending_restart);
                            reload::apply_plan_direct(
                                plan,
                                &mut scheduler_loop,
                                &scheduler_reload_dsl,
                                &scheduler_reload_dsl_cals,
                                &scheduler_reload_policy,
                                &scheduler_reload_strict,
                                &scheduler_reload_snapshot,
                                &scheduler_reload_faults,
                            ).await;
                            scheduler_reload_counters.inc_success();
                            tracing::info!(
                                added = diff.added.len(),
                                removed = diff.removed.len(),
                                changed = diff.changed.len(),
                                total = diff.total,
                                pending_restart = pending_restart.len(),
                                "config reloaded"
                            );
                            // Only now, and for the same reason
                            // POST /v1/admin/reload-config waits (see
                            // api::admin::handle_reload_config): a credential
                            // rotation is the more disruptive half, so it does
                            // not run until the config it accompanies is known
                            // good. A SIGHUP that carries both an invalid
                            // Croniqfile and a new key must not retire the old
                            // key while rejecting the edit that was supposed to
                            // accompany it.
                            if request.reconcile_credentials {
                                // Best-effort: a bad declaration must not take
                                // the Croniqfile reload down with it. At boot
                                // the same error is fatal, because there the
                                // operator can still fix it before anything
                                // depends on the server.
                                match croniq_server::api_client_env::ReconcileInputs::from_env() {
                                    Ok(inputs) => {
                                        if let Err(e) = croniq_server::api_client_env::reconcile(
                                            &*scheduler_reload_store,
                                            &inputs,
                                        ) {
                                            tracing::error!(error = %e, "API client reconcile failed");
                                        }
                                    }
                                    Err(e) => tracing::error!(
                                        error = %e,
                                        "environment-declared API clients are invalid — \
                                         skipping credential reconcile, keeping the stored clients"
                                    ),
                                }
                            }
                        }
                        Err(e) => {
                            scheduler_reload_counters.inc_validation_error();
                            tracing::error!(
                                error = %e,
                                reconcile_skipped = request.reconcile_credentials,
                                "config reload failed — keeping previous config"
                            );
                        }
                    }
                }
                Some(cmd) = scheduler_cmd_rx.recv() => {
                    // Syncs the shared trigger snapshot with the scheduler's
                    // own map, so a job added or removed through the API keeps
                    // its per-job metrics in step (issue #505).
                    scheduler_loop
                        .apply_command_synced(cmd, &scheduler_reload_snapshot)
                        .await;
                }
            }
        }
    });

    // ── Scheduler supervisor (issue #248) ──────────────────────────────────────
    //
    // The scheduler loop above never returns under normal operation, so the
    // JoinHandle completing at all means the task panicked (or was aborted).
    // Previously the handle was dropped (`let _scheduler_task = ...`), so a
    // panicking tick left a silently-dead scheduler while HTTP kept serving —
    // jobs simply stopped firing with no log and no restart. Now we watch the
    // handle and, on unexpected completion, log loudly and exit non-zero so
    // the container's `restart:` policy (or systemd) brings the process — and
    // a fresh scheduler — back. The completion and watchdog tasks below are
    // supervised the same way (review 2026-10-24, D-1).
    croniq_server::supervise::supervise(
        "scheduler",
        scheduler_handle,
        croniq_server::supervise::OnReturn::Fatal,
    );

    // ── Completion processor task ─────────────────────────────────────────────
    let proc_store = Arc::clone(&store);

    // Failure-alert config (issue #140): DSL `alerts {}` block plus the
    // back-compat synthesis from `CRONIQ_ON_FAILURE_CMD` for installs
    // that haven't migrated yet. Throttle map is seeded from the
    // existing delivery log so a server restart doesn't reset
    // suppression windows.
    // alerts_cfg was already resolved at boot (before the MCP task
    // took an Arc::clone of server_state) so the read-only
    // `GET /v1/alerts/config` endpoint can serve it. Reuse the
    // snapshot stored on ServerState rather than re-running
    // merge_legacy_env_hook here — keeps a single source of truth
    // for "what the server thinks the alerts config is".
    let alerts_cfg = server_state.alerts.clone();
    let alert_throttle = croniq_server::alerts::load_throttle_state(&proc_store, &alerts_cfg);
    if !alerts_cfg.rules.is_empty() {
        tracing::info!(
            channels = alerts_cfg.channels.len(),
            rules = alerts_cfg.rules.len(),
            // Names, not just a count: "did this instance start with the
            // rules I expect?" is the post-deploy question (#810).
            rule_names = ?alerts_cfg.rules.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            "failure-alert evaluator armed"
        );
    } else {
        // Said rather than left out: an absent line reads the same as a
        // console that has scrolled past it.
        tracing::info!("failure-alert evaluator idle: no alert rules configured");
    }
    // Watchdog gets its own clones of the config + throttle Arc so
    // the SLA-miss sweep dispatches through the same evaluator
    // pipeline as `job_failed`. Sharing the throttle Arc is what
    // makes `throttle 10m` apply across both trigger types for the
    // same (rule, job_key).
    let alerts_cfg_for_watchdog = alerts_cfg.clone();
    let alert_throttle_for_watchdog = Arc::clone(&alert_throttle);

    // The Croniqfile's jobs come from the list every reload rewrites, so a
    // job a reload added or changed completes under its current definition;
    // API jobs resolve from the store (review 2026-10-24, D-2, D-3).
    let processor = Arc::new(
        CompletionProcessor::with_alerts(
            Vec::new(),
            proc_store,
            Arc::clone(&runner_state),
            alerts_cfg,
            alert_throttle,
            Arc::clone(&server_state.email_sender),
        )
        .with_jobs(Arc::clone(&dsl_jobs_shared)),
    );

    let completion_task = tokio::spawn(async move {
        while let Some(event) = completion_rx.recv().await {
            let outcome = processor.process(event).await;
            tracing::debug!(?outcome, "completion processed");
        }
    });
    // The loop ends on its own only when every sender is gone, i.e. on
    // shutdown; a panic is what must not go unnoticed.
    croniq_server::supervise::supervise(
        "completion",
        completion_task,
        croniq_server::supervise::OnReturn::Expected,
    );

    // ── Watchdog task ─────────────────────────────────────────────────────────
    //
    // Watchdog shares the alerts config + throttle map with the
    // completion processor: the SLA-miss sweep (#140 PR-4) uses the
    // same `evaluate_failure` pipeline as `job_failed`, so a rule
    // with `throttle 10m` correctly suppresses both kinds of fires
    // in the same window.
    // The adoption-filtered list, read live: an adopted job belongs to the
    // store (ADR-0006), so the file's `keep_last` / `queue_ttl` must not
    // apply to it, and a reload must reach the watchdog (review 2026-10-24,
    // D-2, D-13).
    let mut watchdog = WatchdogLoop::with_alerts(
        dsl_jobs_initial.clone(),
        Arc::clone(&store),
        Arc::clone(&runner_state),
        alerts_cfg_for_watchdog,
        alert_throttle_for_watchdog,
        croniq_server::watchdog::empty_sla_fired_set(),
        Arc::clone(&server_state.email_sender),
    );
    // So the missed-fire sweep can tell a job the configuration defines from a
    // `job_states` row that outlived one (issue #506). The same snapshot the
    // metrics exporter filters on, kept in step with the scheduler's map by
    // `apply_command_synced` (issue #505).
    watchdog.set_trigger_snapshot(Arc::clone(&trigger_snapshot));
    watchdog.set_live_jobs(Arc::clone(&dsl_jobs_shared));
    // So the liveness sweeps stand down during maintenance and
    // `maintenance_active` rules can fire (issue #786).
    watchdog.set_maintenance_handle(Arc::clone(&server_state.maintenance));
    let watchdog_store = Arc::clone(&store);

    // Age-based execution retention (issue #344). Parsed once at boot from
    // `server { execution_retention <dur> }`. Invalid or zero ⇒ disabled: a
    // data-deleting knob must never fall back to "delete everything". Per-job
    // `keep_last` caps are read by the watchdog from its DSL job snapshot and
    // need no wiring here.
    let execution_retention: Option<chrono::Duration> = loaded
        .runtime
        .server
        .execution_retention
        .as_deref()
        .and_then(|raw| match croniq_execution::retry::parse_duration(raw) {
            Some(d) if !d.is_zero() => match chrono::Duration::from_std(d) {
                Ok(d) => Some(d),
                Err(_) => {
                    tracing::error!(value = %raw, "server.execution_retention too large; execution pruning disabled");
                    None
                }
            },
            Some(_) => {
                tracing::warn!(
                    "server.execution_retention is zero; ignoring (would delete all run history)"
                );
                None
            }
            None => {
                tracing::error!(value = %raw, "invalid server.execution_retention duration; execution pruning disabled");
                None
            }
        });
    if let Some(dur) = execution_retention {
        tracing::info!(days = dur.num_days(), "execution retention enabled");
    }

    let watchdog_counters = Arc::clone(&server_state.watchdog_counters);
    let watchdog_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let now = chrono::Utc::now();
            let result = watchdog.sweep(now).await;
            // Fold the sweep into the cumulative `croniq_watchdog_*` counters
            // before the per-category logging below.
            watchdog_counters.record(&result);
            if !result.dead_runners.is_empty() {
                tracing::warn!(
                    dead = result.dead_runners.len(),
                    requeued = result.requeued.len(),
                    "watchdog: processed dead runners"
                );
            }
            if !result.sla_missed.is_empty() {
                tracing::warn!(
                    count = result.sla_missed.len(),
                    "watchdog: SLA-miss alerts fired"
                );
            }

            // Reap dead-letter rows whose retention has lapsed. Same cadence
            // as the abandoned-runner sweep — `purge_expired` is a single
            // DELETE so the cost is negligible even on busy deployments.
            match watchdog_store.purge_expired(now) {
                Ok(count) if count > 0 => {
                    tracing::info!(count, "watchdog: purged expired dead-letter rows");
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(error = %e, "watchdog: failed to purge expired dead-letters");
                }
            }

            // Enforce execution retention (issue #344): the global age sweep
            // (`execution_retention`) plus per-job `keep_last` caps. No-op when
            // neither is configured; a large first-time backlog drains over
            // several ticks (bounded batches, see WatchdogLoop::prune_executions).
            let pruned = watchdog.prune_executions(now, execution_retention);
            if pruned.total() > 0 {
                tracing::info!(
                    by_age = pruned.by_age,
                    by_cap = pruned.by_cap,
                    "watchdog: pruned terminal executions"
                );
            }
        }
    });
    croniq_server::supervise::supervise(
        "watchdog",
        watchdog_task,
        croniq_server::supervise::OnReturn::Fatal,
    );

    // ── Metrics server (from CLI --metrics or observability.metrics in Croniqfile)
    let metrics_listen = cli.metrics.clone().or_else(|| {
        loaded
            .runtime
            .observability
            .as_ref()
            .and_then(|o| o.metrics.as_ref())
            .map(|m| m.listen.clone())
    });
    if let Some(ref metrics_listen) = metrics_listen {
        let metrics_addr: std::net::SocketAddr = metrics_listen
            .trim_start_matches(':')
            .parse::<u16>()
            .map(|p| ([0, 0, 0, 0], p).into())
            .or_else(|_| metrics_listen.parse())
            .with_context(|| format!("invalid metrics address: {metrics_listen}"))?;
        enforce_demo_loopback(&metrics_addr, "--metrics")?;

        let metrics_app = croniq_server::metrics::metrics_router(Arc::clone(&server_state));
        let metrics_listener = tokio::net::TcpListener::bind(metrics_addr).await?;
        tracing::info!(address = %metrics_addr, "metrics endpoint listening");
        tokio::spawn(async move {
            axum::serve(metrics_listener, metrics_app).await.ok();
        });
    }

    // ── HTTP server ───────────────────────────────────────────────────────────
    let addr: std::net::SocketAddr = cli
        .listen
        .trim_start_matches(':')
        .parse::<u16>()
        .map(|p| ([0, 0, 0, 0], p).into())
        .or_else(|_| cli.listen.parse())
        .with_context(|| format!("invalid listen address: {}", cli.listen))?;

    enforce_demo_loopback(&addr, "--listen")?;

    let mut app = server_router(server_state);

    // Mount the in-process MCP HTTP transport at /mcp. Auth + per-tool
    // admin-scope gating are applied inside `mcp_router`.
    if mcp_enabled {
        // `mcp { allowed_hosts ... }` is additive on top of rmcp's
        // loopback-only default (issue #114). `None` / empty Vec keeps the
        // post-v0.10.1 behaviour where only `localhost` / `127.0.0.1` / `::1`
        // are accepted.
        let extra_allowed_hosts = loaded
            .runtime
            .mcp
            .as_ref()
            .map(|m| m.allowed_hosts.clone())
            .filter(|v| !v.is_empty());
        if let Some(ref hosts) = extra_allowed_hosts {
            tracing::info!(
                hosts = ?hosts,
                "MCP allowed_hosts directive appends entries to rmcp loopback default"
            );
        }
        let mcp_router = croniq_server::mcp::mcp_router(
            mcp_state,
            mcp_runner,
            Some(mcp_store),
            mcp_jobs,
            Some(mcp_triggers),
            extra_allowed_hosts,
        );
        app = app.merge(mcp_router);
        tracing::info!("MCP HTTP transport enabled at /mcp");
    } else {
        tracing::info!("MCP HTTP transport disabled by Croniqfile");
    }

    // Serve UI static files if --ui-dir is set. `ui_assets::mount` splits the
    // bundle into the content-hashed half (cached for a year) and the document
    // half (revalidated), and compresses both — see that module for why the
    // two cannot share one policy.
    if let Some(ref ui_dir) = cli.ui_dir {
        app = croniq_server::ui_assets::mount(app, ui_dir);
        tracing::info!(path = %ui_dir.display(), "serving UI static files");
    }

    // Security headers on every response (issue #429) — applied here, after
    // the MCP router and the SPA fallback are mounted, because Router::layer
    // only wraps what is already in the router. server_router() applies the
    // same headers to the API routes; `if_not_present` makes this outer
    // application a no-op for those.
    let app = croniq_server::api::hardening::apply_security_headers(app);

    tracing::info!(address = %addr, "croniq-server listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    // Everything logged so far is the startup log the Live Console pins and
    // replays on every connect (#810); from here on it is the tail.
    console_hub.seal_startup();
    // `into_make_service_with_connect_info` is what puts the socket peer
    // address in the request extensions; without it the per-IP login
    // throttle (issue #428) has nothing to key on and stays inert.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    tracing::info!("croniq-server stopped gracefully");

    // Flush in-flight OTLP spans/logs before the process exits.
    // No-op when the `otlp` feature is off or the endpoint env was unset.
    telemetry_guard.shutdown();

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to register SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => tracing::info!("received SIGINT"),
            _ = sigterm.recv() => tracing::info!("received SIGTERM"),
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await.ok();
        tracing::info!("received SIGINT");
    }
}

/// Resolve the effective `password_login_enabled` flag for the running server.
///
/// Env var set by `docker-entrypoint.sh` immediately before it execs the
/// server inside the demo image. It means "this process lives in its own
/// network namespace, so binding `0.0.0.0` exposes nothing by itself — reach
/// is decided by the port publish, which `docker-compose.yml` pins to
/// `127.0.0.1`". Nothing else sets it, so a demo-mode server started directly
/// on a host still gets the hard refusal in [`enforce_demo_loopback`].
const DEMO_CONTAINER_BIND_VAR: &str = "CRONIQ_DEMO_CONTAINER_BIND";

/// Refuse to expose the demo profile to the network (issue #431).
///
/// `CRONIQ_DEMO_MODE=1` seeds a published admin password, a fixed admin-scoped
/// API key, and — with `CRONIQ_DEMO_MFA=1` — the literal recovery code
/// `123456` in all ten MFA slots. Everything needed to take the instance over
/// is in the public repository, so the only thing keeping a demo safe is that
/// nobody else can reach it. That was previously a comment in
/// `docker-compose.yml`; here it becomes a startup condition.
///
/// A bind inside a container is allowed to be non-loopback because it has to
/// be: Docker forwards a published port to the container's interface address,
/// so a process bound to `127.0.0.1` in its own netns is unreachable even from
/// the host. The demo compose file therefore publishes to `127.0.0.1` on the
/// host side, which is where the guarantee actually lands for that deployment.
fn enforce_demo_loopback(addr: &std::net::SocketAddr, flag: &str) -> Result<()> {
    let demo = std::env::var("CRONIQ_DEMO_MODE").as_deref() == Ok("1");
    let in_container = std::env::var(DEMO_CONTAINER_BIND_VAR).as_deref() == Ok("1");
    match demo_bind_verdict(demo, in_container, addr) {
        DemoBind::Allowed => Ok(()),
        DemoBind::AllowedInContainer => {
            tracing::warn!(
                address = %addr,
                "demo mode is binding a non-loopback address inside a container — the demo \
                 credentials are public, so the published port must stay bound to 127.0.0.1 \
                 on the host (see docker-compose.yml)"
            );
            Ok(())
        }
        DemoBind::Refused => anyhow::bail!(
            "refusing to start: CRONIQ_DEMO_MODE=1 seeds publicly known credentials \
             (admin/demo-admin, a fixed admin API key, and with CRONIQ_DEMO_MFA=1 the \
             recovery code 123456), so the demo profile must not be reachable from the \
             network — but {flag} resolves to {addr}.\n\
             Bind loopback instead (e.g. {flag} 127.0.0.1:{port}), or unset \
             CRONIQ_DEMO_MODE and configure real credentials.",
            port = addr.port()
        ),
    }
}

/// Outcome of the demo-mode bind check. Split out from
/// [`enforce_demo_loopback`] so the decision is testable without mutating
/// process-wide environment variables.
#[derive(Debug, PartialEq, Eq)]
enum DemoBind {
    Allowed,
    AllowedInContainer,
    Refused,
}

fn demo_bind_verdict(demo: bool, in_container: bool, addr: &std::net::SocketAddr) -> DemoBind {
    if !demo || addr.ip().is_loopback() {
        DemoBind::Allowed
    } else if in_container {
        DemoBind::AllowedInContainer
    } else {
        DemoBind::Refused
    }
}

/// Precedence (highest first): DSL `auth { password { enabled bool } }` →
/// env `CRONIQ_PASSWORD_LOGIN_ENABLED` → default `true`.
///
/// Env-var parsing is conservative: only the explicit falsy set
/// (`false`/`no`/`off`/`0`) disables. Anything else (incl. typos, empty
/// string, garbage) keeps password login on — silently locking everyone
/// out because of `CRONIQ_PASSWORD_LOGIN_ENABLED=disable` would be a bad
/// surprise.
fn resolve_password_login_enabled(rt: &croniq_config::compile::RuntimeConfig) -> bool {
    if let Some(v) = rt.auth.password.enabled {
        return v;
    }
    match std::env::var("CRONIQ_PASSWORD_LOGIN_ENABLED").ok() {
        Some(s) => !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "false" | "no" | "off" | "0"
        ),
        None => true,
    }
}

/// Resolve the operator-configured public base URL for invite / password-reset
/// / OIDC login links (backs `ServerState::app_base_url`).
///
/// Precedence: DSL `server { app_url "…" }` (passed as `dsl_app_url`) → env
/// `CRONIQ_APP_URL` → `None`. `None` means "not configured", and the link base
/// is then derived per-request from the forwarded / `Host` headers (see
/// `croniq_server::api::resolve_link_base`). Blank values are ignored and
/// surrounding whitespace trimmed; trailing slashes are tolerated (the link
/// builders trim them).
fn resolve_app_base_url(dsl_app_url: Option<&str>) -> Option<String> {
    if let Some(u) = dsl_app_url.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(u.to_string());
    }
    match std::env::var("CRONIQ_APP_URL") {
        Ok(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    }
}

/// Render a load failure as a critical `doctor` finding and exit non-zero.
///
/// `doctor` is documented as a pre-deploy gate, so a Croniqfile that cannot be
/// loaded at all has to be reported in the same shape as every other finding —
/// and must never exit 0 (issue #402).
fn report_doctor_load_failure(path: &Path, err: &croniq_server::loader::LoadError) -> ! {
    println!("[CRITICAL] {} cannot be loaded", path.display());
    for line in format!("{err}").lines() {
        println!("    {line}");
    }
    println!();
    println!("1 finding(s) (1 critical). Address the items above to resolve.");
    std::process::exit(1);
}

/// `croniq-server doctor` — print a configuration health report and exit.
///
/// Offline preflight: runs the same checks surfaced at boot and via
/// `GET /v1/system/diagnostics`, but from the loaded Croniqfile + env only
/// (no server, DB, or ports). Exits non-zero on any `Critical` finding so it
/// can gate a deploy.
///
/// `refresh_cookie_error` is why `CRONIQ_REFRESH_COOKIE` did not resolve, if it
/// did not. It is env-only and stops the boot, so it is reported here rather
/// than by `run_diagnostics`, which a running server (whose name is by then
/// known to be valid) shares.
fn run_doctor(
    rt: &croniq_config::compile::RuntimeConfig,
    refresh_cookie_error: Option<String>,
) -> Result<()> {
    use croniq_server::diagnostics::{
        Diagnostic, DiagnosticsInput, RuntimeFacts, Severity, retention_configured, run_diagnostics,
    };

    let smtp_feature = croniq_server::email::smtp_feature_compiled();
    let smtp_configured = croniq_server::email::smtp_configured(rt.smtp.as_ref());
    let input = DiagnosticsInput::from_runtime(RuntimeFacts {
        app_base_url_configured: resolve_app_base_url(rt.server.app_url.as_deref()).is_some(),
        // Offline approximation of build_from_dsl_and_env(): a real transport
        // needs the `smtp` feature compiled AND a usable config (URL or host
        // + from) from the Croniqfile smtp{} block or CRONIQ_SMTP_* env.
        email_delivery_active: smtp_feature && smtp_configured,
        totp_enforced: resolve_require_totp(rt),
        retention_configured: retention_configured(rt),
        // No live store offline → the checks that read stored rows are skipped.
        store: None,
        jwt_secret: None,
        previous_jwt_secret: None,
    });

    let mut findings = run_diagnostics(&input);
    if let Some(err) = refresh_cookie_error {
        findings.insert(
            0,
            Diagnostic {
                id: "auth.refresh_cookie",
                severity: Severity::Critical,
                title: "CRONIQ_REFRESH_COOKIE is not a usable cookie name".to_string(),
                detail: format!("{err}. The server refuses to start with it."),
                remedy: Some(
                    "Unset CRONIQ_REFRESH_COOKIE to use the default `croniq_refresh`, or set \
                     it to letters, digits and !#$%&'*+-.^_`|~ without a __Host- or \
                     __Secure- prefix."
                        .to_string(),
                ),
            },
        );
    }
    if findings.is_empty() {
        println!("[OK] croniq configuration looks healthy — no findings.");
        return Ok(());
    }

    let mut criticals = 0usize;
    for d in &findings {
        let label = match d.severity {
            Severity::Critical => {
                criticals += 1;
                "CRITICAL"
            }
            Severity::Warning => "WARNING",
            Severity::Info => "INFO",
        };
        println!("[{label}] {}", d.title);
        println!("    {}", d.detail);
        if let Some(remedy) = &d.remedy {
            println!("    fix: {remedy}");
        }
        println!();
    }
    println!(
        "{} finding(s) ({} critical). Address the items above to resolve.",
        findings.len(),
        criticals
    );
    if criticals > 0 {
        std::process::exit(1);
    }
    Ok(())
}

/// Resolve the effective `require_totp` flag (enforced 2FA).
///
/// Precedence (highest first): DSL `auth { totp { required bool } }` → env
/// `CRONIQ_REQUIRE_TOTP` → default `false`.
///
/// Mirror-image of [`resolve_password_login_enabled`]'s conservatism: only
/// the explicit truthy set turns enforcement on. Anything unrecognised
/// (typo, empty, garbage) leaves it OFF — accidentally enabling enforcement
/// would lock out every account that hasn't enrolled yet.
fn resolve_require_totp(rt: &croniq_config::compile::RuntimeConfig) -> bool {
    if let Some(v) = rt.auth.totp.required {
        return v;
    }
    match std::env::var("CRONIQ_REQUIRE_TOTP").ok() {
        Some(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "on" | "1"
        ),
        None => false,
    }
}

/// The persistence backend selected by `server { db … }` / `CRONIQ_DB`.
///
/// SQLite (the default) is always available. PostgreSQL is available when the
/// binary is built with `--features postgres`: the server drives the
/// synchronous `croniq-store` `PgStore` on a dedicated OS thread (via
/// `croniq_store::pg_actor::PgStoreHandle`) so the driver's internal `block_on`
/// never runs inside croniq-server's `#[tokio::main]` runtime — which would
/// otherwise panic ("Cannot start a runtime from within a runtime"). On a build
/// *without* that feature, a `postgres://…` DSN is rejected at boot rather than
/// silently opening SQLite.
enum DbBackend {
    /// Embedded SQLite under `--data-dir` (the default).
    Sqlite,
    /// A `postgres://…` / `postgresql://…` DSN. Served by
    /// `croniq_store::pg_actor::PgStoreHandle` on `--features postgres` builds;
    /// rejected at boot otherwise.
    Postgres,
}

/// Resolve the effective DB spec. Precedence (highest first): the `CRONIQ_DB`
/// env var → the Croniqfile `server { db … }` value → the default `sqlite`.
/// A blank value at any level falls through to the next.
fn resolve_db_spec(server_db: &str) -> String {
    if let Ok(s) = std::env::var("CRONIQ_DB") {
        let s = s.trim();
        if !s.is_empty() {
            return s.to_string();
        }
    }
    let s = server_db.trim();
    if s.is_empty() {
        "sqlite".to_string()
    } else {
        s.to_string()
    }
}

/// Classify a resolved DB spec into a [`DbBackend`], or fail with a clear
/// message. Deliberately strict: an unknown value is an error rather than a
/// silent fall-back to SQLite, so a typo (`postgress://…`), a different engine
/// (`mysql://…`), or a bare path never masquerade as a working config.
fn classify_db_backend(spec: &str) -> Result<DbBackend> {
    let s = spec.trim();
    if s.eq_ignore_ascii_case("sqlite") {
        Ok(DbBackend::Sqlite)
    } else if s.starts_with("postgres://") || s.starts_with("postgresql://") {
        Ok(DbBackend::Postgres)
    } else {
        anyhow::bail!(
            "unrecognised `server {{ db … }}` value {s:?} (or CRONIQ_DB): expected \
             `sqlite` or a `postgres://…` / `postgresql://…` connection string"
        )
    }
}

/// Open the persistence store selected by `server_db` (resolved together with
/// the `CRONIQ_DB` env var). SQLite creates `<data_dir>/croniq.db`. A Postgres
/// DSN connects via [`croniq_store::pg_actor::PgStoreHandle`] on a
/// `--features postgres` build, and is rejected at boot otherwise (see
/// [`DbBackend`]). An unknown backend is always a hard error, never a silent
/// fall-back to SQLite.
fn open_store(server_db: &str, data_dir: &std::path::Path) -> Result<DynStore> {
    let spec = resolve_db_spec(server_db);
    match classify_db_backend(&spec)? {
        DbBackend::Sqlite => {
            std::fs::create_dir_all(data_dir)?;
            let db_path = data_dir.join("croniq.db");
            tracing::info!(backend = "sqlite", path = %db_path.display(), "opening store");
            Ok(sqlite_store(SqliteStore::open(&db_path).with_context(
                || format!("failed to open database at {}", db_path.display()),
            )?))
        }
        DbBackend::Postgres => open_postgres_store(&spec),
    }
}

/// Connect to PostgreSQL. On a `--features postgres` build this drives the
/// synchronous `PgStore` on a dedicated OS thread (so its internal `block_on`
/// never runs inside the async runtime); on a build without the feature it is a
/// hard boot error rather than a silent SQLite fall-back.
#[cfg(feature = "postgres")]
fn open_postgres_store(spec: &str) -> Result<DynStore> {
    tracing::info!(backend = "postgres", "opening store");
    let handle = croniq_store::pg_actor::PgStoreHandle::connect(spec)
        .map_err(|e| anyhow::anyhow!("failed to connect to PostgreSQL: {e}"))?;
    Ok(croniq_server::store::pg_store(handle))
}

#[cfg(not(feature = "postgres"))]
fn open_postgres_store(_spec: &str) -> Result<DynStore> {
    anyhow::bail!(
        "refusing to start: `server {{ db postgres://… }}` (or CRONIQ_DB) selects \
         PostgreSQL, but this croniq-server binary was built without the `postgres` \
         feature. Rebuild with `--features postgres` (the official Docker image and \
         release binaries include it), or use `db sqlite` (embedded, the default)."
    )
}

#[cfg(test)]
mod demo_bind_tests {
    use super::{DemoBind, demo_bind_verdict};
    use std::net::SocketAddr;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn demo_mode_refuses_every_non_loopback_bind() {
        // The default `--listen :4000` resolves to 0.0.0.0, which is exactly
        // the case that put admin/demo-admin on the network (issue #431).
        for a in ["0.0.0.0:4000", "192.168.1.10:4000", "[::]:4000"] {
            assert_eq!(
                demo_bind_verdict(true, false, &addr(a)),
                DemoBind::Refused,
                "{a} must be refused in demo mode"
            );
        }
    }

    #[test]
    fn demo_mode_allows_loopback() {
        for a in ["127.0.0.1:4000", "[::1]:4000"] {
            assert_eq!(demo_bind_verdict(true, false, &addr(a)), DemoBind::Allowed);
        }
    }

    #[test]
    fn container_bind_is_allowed_but_flagged() {
        // A container must bind 0.0.0.0 for a published port to reach it;
        // exposure is decided by the host-side publish instead.
        assert_eq!(
            demo_bind_verdict(true, true, &addr("0.0.0.0:4000")),
            DemoBind::AllowedInContainer
        );
    }

    #[test]
    fn non_demo_servers_are_untouched() {
        assert_eq!(
            demo_bind_verdict(false, false, &addr("0.0.0.0:4000")),
            DemoBind::Allowed
        );
    }
}

#[cfg(test)]
mod app_base_url_tests {
    use super::resolve_app_base_url;

    /// Serialise env mutation: cargo runs tests in parallel and
    /// `CRONIQ_APP_URL` is process-global, so concurrent set/remove would
    /// race. Each test holds this guard for its whole body.
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        use std::sync::{Mutex, OnceLock};
        static M: OnceLock<Mutex<()>> = OnceLock::new();
        match M.get_or_init(|| Mutex::new(())).lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    #[test]
    fn none_when_unset() {
        let _g = env_guard();
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(resolve_app_base_url(None), None);
    }

    #[test]
    fn reads_env_override() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_APP_URL", "https://croniq.example.com") };
        let url = resolve_app_base_url(None);
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(url, Some("https://croniq.example.com".to_string()));
    }

    #[test]
    fn blank_env_is_none() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_APP_URL", "   ") };
        let url = resolve_app_base_url(None);
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(url, None);
    }

    #[test]
    fn trims_surrounding_whitespace() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_APP_URL", "  https://app.example  ") };
        let url = resolve_app_base_url(None);
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(url, Some("https://app.example".to_string()));
    }

    #[test]
    fn dsl_app_url_beats_env() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_APP_URL", "https://env.example") };
        let url = resolve_app_base_url(Some("https://dsl.example"));
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(url, Some("https://dsl.example".to_string()));
    }

    #[test]
    fn blank_dsl_falls_through_to_env() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_APP_URL", "https://env.example") };
        let url = resolve_app_base_url(Some("   "));
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(url, Some("https://env.example".to_string()));
    }

    #[test]
    fn dsl_value_is_trimmed() {
        let _g = env_guard();
        unsafe { std::env::remove_var("CRONIQ_APP_URL") };
        assert_eq!(
            resolve_app_base_url(Some("  https://dsl.example  ")),
            Some("https://dsl.example".to_string())
        );
    }
}

#[cfg(test)]
mod db_backend_tests {
    use super::{DbBackend, classify_db_backend, resolve_db_spec};

    /// Serialise env mutation: `CRONIQ_DB` is process-global and cargo runs
    /// tests in parallel, so concurrent set/remove would race.
    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        use std::sync::{Mutex, OnceLock};
        static M: OnceLock<Mutex<()>> = OnceLock::new();
        match M.get_or_init(|| Mutex::new(())).lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    #[test]
    fn defaults_to_sqlite_when_blank() {
        let _g = env_guard();
        unsafe { std::env::remove_var("CRONIQ_DB") };
        assert_eq!(resolve_db_spec(""), "sqlite");
        assert_eq!(resolve_db_spec("   "), "sqlite");
        assert_eq!(resolve_db_spec("sqlite"), "sqlite");
    }

    #[test]
    fn env_overrides_dsl() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_DB", "postgres://h/db") };
        let spec = resolve_db_spec("sqlite");
        unsafe { std::env::remove_var("CRONIQ_DB") };
        assert_eq!(spec, "postgres://h/db");
    }

    #[test]
    fn blank_env_falls_through_to_dsl() {
        let _g = env_guard();
        unsafe { std::env::set_var("CRONIQ_DB", "   ") };
        let spec = resolve_db_spec("postgresql://dsl/db");
        unsafe { std::env::remove_var("CRONIQ_DB") };
        assert_eq!(spec, "postgresql://dsl/db");
    }

    #[test]
    fn classify_accepts_sqlite_and_postgres() {
        assert!(matches!(
            classify_db_backend("sqlite").unwrap(),
            DbBackend::Sqlite
        ));
        // Case-insensitive keyword.
        assert!(matches!(
            classify_db_backend("SQLite").unwrap(),
            DbBackend::Sqlite
        ));
        assert!(matches!(
            classify_db_backend("postgres://u:p@h:5432/db").unwrap(),
            DbBackend::Postgres
        ));
        assert!(matches!(
            classify_db_backend("postgresql://h/db").unwrap(),
            DbBackend::Postgres
        ));
    }

    #[test]
    fn classify_rejects_unknown() {
        // A different engine, a typo'd scheme, and a bare path all error
        // rather than silently opening SQLite.
        assert!(classify_db_backend("mysql://h/db").is_err());
        assert!(classify_db_backend("postgress://typo").is_err());
        assert!(classify_db_backend("/var/lib/croniq/croniq.db").is_err());
        assert!(classify_db_backend("").is_err());
    }
}
