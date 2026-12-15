//! Semantic validation of a parsed Croniqfile AST.

use crate::ast::*;
use crate::calendar_args;
use crate::compile::JobPriority;
use miette::SourceSpan;
use std::collections::HashSet;

/// Validation diagnostic severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A validation diagnostic.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub span: SourceSpan,
}

/// The longest job key, in Unicode scalar values (`char`s, not bytes).
///
/// The bound is the runner SDKs': every one of them refuses a work assignment
/// whose `job_key` is empty, longer than this or carries a control character
/// (`sdks/dotnet/src/Croniq.Runner.Sdk/Internal/IdentifierGuard.cs` and its
/// siblings, conformance case 13). A key past it can be scheduled but never
/// run.
pub const MAX_JOB_KEY_CHARS: usize = 256;

/// What is wrong with `key` as a job key, or `None` when nothing is.
///
/// The rule the API enforces on every write (`croniq_scheduler::input::
/// check_job_key`), kept here so the Croniqfile validator applies the same
/// one: non-empty, at most [`MAX_JOB_KEY_CHARS`] scalar values, no control
/// character (`char::is_control`: C0, DEL and C1, so CR, LF and the ESC that
/// starts an ANSI sequence), and no leading or trailing whitespace. The last
/// one goes beyond the SDK guards: such a key runs, but it is
/// indistinguishable from its trimmed twin in every list and log line.
///
/// It does not require the DSL grammar `namespace:name[:variant]`: the API
/// has always accepted other shapes, and an interior space is fine.
pub fn job_key_problem(key: &str) -> Option<JobKeyProblem> {
    if key.is_empty() {
        Some(JobKeyProblem::Empty)
    } else if key.chars().nth(MAX_JOB_KEY_CHARS).is_some() {
        Some(JobKeyProblem::TooLong)
    } else if key.chars().any(char::is_control) {
        Some(JobKeyProblem::ControlCharacter)
    } else if key.starts_with(char::is_whitespace) || key.ends_with(char::is_whitespace) {
        Some(JobKeyProblem::SurroundingWhitespace)
    } else {
        None
    }
}

/// The first rule of [`job_key_problem`] a key breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKeyProblem {
    Empty,
    TooLong,
    ControlCharacter,
    SurroundingWhitespace,
}

impl JobKeyProblem {
    /// The predicate of a sentence whose subject is the key.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Empty => "is empty",
            Self::TooLong => "is longer than 256 characters",
            Self::ControlCharacter => "contains a control character",
            Self::SurroundingWhitespace => "starts or ends with whitespace",
        }
    }

    /// Whether the runner SDKs refuse an assignment carrying such a key, so
    /// that a job named so can never run.
    pub fn runners_refuse(self) -> bool {
        self != Self::SurroundingWhitespace
    }
}

/// Which checks [`validate_with`] runs. Every field defaults to "on"; a caller
/// only ever turns a check *off* because it enforces that rule itself.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Check `calendar { }` rule arguments and job `calendar` references.
    ///
    /// The server's loader turns this off because it owns both outcomes: a
    /// calendar whose rules don't compile, and a reference that resolves to no
    /// calendar (DSL or store-registered), fail *per job* — the job loads
    /// paused with a `config_faults` entry under `policy { strict_calendars }`
    /// (issue #361). Left on, either condition would abort the whole boot
    /// instead of pausing the jobs that depend on it.
    ///
    /// Duplicate calendar *names* are checked regardless: nothing downstream
    /// reports them, and one definition silently wins.
    pub check_calendars: bool,
    /// Check a job's time values: the job-level `window`, the `not_before` /
    /// `not_after` schedule options and the `once at` datetime.
    ///
    /// The server's loader turns this off for the same reason as
    /// `check_calendars`: it parses the same values with the same functions
    /// ([`crate::job_bounds`]) and pauses just the affected job with a
    /// `config_faults` entry, instead of letting one bad date abort the boot
    /// for every other job (review 2026-10-24, D-8 / F-5).
    pub check_job_times: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            check_calendars: true,
            check_job_times: true,
        }
    }
}

/// Validate a Croniqfile AST, returning errors and warnings.
pub fn validate(ast: &Croniqfile) -> Vec<Diagnostic> {
    validate_with(ast, Options::default())
}

/// [`validate`] with individual checks disabled — see [`Options`].
pub fn validate_with(ast: &Croniqfile, opts: Options) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    let mut job_keys = HashSet::new();
    let mut calendar_names = HashSet::new();
    let mut group_names = HashSet::new();

    // First pass: collect calendar names
    for item in &ast.items {
        if let Item::Calendar(cal) = item
            && !calendar_names.insert(cal.name.value.clone())
        {
            diags.push(Diagnostic {
                severity: Severity::Error,
                message: format!("duplicate calendar name '{}'", cal.name.value),
                span: cal.name.span.into(),
            });
        }
    }

    // Same pass for concurrency-group names (issue #546), and for the same
    // reason as calendars: `compile` keeps the first block on a duplicate, so
    // without this the second declaration is silently dropped — and a group is
    // exactly the kind of invariant nobody re-reads once it looks green. The
    // name set also backs the reference check on each job below. Collected
    // regardless of `check_calendars`: a group is resolved entirely inside the
    // Croniqfile, so unlike a calendar it can never come from the store.
    for item in &ast.items {
        if let Item::ConcurrencyGroup(group) = item
            && !group_names.insert(group.name.value.clone())
        {
            diags.push(Diagnostic {
                severity: Severity::Error,
                message: format!("duplicate concurrency_group name '{}'", group.name.value),
                span: group.name.span.into(),
            });
        }
    }

    // Alert channel names, from every `alerts { }` block, so a rule's
    // `channels` can be checked wherever the channel is declared. A file with
    // `import`s is not checked for dangling references: the channel may live
    // in an imported file. `croniq validate` and the server inline imports
    // first (`import::parse_file_resolved`), so this only spares callers that
    // validate a single text — the dashboard's and the generator's editors.
    let alert_channels: HashSet<String> = ast
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Alerts(a) => Some(a),
            _ => None,
        })
        .flat_map(|a| &a.sub_blocks)
        .filter(|sb| sb.name.value == "channel")
        .filter_map(|sb| sb.qualifier.as_ref().map(|q| q.value.clone()))
        .collect();
    let check_channel_refs = !ast.items.iter().any(|i| matches!(i, Item::Import(_)));

    // Unknown / removed directive keys and sub-block names in the
    // operator-facing blocks (`server { }`, `pull_api { }`, …). Kept in its own
    // module because it is table-driven rather than rule-driven (issue #403).
    crate::block_directives::validate_blocks(ast, &mut diags);

    // Running `defaults { execution_mode … }` baseline. Tracked in item order
    // so per-job ephemeral detection matches compile_job: a defaults block only
    // affects jobs declared after it, and later blocks/directives win.
    let mut default_ephemeral = false;
    // Same item-order tracking for `defaults { timezone … }` — a job declared
    // before the block does not inherit it, so the UTC warning below must not
    // consider it covered (issue #427).
    let mut default_timezone = false;
    // Same for `defaults { retry … }`, and the queued jobs that inherit the
    // built-in retry policy because neither they nor a `defaults` block above
    // them declare one — reported once per file below (issue #983).
    let mut default_retry = false;
    let mut implicit_retry: Vec<&JobBlock> = Vec::new();
    // Jobs, calendars and imports seen so far — what a later `defaults { }`
    // does not reach (review 2026-10-24, F-15).
    let mut declared_before_defaults = 0usize;

    // Second pass: validate everything
    for item in &ast.items {
        if matches!(item, Item::Job(_) | Item::Calendar(_) | Item::Import(_)) {
            declared_before_defaults += 1;
        }
        match item {
            Item::Defaults(def) => {
                // `defaults { }` applies to what is declared *after* it, while
                // `vars { }` and `concurrency_group` are file-wide. An
                // `import ./calendars.croniq` above `defaults { timezone … }`
                // left the imported calendars on UTC with nothing said.
                if declared_before_defaults > 0 {
                    diags.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "`defaults {{ }}` applies only to jobs, calendars and imports declared \
                             after it; {declared_before_defaults} above it do not inherit it — \
                             move it to the top of the file"
                        ),
                        span: def.span.into(),
                    });
                }
                validate_duration_directives(&def.directives, &mut diags);
                validate_priority_directives(&def.directives, &mut diags);
                default_retry |= declares_retry(&def.directives);
                for dob in &def.directives {
                    if let DirectiveOrBlock::Directive(dir) = dob {
                        match dir.key.value.as_str() {
                            "execution_mode" => {
                                if let Some(arg) = dir.args.first() {
                                    default_ephemeral = arg.value == "ephemeral";
                                }
                            }
                            "timezone" => {
                                default_timezone = validate_timezone_value(dir, &mut diags);
                            }
                            _ => {}
                        }
                    }
                }
            }
            Item::Job(job) => {
                // Unique job keys
                if !job_keys.insert(job.key.raw.clone()) {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!("duplicate job key '{}'", job.key.raw),
                        span: job.key.span.into(),
                    });
                }

                // A quoted key can hold what the API refuses: an escaped
                // newline, surrounding blanks, any length. A warning rather
                // than an error, as the loader treats a single bad job: one
                // such key must not stop every other job from loading on an
                // upgrade. Runners refuse the length and control-character
                // cases on every assignment, so that job fails each run until
                // it is renamed.
                if let Some(problem) = job_key_problem(&job.key.raw) {
                    let head: String = job.key.raw.chars().take(100).collect();
                    let more = if head.len() < job.key.raw.len() {
                        "…"
                    } else {
                        ""
                    };
                    let consequence = if problem.runners_refuse() {
                        "runners refuse it on every assignment, so the job cannot run"
                    } else {
                        "the API would refuse it"
                    };
                    diags.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "job key {head:?}{more} {}: {consequence} — rename it",
                            problem.describe()
                        ),
                        span: job.key.span.into(),
                    });
                }

                // Every key segment must be non-empty: the parser splits on
                // `:` and accepted `job :x` / `job a::b` (review 2026-10-24,
                // F-16).
                if job.key.namespace.is_empty()
                    || job.key.name.is_empty()
                    || job.key.variant.as_deref() == Some("")
                {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "job key '{}' has an empty segment — write `namespace:name` or \
                             `namespace:name:variant`",
                            job.key.raw
                        ),
                        span: job.key.span.into(),
                    });
                }

                // Job must have a schedule
                if job.schedule.is_none() {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!("job '{}' has no schedule", job.key.raw),
                        span: job.key.span.into(),
                    });
                }

                // Validate schedule calendar references
                if let Some(ref sched) = job.schedule
                    && opts.check_calendars
                {
                    for opt in &sched.options {
                        if opt.key.value == "calendar" {
                            for arg in &opt.args {
                                if !arg.is_placeholder && !calendar_names.contains(&arg.value) {
                                    diags.push(Diagnostic {
                                        severity: Severity::Error,
                                        message: format!(
                                            "calendar '{}' referenced in job '{}' is not defined",
                                            arg.value, job.key.raw
                                        ),
                                        span: arg.span.into(),
                                    });
                                }
                            }
                        }
                    }
                }

                // Validate time in schedule
                if let Some(ref sched) = job.schedule {
                    validate_schedule_kind(sched, &mut diags);
                }

                // `window`, `not_before`, `not_after`, `once at` (D-8 / F-5)
                if opts.check_job_times {
                    for (span, err) in job_time_errors(job) {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: err,
                            span: span.into(),
                        });
                    }
                }

                // Timezone values + the UTC-default warning (issues #426, #427)
                validate_timezone(job, default_timezone, &mut diags);

                // Validate runner constraints
                validate_runner_constraints(job, &mut diags);

                // `timeout` / `queue_ttl` must read as a duration (issue #792)
                validate_duration_directives(&job.directives, &mut diags);

                // `priority low|normal|high` (issue #819)
                validate_priority_directives(&job.directives, &mut diags);

                // Validate singleton / max_concurrent (issue #278, #302) and
                // the shared-budget reference (issue #546)
                validate_concurrency(job, default_ephemeral, &group_names, &mut diags);

                // Ephemeral executions are never retried, so the built-in
                // policy only matters for queued jobs.
                if !default_retry
                    && !declares_retry(&job.directives)
                    && !job_is_ephemeral(job, default_ephemeral)
                {
                    implicit_retry.push(job);
                }
            }
            // Falls through to the catch-all when the caller owns calendar
            // failures itself — see `Options::check_calendars`.
            Item::Calendar(cal) if opts.check_calendars => {
                validate_calendar(cal, default_timezone, &mut diags);
            }
            Item::ConcurrencyGroup(group) => {
                validate_concurrency_group(group, &mut diags);
            }
            Item::Alerts(alerts) => {
                validate_alerts(alerts, &alert_channels, check_channel_refs, &mut diags);
            }
            _ => {}
        }
    }

    if let Some(first) = implicit_retry.first() {
        diags.push(implicit_retry_warning(&implicit_retry, first));
    }

    diags
}

/// Whether `directives` hold a `retry { … }` block.
fn declares_retry(directives: &[DirectiveOrBlock]) -> bool {
    directives
        .iter()
        .any(|dob| matches!(dob, DirectiveOrBlock::Block(b) if b.name.value == "retry"))
}

/// One warning for every queued job that falls back to the built-in retry
/// policy, anchored at the first of them. A job without `retry` used to be
/// retried three times with nothing in the file or the docs saying so, which
/// surprised jobs with a non-idempotent side effect (issue #983). One
/// `defaults { retry … }` silences it, so it is per file rather than per job.
fn implicit_retry_warning(jobs: &[&JobBlock], first: &JobBlock) -> Diagnostic {
    const NAMED: usize = 3;
    let built_in = crate::compile::RetryConfig::default();
    let mut keys: Vec<String> = jobs
        .iter()
        .take(NAMED)
        .map(|j| format!("'{}'", j.key.raw))
        .collect();
    if jobs.len() > NAMED {
        keys.push(format!("and {} more", jobs.len() - NAMED));
    }
    let (subject, verb) = if jobs.len() == 1 {
        ("job".to_string(), "declares")
    } else {
        (format!("{} jobs", jobs.len()), "declare")
    };
    Diagnostic {
        severity: Severity::Warning,
        message: format!(
            "{subject} {} {verb} no `retry`, and no `defaults {{ }}` above declares one: a \
             failed run is retried with the built-in policy ({} {{ max_attempts {}; base {}; cap {}; jitter \
             {} }}); declare `retry` in `defaults {{ }}` to make it explicit, or `retry none {{ }}` \
             for a single attempt",
            keys.join(", "),
            built_in.strategy,
            built_in.max_attempts,
            built_in.base.as_deref().unwrap_or_default(),
            built_in.cap.as_deref().unwrap_or_default(),
            built_in.jitter.unwrap_or_default(),
        ),
        span: first.key.span.into(),
    }
}

/// Every time value of `job` that the server could not apply as written: the
/// job-level `window`, the `not_before` / `not_after` schedule options and the
/// `once at` datetime, each parsed with the function the loader uses
/// ([`crate::job_bounds`]).
///
/// The loader used to read all four with `.ok()`: a `not_after "2026-12-31"`
/// (no time, no offset) ran forever, a `window 8:00-18:00` ran around the
/// clock, both with a green `validate` (review 2026-10-24, D-8 / F-5).
/// Placeholder values resolve at compile time and are not checked here.
///
/// Public so the server's loader reports exactly what `croniq validate` does.
pub fn job_time_errors(job: &JobBlock) -> Vec<(crate::lexer::Span, String)> {
    let mut errors = Vec::new();
    let mut check =
        |dir: &Directive, parse: fn(&str) -> Result<(), String>| match dir.args.as_slice() {
            [arg] if arg.is_placeholder => {}
            [arg] => {
                if let Err(e) = parse(&arg.value) {
                    errors.push((arg.span, e));
                }
            }
            _ => errors.push((
                dir.span,
                format!(
                    "`{}` takes exactly one value, got {}",
                    dir.key.value,
                    dir.args.len()
                ),
            )),
        };
    for dob in &job.directives {
        if let DirectiveOrBlock::Directive(dir) = dob
            && dir.key.value == "window"
        {
            check(dir, |s| crate::job_bounds::parse_job_window(s).map(|_| ()));
        }
    }
    if let Some(sched) = &job.schedule {
        for opt in &sched.options {
            if matches!(opt.key.value.as_str(), "not_before" | "not_after") {
                check(opt, |s| crate::job_bounds::parse_bound(s).map(|_| ()));
            }
        }
        if let ScheduleKind::Once { at } = &sched.kind
            && !at.is_placeholder
            && let Err(e) = crate::job_bounds::parse_once_at(&at.value)
        {
            errors.push((at.span, e));
        }
    }
    errors
}

fn validate_schedule_kind(sched: &ScheduleNode, diags: &mut Vec<Diagnostic>) {
    match &sched.kind {
        ScheduleKind::Interval { count, unit } => {
            // Warn when the interval is shorter than the default long-poll
            // timeout (30 s). Jobs scheduled faster than runners poll will be
            // delayed to the next poll cycle, introducing jitter.
            let seconds = match unit {
                IntervalUnit::Seconds => *count,
                IntervalUnit::Minutes => count.saturating_mul(60),
                IntervalUnit::Hours => count.saturating_mul(3600),
            };
            if seconds < 30 {
                diags.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "interval of {}s is shorter than the default runner poll cycle (30s); \
                         executions may be delayed by up to one poll period",
                        seconds
                    ),
                    span: sched.span.into(),
                });
            }
            if *count == 0 {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    message: "interval count must be greater than zero".into(),
                    span: sched.span.into(),
                });
            }
            // `u32` saturates near 136 years; compare in `u64`. Past the cap
            // the scheduler cannot build the schedule (review 2026-12-15).
            let exact = u64::from(*count)
                * match unit {
                    IntervalUnit::Seconds => 1,
                    IntervalUnit::Minutes => 60,
                    IntervalUnit::Hours => 3600,
                };
            if exact > crate::schedule::MAX_INTERVAL_SECONDS {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    message: "interval must not be longer than 10 years; a job that fires that rarely is a `once at …` schedule"
                        .into(),
                    span: sched.span.into(),
                });
            }
        }
        ScheduleKind::Weekdays { .. } => {}
        ScheduleKind::Monthly { .. } => {}
        _ => {}
    }
}

/// Check one `timezone` directive's value and report whether it declares a zone
/// at all.
///
/// The return value is "an operator wrote a zone here", not "the zone is
/// valid" — an invalid zone already has its own error, and stacking the
/// #427 UTC warning on top of it would just be noise.
///
/// Placeholder values (`{vars.tz}`, `{env.TZ}`) resolve at compile time, so
/// they count as declared and are not checked here.
/// `timeout` / `queue_ttl` in a job or `defaults` block must read as one
/// duration: compact (`4h`, `90s`, bare seconds) or verbose (`4 hours`).
///
/// Anything else used to compile to *something*: the first argument alone,
/// so `timeout 4 hours` became four seconds before #792 taught the compiler
/// the verbose form, and an unparseable `timeout 5min` fell back to the
/// built-in default at run time. Either way the job ran under a timeout
/// nobody wrote, and the stale-claim reaper judged it by that.
fn validate_duration_directives(directives: &[DirectiveOrBlock], diags: &mut Vec<Diagnostic>) {
    for dob in directives {
        let DirectiveOrBlock::Directive(dir) = dob else {
            continue;
        };
        let key = dir.key.value.as_str();
        if !matches!(key, "timeout" | "queue_ttl") {
            continue;
        }
        if dir.args.iter().any(|a| a.is_placeholder) {
            continue;
        }
        let words: Vec<&str> = dir.args.iter().map(|a| a.value.as_str()).collect();
        let readable =
            reads_as_duration(&words) || (key == "queue_ttl" && words.as_slice() == ["none"]);
        if !readable {
            diags.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "`{key} {}` is not a duration — write e.g. `{key} 4h` or `{key} 4 hours` \
                     (units: ms, s, m, h, d, or bare seconds)",
                    words.join(" ")
                ),
                span: dir.span.into(),
            });
        }
    }
}

/// `priority` in a job or `defaults` block must name one of the three levels
/// (issue #819).
///
/// The compiler keeps the inherited level on anything else, so without this a
/// `priority urgent` would compile green and silently dispatch as `normal` —
/// the one outcome the operator wrote the directive to avoid.
fn validate_priority_directives(directives: &[DirectiveOrBlock], diags: &mut Vec<Diagnostic>) {
    for dob in directives {
        let DirectiveOrBlock::Directive(dir) = dob else {
            continue;
        };
        if dir.key.value != "priority" || dir.args.iter().any(|a| a.is_placeholder) {
            continue;
        }
        let words: Vec<&str> = dir.args.iter().map(|a| a.value.as_str()).collect();
        let valid = matches!(words.as_slice(), [value] if JobPriority::parse(value).is_some());
        if !valid {
            diags.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "`priority {}` is not a priority — write one of: {} (default: normal)",
                    words.join(" "),
                    JobPriority::VALUES.join(", ")
                ),
                span: dir.span.into(),
            });
        }
    }
}

/// One duration, compact (`4h`, `90s`, bare seconds) or verbose (`4 hours`) —
/// what `compile::duration_arg` turns into a compact value.
fn reads_as_duration(words: &[&str]) -> bool {
    match words {
        [value] => is_compact_duration(value),
        [count, unit] => {
            count.parse::<u64>().is_ok() && crate::compile::verbose_duration_unit(unit).is_some()
        }
        _ => false,
    }
}

/// `<n>`, `<n>ms`, `<n>s`, `<n>m`, `<n>h` or `<n>d` — the grammar of
/// `croniq_execution::retry::parse_duration_checked`, which this crate does
/// not depend on.
fn is_compact_duration(value: &str) -> bool {
    let digits = ["ms", "s", "m", "h", "d"]
        .iter()
        .find_map(|unit| value.strip_suffix(unit))
        .unwrap_or(value);
    !digits.is_empty() && digits.parse::<u64>().is_ok()
}

fn validate_timezone_value(dir: &Directive, diags: &mut Vec<Diagnostic>) -> bool {
    // A bare `timezone` is a forgotten argument, not "no zone": it used to
    // compile to `None` and override an inherited zone with UTC, silently
    // (review 2026-10-24, F-4; ADR-0007 "never a silent fallback").
    let Some(arg) = dir.args.first() else {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: "`timezone` needs a zone name, e.g. `timezone Europe/Vienna`".into(),
            span: dir.span.into(),
        });
        return false;
    };
    if arg.is_placeholder {
        return true;
    }
    if let Err(err) = crate::timezone::parse(&arg.value) {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: err.to_string(),
            span: arg.span.into(),
        });
    }
    true
}

/// Timezone diagnostics for one job (issues #426 and #427):
///
/// 1. every `timezone` value the job can carry — the schedule option, the
///    job-level directive — must name a real IANA zone;
/// 2. a job whose fire times are *wall-clock* and that has no effective zone
///    from anywhere gets a warning that it will run in UTC.
///
/// `default_timezone` is whether a `defaults { timezone … }` block declared
/// **before** this job set one, matching how `compile_job` inherits it.
///
/// What counts as wall-clock, and why the list is exactly this:
///
/// - `every day|<weekday>|<n>th of month at HH:MM` — the local time is
///   resolved in the trigger's zone, so the zone moves the fire.
/// - a job-level `window HH:MM..HH:MM` — the gate is evaluated in the *job's*
///   zone (`Trigger::gate_allows` localizes with `Trigger.timezone`), so an
///   interval job with a window is zone-sensitive even though its schedule is
///   not.
/// - **not** `every N seconds|minutes|hours`: interval arithmetic is
///   zone-independent.
/// - **not** `once at <datetime>`: an offset-less `once` value is parsed as UTC
///   by `Schedule::from_ast` and a `timezone` declaration would *not* change
///   it, so telling the operator to declare one would be a false promise.
/// - **not** a referenced `calendar { }`: since #450 its rules are evaluated
///   in the *calendar's* zone, so a missing job zone says nothing about the
///   gate. `validate_calendar` warns about a zone-less calendar itself.
fn validate_timezone(job: &JobBlock, default_timezone: bool, diags: &mut Vec<Diagnostic>) {
    let mut has_timezone = default_timezone;

    // Job-level directive (`timezone Europe/Vienna` in the body, issue #426)
    // and the job-level `window` that makes an interval job zone-sensitive.
    let mut window_span: Option<crate::lexer::Span> = None;
    for dob in &job.directives {
        let DirectiveOrBlock::Directive(d) = dob else {
            continue;
        };
        match d.key.value.as_str() {
            "timezone" => has_timezone |= validate_timezone_value(d, diags),
            "window" => window_span = Some(d.key.span),
            _ => {}
        }
    }

    // Schedule option (`every day at 02:00 { timezone … }`) — the most specific
    // spelling, and the last one compile_job applies.
    if let Some(ref sched) = job.schedule {
        for opt in &sched.options {
            if opt.key.value == "timezone" {
                has_timezone |= validate_timezone_value(opt, diags);
            }
        }
    }

    if has_timezone {
        return;
    }

    let wall_clock_span = match job.schedule.as_ref() {
        Some(sched)
            if matches!(
                sched.kind,
                ScheduleKind::Daily { .. }
                    | ScheduleKind::Weekdays { .. }
                    | ScheduleKind::Monthly { .. }
            ) =>
        {
            Some(sched.span)
        }
        _ => window_span,
    };

    if let Some(span) = wall_clock_span {
        diags.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "job '{}' declares no timezone: wall-clock times are interpreted as UTC; \
                 declare 'timezone' to be explicit — in the job body, in `defaults {{ }}`, \
                 or as a schedule option",
                job.key.raw
            ),
            span: span.into(),
        });
    }
}

/// Diagnostics for one `calendar { }` block.
///
/// Timezone half (issues #427, #450): a calendar's rules are evaluated in the
/// calendar's own zone, resolved `calendar { timezone … }` > `defaults
/// { timezone … }` > UTC. So "this calendar declares no zone" *is* a statement
/// about which zone its rules are compared against, and it earns the same UTC
/// warning a wall-clock job gets. That is why the `has_timezone` hook #427
/// computed and discarded is finished here rather than deleted: before #450
/// the runtime never read the field, so back then it really was measuring the
/// wrong thing.
///
/// `default_timezone` is whether a `defaults { timezone … }` block declared
/// **before** this calendar set one, matching how `compile_calendar` inherits
/// it.
fn validate_calendar(cal: &CalendarBlock, default_timezone: bool, diags: &mut Vec<Diagnostic>) {
    let mut has_timezone = default_timezone;
    for rule in &cal.rules {
        if rule.rule_type.value == "timezone" {
            // Stored as a synthetic Include rule by the parser — same shape as
            // a directive, so the same value check applies.
            let dir = Directive {
                key: rule.rule_type.clone(),
                args: rule.args.clone(),
                span: rule.span,
            };
            has_timezone |= validate_timezone_value(&dir, diags);
        }
    }

    // Every rule kind is zone-sensitive: the date rules pick out days and the
    // `window` rules pick out times, both read off the calendar's local clock.
    // A calendar with no rules allows everything, so it is not.
    if !has_timezone && !cal.rules.is_empty() {
        diags.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "calendar '{}' declares no timezone: its rules are interpreted as UTC, not in \
                 the zone of the jobs that consult it; declare 'timezone' to be explicit — in \
                 the calendar body or in `defaults {{ }}`",
                cal.name.value
            ),
            span: cal.name.span.into(),
        });
    }

    // Rule arguments are checked with the same `calendar_args` parsers the
    // scheduler's compile step uses, so `validate` errors exactly where the
    // loader would reject the calendar (#356). Severity rule: Error ⇔ the
    // loader rejects the rule; Warning ⇔ the loader accepts it but the
    // argument can never match / is silently ignored. Placeholder args
    // resolve at compile time and are skipped.
    for rule in &cal.rules {
        match rule.rule_type.value.as_str() {
            "weekly" => {
                for arg in &rule.args {
                    if arg.is_placeholder {
                        continue;
                    }
                    if let Err(msg) = calendar_args::parse_weekly_arg(&arg.value) {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: msg,
                            span: arg.span.into(),
                        });
                    }
                }
            }
            "window" => {
                if rule.args.is_empty() {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: "window rule requires start and end times".into(),
                        span: rule.span.into(),
                    });
                } else if rule.args.iter().all(|a| !a.is_placeholder) {
                    let values: Vec<String> = rule.args.iter().map(|a| a.value.clone()).collect();
                    if let Err(msg) = calendar_args::parse_window_args(&values) {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: msg,
                            span: rule.span.into(),
                        });
                    }
                }
            }
            "monthly" => {
                for arg in &rule.args {
                    if arg.is_placeholder {
                        continue;
                    }
                    match calendar_args::parse_monthly_arg(&arg.value) {
                        Err(msg) => diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: msg,
                            span: arg.span.into(),
                        }),
                        Ok(day) if !(1..=31).contains(&day) => diags.push(Diagnostic {
                            severity: Severity::Warning,
                            message: format!("day {day} can never match (valid days are 1–31)"),
                            span: arg.span.into(),
                        }),
                        Ok(_) => {}
                    }
                }
            }
            "annual" | "yearly" => {
                for arg in &rule.args {
                    if arg.is_placeholder {
                        continue;
                    }
                    match calendar_args::parse_annual_arg(&arg.value) {
                        Err(msg) => diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: msg,
                            span: arg.span.into(),
                        }),
                        Ok(calendar_args::AnnualArg::Ignored) => diags.push(Diagnostic {
                            severity: Severity::Warning,
                            message: format!(
                                "argument '{}' is ignored by the scheduler — expected MM-DD or YYYY-MM-DD",
                                arg.value
                            ),
                            span: arg.span.into(),
                        }),
                        Ok(calendar_args::AnnualArg::MonthDay(month, day))
                            if !(1..=12).contains(&month) || !(1..=31).contains(&day) =>
                        {
                            diags.push(Diagnostic {
                                severity: Severity::Warning,
                                message: format!("date {} can never match", arg.value),
                                span: arg.span.into(),
                            });
                        }
                        Ok(_) => {}
                    }
                }
            }
            "timezone" => {
                // timezone is handled specially
            }
            other => {
                diags.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("unknown calendar rule type '{other}'"),
                    span: rule.rule_type.span.into(),
                });
            }
        }
    }
}

fn validate_runner_constraints(job: &JobBlock, diags: &mut Vec<Diagnostic>) {
    let mut requires = HashSet::new();
    let mut prefers = HashSet::new();
    let mut excludes = HashSet::new();
    let mut exec_block_seen = false;

    for dob in &job.directives {
        if let DirectiveOrBlock::Block(block) = dob
            && block.name.value == "runner"
        {
            match block.qualifier.as_ref().map(|q| q.value.as_str()) {
                None => {
                    for inner in &block.directives {
                        if let DirectiveOrBlock::Directive(d) = inner {
                            let cap = d.args.first().map(|a| a.value.as_str()).unwrap_or("");
                            // A capability-less `require` used to stamp the
                            // capability `""`, which no runner advertises, so
                            // every execution stayed queued for good (review
                            // 2026-10-24, F-10). One value, non-empty.
                            if matches!(d.key.value.as_str(), "require" | "prefer" | "exclude")
                                && (d.args.len() != 1 || cap.is_empty())
                            {
                                diags.push(Diagnostic {
                                    severity: Severity::Error,
                                    message: format!(
                                        "`runner {{ {} }}` takes exactly one capability, got {} \
                                         (job '{}') — write one line per capability",
                                        d.key.value,
                                        if cap.is_empty() && d.args.len() == 1 {
                                            "an empty one".to_string()
                                        } else {
                                            d.args.len().to_string()
                                        },
                                        job.key.raw
                                    ),
                                    span: d.span.into(),
                                });
                                continue;
                            }
                            match d.key.value.as_str() {
                                "require" => {
                                    requires.insert(cap.to_string());
                                }
                                "prefer" => {
                                    prefers.insert(cap.to_string());
                                }
                                "exclude" => {
                                    excludes.insert(cap.to_string());
                                }
                                "sticky" => {}
                                other => {
                                    diags.push(Diagnostic {
                                        severity: Severity::Warning,
                                        message: format!(
                                            "unknown runner directive '{other}' in job '{}'",
                                            job.key.raw
                                        ),
                                        span: d.key.span.into(),
                                    });
                                }
                            }
                        }
                    }
                }
                Some(kind @ ("shell" | "exec")) => {
                    if exec_block_seen {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "job '{}' has more than one `runner shell|exec` block; only one execution payload is allowed",
                                job.key.raw
                            ),
                            span: block.name.span.into(),
                        });
                    }
                    exec_block_seen = true;
                    validate_runner_exec_block(job, kind, block, diags);
                }
                Some(other) => {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "unknown runner type '{other}' in job '{}' \u{2014} expected `shell` or `exec`",
                            job.key.raw
                        ),
                        span: block
                            .qualifier
                            .as_ref()
                            .map(|q| q.span)
                            .unwrap_or(block.name.span)
                            .into(),
                    });
                }
            }
        }
    }

    // Check for overlaps
    for cap in requires.intersection(&excludes) {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "capability '{cap}' is both required and excluded in job '{}'",
                job.key.raw
            ),
            span: job.key.span.into(),
        });
    }
}

/// Validate the per-job concurrency guard directives (issue #278):
/// `singleton` (bare) and `max_concurrent N` are mutually exclusive, and
/// `max_concurrent` requires a positive integer argument.
///
/// Also rejects the guard on an `ephemeral` job (issue #302): ephemeral
/// executions are never persisted, so the claim-time concurrency guard — which
/// counts `Claimed` execution rows in the store — can never observe an
/// in-flight ephemeral run. `singleton` / `max_concurrent` therefore compiles
/// clean but is silently inert on an ephemeral job. The bare `coalesce`
/// directive (issue #759) is checked here too, for the same ephemeral
/// combination and no other reason — it has no argument to validate.
/// `default_ephemeral` is the
/// running `defaults { execution_mode … }` baseline; the effective mode is
/// resolved exactly as `compile_job` does (default → schedule prefix →
/// `execution_mode` directive).
fn validate_concurrency(
    job: &JobBlock,
    default_ephemeral: bool,
    group_names: &HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) {
    let mut singleton_seen = false;
    let mut max_concurrent_seen = false;
    // Keyword + span of the first concurrency directive seen, reused for the
    // ephemeral-combo diagnostic so it points at the offending directive.
    let mut guard: Option<(&str, SourceSpan)> = None;
    let mut group_ref: Option<SourceSpan> = None;
    // Span of the bare `coalesce` directive (issue #759), for the same
    // ephemeral-combo diagnostic.
    let mut coalesce_ref: Option<SourceSpan> = None;

    for dob in &job.directives {
        let DirectiveOrBlock::Directive(d) = dob else {
            continue;
        };
        match d.key.value.as_str() {
            "singleton" => {
                if max_concurrent_seen {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "`singleton` and `max_concurrent` are mutually exclusive (job '{}')",
                            job.key.raw
                        ),
                        span: d.key.span.into(),
                    });
                }
                singleton_seen = true;
                guard.get_or_insert(("singleton", d.key.span.into()));
            }
            "max_concurrent" => {
                if singleton_seen {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "`singleton` and `max_concurrent` are mutually exclusive (job '{}')",
                            job.key.raw
                        ),
                        span: d.key.span.into(),
                    });
                }
                max_concurrent_seen = true;
                guard.get_or_insert(("max_concurrent", d.key.span.into()));

                match d.args.first() {
                    None => {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "`max_concurrent` in job '{}' requires a positive integer argument",
                                job.key.raw
                            ),
                            span: d.key.span.into(),
                        });
                    }
                    // Placeholder values ({vars.X}, {env.X}) resolve at
                    // compile time — nothing to check statically here.
                    Some(arg) if arg.is_placeholder => {}
                    Some(arg) => match arg.value.parse::<u32>() {
                        Ok(0) => {
                            diags.push(Diagnostic {
                                severity: Severity::Error,
                                message: format!(
                                    "`max_concurrent` in job '{}' must be greater than zero",
                                    job.key.raw
                                ),
                                span: arg.span.into(),
                            });
                        }
                        Ok(_) => {}
                        Err(_) => {
                            diags.push(Diagnostic {
                                severity: Severity::Error,
                                message: format!(
                                    "`max_concurrent` in job '{}' requires a positive integer, got '{}'",
                                    job.key.raw, arg.value
                                ),
                                span: arg.span.into(),
                            });
                        }
                    },
                }
            }
            // Issue #759: bare, or (issue #818) `coalesce schedule`. Anything
            // else would compile to the bare form and leave scheduled fires
            // unfolded without a word — the same silence #792 removed for
            // `timeout`.
            "coalesce" => {
                coalesce_ref.get_or_insert(d.key.span.into());
                let unexpected = match d.args.as_slice() {
                    [] => None,
                    [arg] if arg.is_placeholder || arg.value == "schedule" => None,
                    [arg] => Some(arg),
                    [_, extra, ..] => Some(extra),
                };
                if let Some(arg) = unexpected {
                    diags.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "`coalesce` in job '{}' takes no argument or `schedule`, got '{}' — \
                             write `coalesce` to fold triggers, or `coalesce schedule` to fold \
                             scheduled fires as well",
                            job.key.raw, arg.value
                        ),
                        span: arg.span.into(),
                    });
                }
            }
            // Issue #546: a job's reference to a shared budget. The
            // per-job guard above and this one compose — a job may cap
            // itself *and* draw on a group — so this arm adds its own
            // diagnostics rather than joining the mutually-exclusive pair.
            "concurrency_group" => {
                group_ref.get_or_insert(d.key.span.into());
                match d.args.first() {
                    None => {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "`concurrency_group` in job '{}' requires the name of a \
                                 `concurrency_group {{ }}` block",
                                job.key.raw
                            ),
                            span: d.key.span.into(),
                        });
                    }
                    // Placeholders resolve at compile time, like elsewhere.
                    Some(arg) if arg.is_placeholder => {}
                    Some(arg) if !group_names.contains(&arg.value) => {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "concurrency_group '{}' referenced in job '{}' is not \
                                 defined — declare `concurrency_group {} {{ max_concurrent N }}` \
                                 at the top level. Left undefined the job would run unguarded, \
                                 which is the failure mode a shared budget exists to prevent.",
                                arg.value, job.key.raw, arg.value
                            ),
                            span: arg.span.into(),
                        });
                    }
                    Some(_) => {}
                }
            }
            _ => {}
        }
    }

    // Issue #546: a group counts persisted rows, so on an ephemeral job it is
    // not merely inert (the #302 case below) but actively misleading: the
    // job's items carry the stamp and are *blocked* by the group, while its
    // executions are never persisted and so never *count* toward it. The
    // shared budget would read as free while the job is running.
    if let Some(span) = group_ref
        && job_is_ephemeral(job, default_ephemeral)
    {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "`concurrency_group` has no effect on the `ephemeral` job '{}': ephemeral \
                 executions are not persisted, so they are blocked by the group's budget without \
                 ever counting toward it. Use `queued` (the default) for a job that shares a \
                 budget, or drop `concurrency_group`.",
                job.key.raw
            ),
            span,
        });
    }

    // Issue #759: `coalesce` folds a trigger into a queued item, and an
    // ephemeral job has at most one — `max_queue_depth` is forced to 1 — which
    // the next scheduled fire replaces wholesale. Meanwhile the trigger path
    // enqueues a *persisted*, non-ephemeral item whatever the job's mode says,
    // so the fold would run against something the declared mode does not
    // describe. Rejected for the same reason #302 rejects the guard: an
    // operator who writes it means the collapse, and would get neither it nor
    // a word about why.
    if let Some(span) = coalesce_ref
        && job_is_ephemeral(job, default_ephemeral)
    {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "`coalesce` has no effect on the `ephemeral` job '{}': a trigger folds into a \
                 queued execution, and ephemeral jobs keep at most one queued fire, which the \
                 next scheduled one replaces outright. Use `queued` (the default) for a job \
                 whose triggers should collapse, or drop `coalesce`.",
                job.key.raw
            ),
            span,
        });
    }

    // Issue #302: the guard is inert on ephemeral jobs — reject the combination
    // so it can't ship silently. Anchored on the first guard directive.
    if let Some((kw, span)) = guard
        && job_is_ephemeral(job, default_ephemeral)
    {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "`{kw}` has no effect on the `ephemeral` job '{}': ephemeral executions are not \
                 persisted, so the concurrency guard can never observe an in-flight run. Use \
                 `queued` for a real overlap guarantee, or drop `{kw}`.",
                job.key.raw
            ),
            span,
        });
    }
}

/// Directives a `channel "…" { }` body takes. The kind directives come first.
const ALERT_CHANNEL_KINDS: &[&str] = &["shell", "webhook", "email"];
const ALERT_CHANNEL_KEYS: &[&str] = &["shell", "webhook", "email", "sign", "timeout"];
/// Directives a `rule "…" { }` body takes — `compile::compile_rule`'s match.
const ALERT_RULE_KEYS: &[&str] = &[
    "when",
    "job_key",
    "min_attempts",
    "min_consecutive",
    "dead_letter",
    "throttle",
    "expected_within",
    "channels",
];

/// Diagnostics for one `alerts { }` block (review 2026-10-24, F-12).
///
/// The compiler drops what it cannot use without a word: a rule whose `when`
/// is unknown, an SLA/missed-fire/blocked/maintenance rule without
/// `expected_within`, a channel without a kind; at run time a rule naming an
/// undeclared channel delivers nowhere. So `when job_faild`, `channels
/// "oncal"` or `webhok …` each produced an alert rule that never fires, with a
/// green `validate`. `alert_channels` holds every channel declared in the
/// file; `check_channel_refs` is false when the file imports others.
fn validate_alerts(
    alerts: &AlertsBlock,
    alert_channels: &HashSet<String>,
    check_channel_refs: bool,
    diags: &mut Vec<Diagnostic>,
) {
    let err = |diags: &mut Vec<Diagnostic>, span: crate::lexer::Span, message: String| {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message,
            span: span.into(),
        });
    };
    let mut seen: HashSet<(&str, &str)> = HashSet::new();

    for sub in &alerts.sub_blocks {
        let kind = sub.name.value.as_str();
        if !matches!(kind, "channel" | "rule") {
            err(
                diags,
                sub.name.span,
                format!(
                    "unknown block '{kind}' in `alerts {{ }}` — write `channel \"name\" {{ … }}` \
                     or `rule \"name\" {{ … }}`"
                ),
            );
            continue;
        }
        let name = match &sub.qualifier {
            Some(q) if !q.value.is_empty() => q.value.as_str(),
            _ => {
                err(
                    diags,
                    sub.name.span,
                    format!("alert {kind} needs a name: `{kind} \"name\" {{ … }}`"),
                );
                continue;
            }
        };
        if !seen.insert((kind, name)) {
            err(
                diags,
                sub.name.span,
                format!("duplicate alert {kind} '{name}' — the later one replaces the earlier"),
            );
        }
        let known = if kind == "channel" {
            ALERT_CHANNEL_KEYS
        } else {
            ALERT_RULE_KEYS
        };

        let mut directives = Vec::new();
        for dob in &sub.directives {
            match dob {
                DirectiveOrBlock::Directive(d) => {
                    if known.contains(&d.key.value.as_str()) {
                        directives.push(d);
                    } else {
                        let close = known
                            .iter()
                            .find(|k| crate::block_directives::edit_distance(&d.key.value, k) <= 2);
                        err(
                            diags,
                            d.key.span,
                            format!(
                                "unknown directive '{}' in alert {kind} '{name}'{}",
                                d.key.value,
                                match close {
                                    Some(k) => format!(" — did you mean '{k}'?"),
                                    None => format!(" (known: {})", known.join(", ")),
                                }
                            ),
                        );
                    }
                }
                DirectiveOrBlock::Block(b) => err(
                    diags,
                    b.name.span,
                    format!("alert {kind} '{name}' takes directives only, not blocks"),
                ),
                DirectiveOrBlock::Comment(_) => {}
            }
        }

        fn has_placeholder(d: &Directive) -> bool {
            d.args.iter().any(|a| a.is_placeholder)
        }
        fn words(d: &Directive) -> Vec<&str> {
            d.args.iter().map(|a| a.value.as_str()).collect()
        }

        if kind == "channel" {
            let kinds: Vec<&&Directive> = directives
                .iter()
                .filter(|d| ALERT_CHANNEL_KINDS.contains(&d.key.value.as_str()))
                .collect();
            match kinds.as_slice() {
                [] => err(
                    diags,
                    sub.name.span,
                    format!(
                        "alert channel '{name}' has no kind — add one of `shell \"…\"`, \
                         `webhook \"…\"` or `email \"…\"`"
                    ),
                ),
                [_] => {}
                [_, second, ..] => err(
                    diags,
                    second.key.span,
                    format!(
                        "alert channel '{name}' declares more than one kind; only one of \
                         shell / webhook / email is used"
                    ),
                ),
            }
            let is_webhook = kinds.iter().any(|d| d.key.value == "webhook");
            for d in &directives {
                let w = words(d);
                match d.key.value.as_str() {
                    "shell" | "webhook" if w.len() != 1 || w[0].is_empty() => err(
                        diags,
                        d.span,
                        format!(
                            "`{}` in alert channel '{name}' takes one value",
                            d.key.value
                        ),
                    ),
                    "email" if w.is_empty() || w.iter().any(|v| v.trim().is_empty()) => err(
                        diags,
                        d.span,
                        format!("`email` in alert channel '{name}' needs at least one address"),
                    ),
                    "sign" => {
                        if !matches!(w.as_slice(), ["hmac", key] if !key.is_empty())
                            && !has_placeholder(d)
                        {
                            err(
                                diags,
                                d.span,
                                format!(
                                    "`sign` in alert channel '{name}' takes `sign hmac <secret>`"
                                ),
                            );
                        } else if !is_webhook {
                            err(
                                diags,
                                d.span,
                                format!(
                                    "`sign` in alert channel '{name}' applies to `webhook` only"
                                ),
                            );
                        }
                    }
                    "timeout" if !has_placeholder(d) => {
                        let compact = match w.as_slice() {
                            [v] => Some(v.to_string()),
                            [n, unit] => crate::compile::verbose_duration_unit(unit)
                                .map(|s| format!("{n}{s}")),
                            _ => None,
                        };
                        if compact
                            .as_deref()
                            .and_then(crate::compile::parse_duration_secs)
                            .is_none()
                        {
                            err(
                                diags,
                                d.span,
                                format!(
                                    "`timeout {}` in alert channel '{name}' is not a duration — \
                                     write e.g. `timeout 5s` (units: s, m, h)",
                                    w.join(" ")
                                ),
                            );
                        } else if !is_webhook {
                            err(
                                diags,
                                d.span,
                                format!(
                                    "`timeout` in alert channel '{name}' applies to `webhook` only"
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }

        // rule
        let mut trigger = None;
        let mut trigger_unknown = false;
        let mut has_expected_within = false;
        let mut has_channels = false;
        for d in &directives {
            let w = words(d);
            let placeholder = has_placeholder(d);
            match d.key.value.as_str() {
                "when" => match w.as_slice() {
                    _ if placeholder => trigger_unknown = true,
                    [v] => match crate::compile::RuleTrigger::parse(v) {
                        Some(t) => trigger = Some(t),
                        None => {
                            trigger_unknown = true;
                            let close = crate::compile::RuleTrigger::VALUES
                                .iter()
                                .find(|k| crate::block_directives::edit_distance(v, k) <= 3);
                            err(
                                diags,
                                d.span,
                                format!(
                                    "unknown alert trigger `when {v}` in rule '{name}'{} — \
                                     write one of: {}",
                                    close
                                        .map(|k| format!(" (did you mean '{k}'?)"))
                                        .unwrap_or_default(),
                                    crate::compile::RuleTrigger::VALUES.join(", ")
                                ),
                            );
                        }
                    },
                    _ => {
                        trigger_unknown = true;
                        err(
                            diags,
                            d.span,
                            format!("`when` in rule '{name}' takes one trigger"),
                        );
                    }
                },
                "job_key" if w.len() != 1 => err(
                    diags,
                    d.span,
                    format!(
                        "`job_key` in rule '{name}' takes one glob, e.g. `job_key \"billing:*\"`"
                    ),
                ),
                "min_attempts" | "min_consecutive"
                    if !placeholder && !matches!(w.as_slice(), [v] if v.parse::<u32>().is_ok()) =>
                {
                    err(
                        diags,
                        d.span,
                        format!("`{}` in rule '{name}' takes a whole number", d.key.value),
                    )
                }
                "dead_letter"
                    if !placeholder
                        && !matches!(
                            w.as_slice(),
                            ["true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0"]
                        ) =>
                {
                    err(
                        diags,
                        d.span,
                        format!("`dead_letter` in rule '{name}' takes `true` or `false`"),
                    )
                }
                "throttle" | "expected_within" => {
                    if d.key.value == "expected_within" {
                        has_expected_within = true;
                    }
                    if !placeholder && !reads_as_duration(&w) {
                        err(
                            diags,
                            d.span,
                            format!(
                                "`{} {}` in rule '{name}' is not a duration — write e.g. `{} 10m`",
                                d.key.value,
                                w.join(" "),
                                d.key.value
                            ),
                        );
                    }
                }
                "channels" => {
                    if w.is_empty() {
                        err(
                            diags,
                            d.span,
                            format!("`channels` in rule '{name}' needs at least one channel name"),
                        );
                    }
                    for a in &d.args {
                        has_channels = true;
                        if check_channel_refs
                            && !a.is_placeholder
                            && !alert_channels.contains(&a.value)
                        {
                            err(
                                diags,
                                a.span,
                                format!(
                                    "rule '{name}' sends to channel '{}', which is not declared \
                                     in any `alerts {{ channel … }}`",
                                    a.value
                                ),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if trigger.is_none() && !trigger_unknown {
            err(
                diags,
                sub.name.span,
                format!(
                    "alert rule '{name}' has no `when` — write one of: {}",
                    crate::compile::RuleTrigger::VALUES.join(", ")
                ),
            );
        }
        if let Some(t) = trigger
            && t.needs_expected_within()
            && !has_expected_within
        {
            err(
                diags,
                sub.name.span,
                format!(
                    "alert rule '{name}' needs `expected_within` for this trigger — without it \
                     the rule is dropped"
                ),
            );
        }
        if !has_channels {
            diags.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("alert rule '{name}' has no `channels`, so it notifies no one"),
                span: sub.name.span.into(),
            });
        }
    }
}

/// Validate a `concurrency_group <name> { max_concurrent N }` block (issue
/// #546).
///
/// The limit is required, not defaulted: a group is a budget, and a block
/// without one would either have to invent a number or compile to a group
/// that guards nothing. Both are worse than a config error, because the
/// operator who wrote the block believes the set is capped.
fn validate_concurrency_group(group: &ConcurrencyGroupBlock, diags: &mut Vec<Diagnostic>) {
    let limit = group
        .directives
        .iter()
        .find(|d| d.key.value == "max_concurrent");

    let Some(d) = limit else {
        diags.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "`concurrency_group {}` has no `max_concurrent` — a group without a limit caps \
                 nothing. Write `concurrency_group {} {{ max_concurrent 1 }}` to serialize the \
                 set.",
                group.name.value, group.name.value
            ),
            span: group.name.span.into(),
        });
        return;
    };

    match d.args.first() {
        None => diags.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "`max_concurrent` in `concurrency_group {}` requires a positive integer argument",
                group.name.value
            ),
            span: d.key.span.into(),
        }),
        // Placeholder values ({vars.X}, {env.X}) resolve at compile time.
        Some(arg) if arg.is_placeholder => {}
        Some(arg) => match arg.value.parse::<u32>() {
            Ok(0) => diags.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "`max_concurrent` in `concurrency_group {}` must be greater than zero — \
                     zero would block every member of the group forever",
                    group.name.value
                ),
                span: arg.span.into(),
            }),
            Ok(_) => {}
            Err(_) => diags.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "`max_concurrent` in `concurrency_group {}` requires a positive \
                     integer, got '{}'",
                    group.name.value, arg.value
                ),
                span: arg.span.into(),
            }),
        },
    }
}

/// Whether a job's effective execution mode is `ephemeral`, mirroring
/// `compile_job`'s precedence: the `defaults` baseline (`default_ephemeral`),
/// overridden by a schedule prefix (`ephemeral` / `queued`), overridden last
/// by an `execution_mode` directive. Placeholder directive values can't be
/// resolved statically and read as non-ephemeral, matching compile's
/// `_ => Queued` fallback for anything that isn't the literal `ephemeral`.
fn job_is_ephemeral(job: &JobBlock, default_ephemeral: bool) -> bool {
    let mut ephemeral = default_ephemeral;
    if let Some(mode) = job.schedule.as_ref().and_then(|s| s.mode) {
        ephemeral = matches!(mode, ScheduleMode::Ephemeral);
    }
    for dob in &job.directives {
        if let DirectiveOrBlock::Directive(d) = dob
            && d.key.value == "execution_mode"
            && let Some(arg) = d.args.first()
        {
            ephemeral = arg.value == "ephemeral";
        }
    }
    ephemeral
}

fn validate_runner_exec_block(
    job: &JobBlock,
    kind: &str,
    block: &NamedBlock,
    diags: &mut Vec<Diagnostic>,
) {
    let mut has_command = false;
    let mut has_args = false;

    for inner in &block.directives {
        match inner {
            DirectiveOrBlock::Directive(d) => match d.key.value.as_str() {
                "command" => {
                    has_command = true;
                    if d.args.is_empty() {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "`command` in job '{}' requires a string argument",
                                job.key.raw
                            ),
                            span: d.key.span.into(),
                        });
                    }
                }
                "args" => {
                    has_args = true;
                    if d.args.is_empty() {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "`args` in job '{}' requires at least one argv entry",
                                job.key.raw
                            ),
                            span: d.key.span.into(),
                        });
                    }
                }
                "workdir" | "user" => {
                    if d.args.len() != 1 {
                        diags.push(Diagnostic {
                            severity: Severity::Error,
                            message: format!(
                                "`{}` in job '{}' takes exactly one argument",
                                d.key.value, job.key.raw
                            ),
                            span: d.key.span.into(),
                        });
                    }
                }
                other => {
                    diags.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "unknown directive '{other}' in `runner {kind}` block of job '{}'",
                            job.key.raw
                        ),
                        span: d.key.span.into(),
                    });
                }
            },
            DirectiveOrBlock::Block(inner) if inner.name.value == "env" => { /* validated by shape */
            }
            DirectiveOrBlock::Block(inner) => {
                diags.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!(
                        "unknown sub-block '{}' in `runner {kind}` of job '{}'",
                        inner.name.value, job.key.raw
                    ),
                    span: inner.name.span.into(),
                });
            }
            DirectiveOrBlock::Comment(_) => {}
        }
    }

    match kind {
        "shell" => {
            if !has_command {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "`runner shell` in job '{}' requires `command \"…\"`",
                        job.key.raw
                    ),
                    span: block.name.span.into(),
                });
            }
            if has_args {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "`args` is only valid in `runner exec`; use `command` for shell strings (job '{}')",
                        job.key.raw
                    ),
                    span: block.name.span.into(),
                });
            }
        }
        "exec" => {
            if !has_args {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "`runner exec` in job '{}' requires `args <argv0> <argv1> …`",
                        job.key.raw
                    ),
                    span: block.name.span.into(),
                });
            }
            if has_command {
                diags.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "`command` is only valid in `runner shell`; use `args` for argv arrays (job '{}')",
                        job.key.raw
                    ),
                    span: block.name.span.into(),
                });
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;

    fn validate_src(src: &str) -> Vec<Diagnostic> {
        let ast = Parser::parse(src).unwrap();
        validate(&ast)
    }

    #[test]
    fn valid_croniqfile() {
        let diags = validate_src(
            r#"
            calendar biz {
                include weekly monday tuesday wednesday thursday friday
            }
            job billing:invoice {
                every weekday at 09:00 { calendar biz }
                timeout 5m
            }
        "#,
        );
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    }

    fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
        diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect()
    }

    fn warnings(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
        diags
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .collect()
    }

    #[test]
    fn calendar_weekly_alias_no_errors() {
        // #356: `weekday`/`weekend` are first-class — validate must
        // agree with the loader, which now compiles them.
        let diags = validate_src(
            r#"
            calendar biz { include weekly weekday }
            calendar off { include weekly weekend }
        "#,
        );
        assert!(errors(&diags).is_empty(), "unexpected: {diags:?}");
    }

    #[test]
    fn calendar_weekly_bad_day_errors() {
        let diags = validate_src("calendar biz { include weekly funday }");
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message == "unknown weekday: funday"),
            "got: {diags:?}"
        );
    }

    #[test]
    fn calendar_window_bad_time_errors() {
        let diags = validate_src(r#"calendar biz { include window "25:00".."26:00" }"#);
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message == "invalid time: 25:00"),
            "got: {diags:?}"
        );
    }

    #[test]
    fn calendar_window_valid_ok() {
        let diags = validate_src(r#"calendar biz { include window "08:00".."18:00" }"#);
        assert!(errors(&diags).is_empty(), "unexpected: {diags:?}");
    }

    #[test]
    fn calendar_monthly_non_numeric_errors() {
        let diags = validate_src("calendar biz { include monthly foo }");
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message == "invalid day: foo"),
            "got: {diags:?}"
        );
    }

    #[test]
    fn calendar_monthly_out_of_range_warns() {
        // The loader accepts `monthly 45` (the rule is inert), so this
        // must stay a Warning — validate may not be stricter.
        let diags = validate_src("calendar biz { include monthly 45 }");
        assert!(errors(&diags).is_empty(), "unexpected errors: {diags:?}");
        assert!(
            warnings(&diags)
                .iter()
                .any(|d| d.message.contains("can never match")),
            "got: {diags:?}"
        );
    }

    #[test]
    fn calendar_annual_bad_format_errors() {
        let diags = validate_src(
            r#"
            calendar biz {
                exclude annual notadate
                exclude annual 2026-02-30
            }
        "#,
        );
        let errs = errors(&diags);
        assert!(
            errs.iter()
                .any(|d| d.message.contains("invalid annual date format"))
        );
        assert!(errs.iter().any(|d| d.message == "invalid date: 2026-02-30"));
    }

    #[test]
    fn calendar_annual_implausible_warns() {
        // `13-45` parses at load time and simply never matches.
        let diags = validate_src("calendar biz { exclude annual 13-45 }");
        assert!(errors(&diags).is_empty(), "unexpected errors: {diags:?}");
        assert!(
            warnings(&diags)
                .iter()
                .any(|d| d.message == "date 13-45 can never match"),
            "got: {diags:?}"
        );
    }

    /// A quoted key reaches what the API refuses (security review
    /// 2026-12-15). Warned about, not refused: one such job must not stop the
    /// others from loading on an upgrade.
    #[test]
    fn quoted_job_key_breaking_the_api_rule_warns() {
        let long = format!("a:{}", "ä".repeat(255));
        for (key, says) in [
            (r#""a:b\nc""#, "contains a control character"),
            (r#"" a:b""#, "starts or ends with whitespace"),
            (&format!("\"{long}\""), "is longer than 256 characters"),
        ] {
            let diags = validate_src(&format!("job {key} {{ every 5 minutes }}"));
            assert!(errors(&diags).is_empty(), "{key}: {diags:?}");
            let warned = warnings(&diags);
            assert!(
                warned.iter().any(|d| d.message.contains(says)),
                "{key}: {diags:?}"
            );
            assert!(
                warned
                    .iter()
                    .filter(|d| d.message.starts_with("job key"))
                    .all(|d| !d.message.contains('\n')),
                "{key}: {diags:?}"
            );
        }

        // An interior space and a key of exactly 256 scalar values are fine.
        for key in [
            r#""billing:monthly invoice""#.to_string(),
            format!("\"a:{}\"", "ä".repeat(254)),
        ] {
            let diags = validate_src(&format!("job {key} {{ every 5 minutes }}"));
            assert!(
                diags.iter().all(|d| !d.message.contains("job key")),
                "{key}: {diags:?}"
            );
        }
    }

    #[test]
    fn job_key_problem_counts_scalar_values_and_names_the_first_rule_broken() {
        assert_eq!(job_key_problem("billing:invoice"), None);
        assert_eq!(job_key_problem("plain"), None);
        assert_eq!(job_key_problem(&"ä".repeat(256)), None);
        assert_eq!(
            job_key_problem(&"ä".repeat(257)),
            Some(JobKeyProblem::TooLong)
        );
        assert_eq!(job_key_problem(""), Some(JobKeyProblem::Empty));
        for c in ['\n', '\r', '\u{1b}', '\0', '\u{7f}', '\u{85}', '\u{9f}'] {
            assert_eq!(
                job_key_problem(&format!("a:{c}b")),
                Some(JobKeyProblem::ControlCharacter),
                "{c:?}"
            );
        }
        for key in [" a:b", "a:b ", "\u{a0}a:b", "a:b\u{3000}"] {
            assert_eq!(
                job_key_problem(key),
                Some(JobKeyProblem::SurroundingWhitespace),
                "{key:?}"
            );
        }
    }

    #[test]
    fn calendar_annual_ignored_arg_warns() {
        // Len-5 args with too many dashes are silently skipped by the
        // loader — surface that as a Warning, not an Error.
        let diags = validate_src("calendar biz { exclude annual 1-2-3 }");
        assert!(errors(&diags).is_empty(), "unexpected errors: {diags:?}");
        assert!(
            warnings(&diags)
                .iter()
                .any(|d| d.message.contains("is ignored by the scheduler")),
            "got: {diags:?}"
        );
    }

    #[test]
    fn calendar_weekly_placeholder_skipped() {
        // Placeholders resolve at compile time — no diagnostics.
        let diags = validate_src(
            r#"
            vars { days "weekday" }
            calendar biz { include weekly {vars.days} }
        "#,
        );
        assert!(errors(&diags).is_empty(), "unexpected: {diags:?}");
    }

    #[test]
    fn duplicate_job_key() {
        let diags = validate_src(
            r#"
            job etl:sync { every 5 minutes; timeout 5m }
            job etl:sync { every 10 minutes; timeout 5m }
        "#,
        );
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("duplicate job key"))
        );
    }

    #[test]
    fn undefined_calendar_ref() {
        let diags = validate_src(
            r#"
            job etl:sync {
                every day at 02:00 { calendar nonexistent }
                timeout 5m
            }
        "#,
        );
        assert!(diags.iter().any(|d| d.message.contains("not defined")));
    }

    #[test]
    fn conflicting_runner_constraints() {
        let diags = validate_src(
            r#"
            job etl:sync {
                every 5 minutes
                runner { require billing; exclude billing }
                timeout 5m
            }
        "#,
        );
        assert!(
            diags
                .iter()
                .any(|d| d.message.contains("required and excluded"))
        );
    }

    #[test]
    fn runner_capability_directives_need_exactly_one_value() {
        // Review 2026-10-24, F-10: a bare `require` stamped the capability
        // `""` and parked every execution in `queued` for good.
        for body in [
            "require",
            "prefer",
            "exclude",
            r#"require """#,
            "require a b",
        ] {
            let diags = validate_src(&format!(
                "job a:b {{ every 5 minutes; runner {{ {body} }} }}"
            ));
            let errs = errors(&diags);
            assert_eq!(errs.len(), 1, "{body}: {diags:?}");
            assert!(errs[0].message.contains("exactly one capability"), "{body}");
        }
        let diags = validate_src(
            "job a:b { every 5 minutes; runner { require a; require {vars.cap}; prefer b; sticky } }",
        );
        assert!(errors(&diags).is_empty(), "{diags:?}");
    }

    // ── Sub-30s interval warnings ─────────────────────────────────────────────

    #[test]
    fn interval_10_seconds_emits_warning() {
        let diags = validate_src(r#"job ops:ping { every 10 seconds; timeout 30s }"#);
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Warning && d.message.contains("10s")),
            "expected a sub-30s warning, got: {diags:?}"
        );
    }

    #[test]
    fn interval_29_seconds_emits_warning() {
        let diags = validate_src(r#"job ops:ping { every 29 seconds; timeout 30s }"#);
        assert!(
            diags.iter().any(|d| d.severity == Severity::Warning),
            "expected a warning for 29s interval"
        );
    }

    #[test]
    fn interval_30_seconds_no_warning() {
        let diags = validate_src(r#"job ops:ping { every 30 seconds; timeout 30s }"#);
        let warnings: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Warning && d.message.contains("poll cycle"))
            .collect();
        assert!(
            warnings.is_empty(),
            "unexpected poll-cycle warning for 30s: {warnings:?}"
        );
    }

    #[test]
    fn interval_5_minutes_no_warning() {
        let diags = validate_src(r#"job etl:sync { every 5 minutes; timeout 5m }"#);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        let poll_warns: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Warning && d.message.contains("poll cycle"))
            .collect();
        assert!(
            poll_warns.is_empty(),
            "unexpected poll-cycle warning for 5m"
        );
    }

    #[test]
    fn interval_1_hour_no_warning() {
        let diags = validate_src(r#"job reports:daily { every 1 hours; timeout 30m }"#);
        assert!(
            !diags.iter().any(|d| d.message.contains("poll cycle")),
            "should not warn for hourly intervals"
        );
    }

    #[test]
    fn interval_1_second_emits_warning() {
        let diags = validate_src(r#"job debug:tick { every 1 seconds; timeout 5s }"#);
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Warning && d.message.contains("1s")),
            "expected a sub-30s warning for 1s interval"
        );
    }

    // ── runner shell / runner exec ────────────────────────────────────────────

    #[test]
    fn runner_shell_with_command_validates() {
        let diags = validate_src(
            r#"
            job ops:dump {
                every day at 03:00
                runner shell { command "echo hi" }
            }
        "#,
        );
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errs.is_empty(), "unexpected errors: {errs:?}");
    }

    #[test]
    fn runner_shell_without_command_errors() {
        let diags = validate_src(
            r#"
            job ops:dump {
                every day at 03:00
                runner shell { workdir /opt }
            }
        "#,
        );
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("requires `command")),
            "expected `requires command` error, got: {diags:?}"
        );
    }

    #[test]
    fn runner_exec_without_args_errors() {
        let diags = validate_src(
            r#"
            job ops:rotate {
                every 1 hour
                runner exec { workdir /opt }
            }
        "#,
        );
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("requires `args")),
            "expected `requires args` error, got: {diags:?}"
        );
    }

    #[test]
    fn runner_shell_rejects_args_directive() {
        let diags = validate_src(
            r#"
            job ops:dump {
                every 1 hour
                runner shell {
                    command "echo hi"
                    args /bin/echo
                }
            }
        "#,
        );
        assert!(
            diags.iter().any(|d| d.severity == Severity::Error
                && d.message.contains("only valid in `runner exec`")),
            "expected mutually-exclusive error, got: {diags:?}"
        );
    }

    #[test]
    fn unknown_runner_qualifier_errors() {
        let diags = validate_src(
            r#"
            job ops:weird {
                every 1 hour
                runner http { url "https://example.com" }
            }
        "#,
        );
        assert!(
            diags.iter().any(|d| d.severity == Severity::Error
                && d.message.contains("unknown runner type 'http'")),
            "expected unknown-qualifier error, got: {diags:?}"
        );
    }

    #[test]
    fn duplicate_runner_exec_blocks_error() {
        let diags = validate_src(
            r#"
            job ops:dump {
                every 1 hour
                runner shell { command "echo a" }
                runner exec { args /bin/echo b }
            }
        "#,
        );
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("more than one")),
            "expected duplicate-exec error, got: {diags:?}"
        );
    }

    // ── singleton / max_concurrent (issue #278) ───────────────────────────────

    // ── duration directives (issue #792) ──────────────────────────────────────

    #[test]
    fn readable_timeouts_validate() {
        for timeout in ["4h", "90s", "300", "4 hours", "1 minute", "2 days"] {
            let src = format!("job a:b {{ every 5 minutes; timeout {timeout} }}");
            assert!(errors(&validate_src(&src)).is_empty(), "timeout {timeout}");
        }
        let src = "defaults { queue_ttl none }\njob a:b { every 5 minutes; queue_ttl 2 hours }";
        assert!(errors(&validate_src(src)).is_empty());
    }

    #[test]
    fn unreadable_timeouts_are_errors() {
        for timeout in ["5min", "4 lightyears", "4 hours please", "four hours"] {
            let src = format!("job a:b {{ every 5 minutes; timeout {timeout} }}");
            let diags = validate_src(&src);
            assert!(
                errors(&diags)
                    .iter()
                    .any(|d| d.message.contains("is not a duration")),
                "timeout {timeout}: {diags:?}"
            );
        }
        let diags = validate_src("defaults { timeout 5min }\njob a:b { every 5 minutes }");
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message.contains("`timeout 5min`")),
            "{diags:?}"
        );
    }

    // ── priority (issue #819) ─────────────────────────────────────────────

    #[test]
    fn priority_levels_are_valid_in_job_and_defaults() {
        for level in ["low", "normal", "high"] {
            let src = format!(
                "defaults {{ priority {level} }}
job a:b {{ every 5 minutes; priority {level} }}"
            );
            let diags = validate_src(&src);
            assert!(errors(&diags).is_empty(), "priority {level}: {diags:?}");
        }
    }

    #[test]
    fn unknown_priority_is_an_error_naming_the_levels() {
        for value in ["urgent", "HIGH", "high now", "1"] {
            let src = format!("job a:b {{ every 5 minutes; priority {value} }}");
            let diags = validate_src(&src);
            let errs = errors(&diags);
            assert_eq!(errs.len(), 1, "priority {value}: {diags:?}");
            assert_eq!(
                errs[0].message,
                format!(
                    "`priority {value}` is not a priority — write one of: low, normal, high \
                     (default: normal)"
                )
            );
        }
        let diags = validate_src(
            "defaults { priority urgent }
job a:b { every 5 minutes }",
        );
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message.contains("`priority urgent`")),
            "{diags:?}"
        );
    }

    #[test]
    fn bare_priority_is_an_error() {
        let diags = validate_src("job a:b { every 5 minutes; priority }");
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message.contains("is not a priority")),
            "{diags:?}"
        );
    }

    #[test]
    fn singleton_alone_is_valid() {
        let diags = validate_src(r#"job etl:sync { every 5 minutes; singleton }"#);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    }

    #[test]
    fn max_concurrent_alone_is_valid() {
        let diags = validate_src(r#"job etl:sync { every 5 minutes; max_concurrent 3 }"#);
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    }

    #[test]
    fn singleton_and_max_concurrent_are_mutually_exclusive() {
        let diags = validate_src(
            r#"
            job etl:sync {
                every 5 minutes
                singleton
                max_concurrent 3
            }
        "#,
        );
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("mutually exclusive")),
            "expected mutual-exclusion error, got: {diags:?}"
        );
    }

    /// Review 2026-12-15: `every 4294967295 hours` validated clean and the
    /// scheduler panicked computing its first fire.
    #[test]
    fn an_interval_longer_than_ten_years_errors() {
        let diags = validate_src(r#"job etl:sync { every 4294967295 hours }"#);
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("10 years")),
            "expected a too-long error, got: {diags:?}"
        );
        let diags = validate_src(r#"job etl:sync { every 87600 hours }"#);
        assert!(
            !diags.iter().any(|d| d.message.contains("10 years")),
            "ten years is allowed, got: {diags:?}"
        );
    }

    #[test]
    fn max_concurrent_zero_errors() {
        let diags = validate_src(r#"job etl:sync { every 5 minutes; max_concurrent 0 }"#);
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("greater than zero")),
            "expected zero-value error, got: {diags:?}"
        );
    }

    #[test]
    fn max_concurrent_non_numeric_errors() {
        let diags = validate_src(r#"job etl:sync { every 5 minutes; max_concurrent many }"#);
        assert!(
            diags
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("positive integer")),
            "expected non-numeric error, got: {diags:?}"
        );
    }

    #[test]
    fn max_concurrent_without_argument_errors() {
        let diags = validate_src(r#"job etl:sync { every 5 minutes; max_concurrent }"#);
        assert!(
            diags.iter().any(|d| d.severity == Severity::Error
                && d.message.contains("requires a positive integer argument")),
            "expected missing-argument error, got: {diags:?}"
        );
    }

    // ── ephemeral + concurrency guard (issue #302) ────────────────────────────

    /// True when any diagnostic is the ephemeral/guard-combo rejection.
    fn has_ephemeral_guard_error(diags: &[Diagnostic]) -> bool {
        diags.iter().any(|d| {
            d.severity == Severity::Error && d.message.contains("no effect on the `ephemeral` job")
        })
    }

    #[test]
    fn ephemeral_prefix_with_singleton_errors() {
        let diags = validate_src(r#"job beat:tick { ephemeral every 1 minute; singleton }"#);
        assert!(
            has_ephemeral_guard_error(&diags),
            "singleton on an ephemeral job must be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn ephemeral_prefix_with_max_concurrent_errors() {
        let diags = validate_src(r#"job beat:tick { ephemeral every 1 minute; max_concurrent 3 }"#);
        assert!(
            has_ephemeral_guard_error(&diags),
            "max_concurrent on an ephemeral job must be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn ephemeral_directive_with_singleton_errors() {
        let diags = validate_src(
            r#"job beat:tick { every 1 minute; execution_mode ephemeral; singleton }"#,
        );
        assert!(
            has_ephemeral_guard_error(&diags),
            "execution_mode ephemeral + singleton must be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn ephemeral_default_with_singleton_errors() {
        // Ephemeral inherited from a `defaults` block declared before the job.
        let diags = validate_src(
            r#"
            defaults { execution_mode ephemeral }
            job beat:tick { every 1 minute; singleton }
        "#,
        );
        assert!(
            has_ephemeral_guard_error(&diags),
            "singleton on a defaults-ephemeral job must be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn ephemeral_without_guard_is_valid() {
        let diags = validate_src(r#"job beat:tick { ephemeral every 1 minute }"#);
        assert!(
            !has_ephemeral_guard_error(&diags),
            "a plain ephemeral job must not be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn queued_with_singleton_has_no_ephemeral_error() {
        // The default (queued) job keeps the guard — no ephemeral rejection.
        let diags = validate_src(r#"job etl:sync { every 1 minute; singleton }"#);
        assert!(
            !has_ephemeral_guard_error(&diags),
            "queued + singleton must not trigger the ephemeral rejection, got: {diags:?}"
        );
    }

    #[test]
    fn queued_prefix_overrides_ephemeral_default_no_error() {
        // A `queued` schedule prefix overrides an ephemeral default, so the
        // guard is valid again — mirrors compile_job's precedence.
        let diags = validate_src(
            r#"
            defaults { execution_mode ephemeral }
            job etl:sync { queued every 1 minute; singleton }
        "#,
        );
        assert!(
            !has_ephemeral_guard_error(&diags),
            "queued prefix must un-reject the guard, got: {diags:?}"
        );
    }

    #[test]
    fn execution_mode_queued_directive_overrides_ephemeral_default_no_error() {
        let diags = validate_src(
            r#"
            defaults { execution_mode ephemeral }
            job etl:sync { every 1 minute; execution_mode queued; singleton }
        "#,
        );
        assert!(
            !has_ephemeral_guard_error(&diags),
            "execution_mode queued must un-reject the guard, got: {diags:?}"
        );
    }

    // ── ephemeral + coalesce (issue #759) ─────────────────────────────────────

    /// True when a diagnostic is the ephemeral rejection naming `coalesce`.
    fn has_ephemeral_coalesce_error(diags: &[Diagnostic]) -> bool {
        diags.iter().any(|d| {
            d.severity == Severity::Error
                && d.message
                    .contains("`coalesce` has no effect on the `ephemeral` job")
        })
    }

    #[test]
    fn ephemeral_prefix_with_coalesce_errors() {
        let diags = validate_src(r#"job beat:tick { ephemeral every 1 minute; coalesce }"#);
        assert!(
            has_ephemeral_coalesce_error(&diags),
            "coalesce on an ephemeral job must be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn ephemeral_default_with_coalesce_errors() {
        let diags = validate_src(
            r#"
            defaults { execution_mode ephemeral }
            job beat:tick { every 1 minute; coalesce }
        "#,
        );
        assert!(
            has_ephemeral_coalesce_error(&diags),
            "coalesce on a defaults-ephemeral job must be rejected, got: {diags:?}"
        );
    }

    #[test]
    fn queued_with_coalesce_and_singleton_is_valid() {
        // The combination the directive exists for: a singleton job whose
        // triggers collapse. Neither guard may reject it.
        let diags = validate_src(r#"job etl:sync { every 5 minutes; singleton; coalesce }"#);
        assert!(
            errors(&diags).is_empty(),
            "singleton + coalesce on a queued job must validate clean, got: {diags:?}"
        );
    }

    #[test]
    fn coalesce_without_singleton_is_valid() {
        // `coalesce` does not require a concurrency guard: it decides whether
        // an item is created, the guard decides when it is dispatched. On an
        // unguarded job the fold simply happens against the queue only.
        let diags = validate_src(r#"job etl:sync { every 5 minutes; coalesce }"#);
        assert!(
            errors(&diags).is_empty(),
            "coalesce alone must validate clean, got: {diags:?}"
        );
    }

    // ── coalesce schedule (issue #818) ────────────────────────────────────────

    #[test]
    fn coalesce_schedule_is_valid() {
        let diags = validate_src(r#"job a:poll { every 1 minute; singleton; coalesce schedule }"#);
        assert!(
            errors(&diags).is_empty(),
            "coalesce schedule must validate clean, got: {diags:?}"
        );
    }

    #[test]
    fn coalesce_with_an_unknown_argument_errors() {
        for src in [
            r#"job a:poll { every 1 minute; coalesce scheduled }"#,
            r#"job a:poll { every 1 minute; coalesce schedule triggers }"#,
        ] {
            let diags = validate_src(src);
            assert!(
                errors(&diags)
                    .iter()
                    .any(|d| d.message.contains("takes no argument or `schedule`")),
                "{src}: expected an argument error, got: {diags:?}"
            );
        }
    }

    #[test]
    fn ephemeral_with_coalesce_schedule_errors() {
        let diags =
            validate_src(r#"job beat:tick { ephemeral every 1 minute; coalesce schedule }"#);
        assert!(
            has_ephemeral_coalesce_error(&diags),
            "coalesce schedule on an ephemeral job must be rejected, got: {diags:?}"
        );
    }

    // ── invalid IANA timezone (issue #426) ────────────────────────────────────

    /// Error messages mentioning an unknown zone, for the assertions below.
    fn timezone_errors(diags: &[Diagnostic]) -> Vec<&str> {
        errors(diags)
            .into_iter()
            .map(|d| d.message.as_str())
            .filter(|m| m.starts_with("unknown timezone"))
            .collect()
    }

    #[test]
    fn invalid_timezone_in_defaults_errors() {
        let diags = validate_src(
            r#"
            defaults { timezone Europe/Berln }
            job billing:invoice { every day at 02:00 }
        "#,
        );
        let msgs = timezone_errors(&diags);
        assert_eq!(msgs.len(), 1, "got: {diags:?}");
        assert!(
            msgs[0].contains("did you mean 'Europe/Berlin'?"),
            "got: {}",
            msgs[0]
        );
    }

    #[test]
    fn invalid_timezone_as_schedule_option_errors() {
        let diags =
            validate_src(r#"job billing:invoice { every day at 02:00 { timezone Mars/Olympus } }"#);
        assert_eq!(timezone_errors(&diags).len(), 1, "got: {diags:?}");
    }

    #[test]
    fn invalid_job_level_timezone_errors() {
        let diags = validate_src(
            r#"job billing:invoice { every day at 02:00
                                     timezone Europe/Vienn }"#,
        );
        assert_eq!(timezone_errors(&diags).len(), 1, "got: {diags:?}");
    }

    #[test]
    fn invalid_calendar_timezone_errors() {
        let diags = validate_src(r#"calendar biz { timezone "Europe/Wien" }"#);
        assert_eq!(timezone_errors(&diags).len(), 1, "got: {diags:?}");
    }

    // ─── The calendar UTC warning (#450, the #427 half that was missing) ───

    fn calendar_utc_warnings(diags: &[Diagnostic]) -> Vec<&str> {
        warnings(diags)
            .into_iter()
            .map(|d| d.message.as_str())
            .filter(|m| m.starts_with("calendar '"))
            .collect()
    }

    #[test]
    fn calendar_without_timezone_warns() {
        // The job declares its own zone, so #427 stays quiet — and that is
        // exactly the case where the calendar being UTC is a surprise.
        let diags = validate_src(
            r#"
            calendar biz { include weekly monday }
            job a:b { every day at 02:00 { timezone Europe/Vienna; calendar biz } }
        "#,
        );
        let msgs = calendar_utc_warnings(&diags);
        assert_eq!(msgs.len(), 1, "got: {diags:?}");
        assert!(msgs[0].contains("interpreted as UTC"), "got: {}", msgs[0]);
        assert!(errors(&diags).is_empty(), "unexpected errors: {diags:?}");
    }

    #[test]
    fn calendar_timezone_from_defaults_suppresses_the_warning() {
        let diags = validate_src(
            r#"
            defaults { timezone Europe/Vienna }
            calendar biz { include weekly monday }
        "#,
        );
        assert!(calendar_utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn calendar_own_timezone_suppresses_the_warning() {
        let diags = validate_src(r#"calendar biz { timezone UTC; include weekly monday }"#);
        assert!(calendar_utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn empty_calendar_does_not_warn() {
        // No rules ⇒ gates nothing ⇒ no zone can change its behaviour.
        let diags = validate_src(r#"calendar biz { }"#);
        assert!(calendar_utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn valid_timezones_produce_no_diagnostics() {
        let diags = validate_src(
            r#"
            defaults { timezone UTC }
            calendar biz { timezone "America/New_York"; include weekly monday }
            job a:b {
                every day at 02:00 { timezone Australia/Sydney; calendar biz }
                timezone Europe/Vienna
            }
        "#,
        );
        assert!(errors(&diags).is_empty(), "unexpected: {diags:?}");
    }

    #[test]
    fn placeholder_timezone_is_not_checked() {
        // `{vars.tz}` resolves at compile time — nothing to validate statically,
        // and it still counts as "a zone is declared" for the #427 warning.
        let diags = validate_src(
            r#"
            vars { tz "Europe/Vienna" }
            defaults { timezone {vars.tz} }
            job a:b { every day at 02:00 }
        "#,
        );
        assert!(errors(&diags).is_empty(), "unexpected: {diags:?}");
        assert!(utc_warnings(&diags).is_empty(), "unexpected: {diags:?}");
    }

    // ── UTC-default warning (issue #427) ──────────────────────────────────────

    fn utc_warnings(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
        warnings(diags)
            .into_iter()
            .filter(|d| d.message.contains("interpreted as UTC"))
            .collect()
    }

    #[test]
    fn daily_schedule_without_timezone_warns() {
        let diags = validate_src(r#"job billing:invoice { every day at 03:00 }"#);
        assert!(errors(&diags).is_empty(), "must not be an error: {diags:?}");
        let warns = utc_warnings(&diags);
        assert_eq!(warns.len(), 1, "got: {diags:?}");
        assert!(
            warns[0]
                .message
                .contains("declare 'timezone' to be explicit"),
            "got: {}",
            warns[0].message
        );
    }

    #[test]
    fn weekday_and_monthly_schedules_without_timezone_warn() {
        let diags = validate_src(
            r#"
            job a:weekly { every monday at 03:00 }
            job a:monthly { every 1st of month at 06:00 }
        "#,
        );
        assert_eq!(utc_warnings(&diags).len(), 2, "got: {diags:?}");
    }

    #[test]
    fn interval_schedule_without_timezone_is_quiet() {
        // Interval arithmetic is zone-independent — nothing to warn about.
        let diags = validate_src(r#"job etl:sync { every 15 minutes }"#);
        assert!(utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn once_schedule_without_timezone_is_quiet() {
        // An offset-less `once` value is parsed as UTC regardless of the job's
        // timezone, so suggesting a `timezone` here would be a false promise.
        let diags = validate_src(r#"job migration:v2 { once at 2026-04-01T03:00:00Z }"#);
        assert!(utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn job_key_with_an_empty_segment_is_an_error() {
        for key in [":x", "a:", "a:b:", "\"a::b\""] {
            let diags = validate_src(&format!("job {key} {{ every 5 minutes }}"));
            assert!(
                errors(&diags)
                    .iter()
                    .any(|d| d.message.contains("empty segment")),
                "{key}: {diags:?}"
            );
        }
        assert!(errors(&validate_src("job a:b:c { every 5 minutes }")).is_empty());
    }

    #[test]
    fn defaults_after_jobs_or_imports_warns() {
        // Review 2026-10-24, F-15.
        for src in [
            "import ./calendars.croniq\ndefaults { timezone Europe/Vienna }",
            "job a:b { every 5 minutes }\ndefaults { timeout 5m }",
        ] {
            let diags = validate_src(src);
            assert!(
                diags
                    .iter()
                    .any(|d| d.severity == Severity::Warning
                        && d.message.contains("declared after it")),
                "{src}: {diags:?}"
            );
        }
        let diags =
            validate_src("vars { x 1 }\ndefaults { timeout 5m }\njob a:b { every 5 minutes }");
        assert!(
            !diags
                .iter()
                .any(|d| d.message.contains("declared after it")),
            "{diags:?}"
        );
    }

    // ── alerts { } (review 2026-10-24, F-12) ─────────────────────────────────

    #[test]
    fn alert_mistakes_that_used_to_compile_to_silence_are_errors() {
        let ch = r#"channel "oncall" { shell "/bin/page" }"#;
        for (body, needle) in [
            (
                r#"rule "r" { when job_faild; channels "oncall" }"#,
                "did you mean 'job_failed'",
            ),
            (
                r#"rule "r" { job_key "*"; channels "oncall" }"#,
                "has no `when`",
            ),
            (
                r#"rule "r" { when job_sla_missed; channels "oncall" }"#,
                "needs `expected_within`",
            ),
            (
                r#"rule "r" { when job_blocked; channels "oncall" }"#,
                "needs `expected_within`",
            ),
            (
                r#"rule "r" { when job_failed; channels "oncal" }"#,
                "not declared",
            ),
            (
                r#"channel "x" { shell "/x"; webhok "https://h" }"#,
                "did you mean 'webhook'",
            ),
            (
                r#"rule "r" { when job_failed; channels "oncall"; throttle soon }"#,
                "not a duration",
            ),
            (
                r#"rule "r" { when job_failed; channels "oncall"; min_consecutive x }"#,
                "whole number",
            ),
            (
                r#"rule "r" { when job_failed; channels "oncall"; dead_letter maybe }"#,
                "`true` or `false`",
            ),
            (
                r#"channel "y" { sign hmac s3cret; shell "/x" }"#,
                "`webhook` only",
            ),
            (
                r#"channel "y" { webhook "https://h"; sign sha1 x }"#,
                "sign hmac <secret>",
            ),
            (
                r#"channel "y" { webhook "https://h"; timeout 5d }"#,
                "not a duration",
            ),
            (
                r#"channel "y" { shell "/a"; email "a@b" }"#,
                "more than one kind",
            ),
            (r#"rul "r" { when job_failed }"#, "unknown block 'rul'"),
            (
                r#"rule "dup" { when job_failed; channels "oncall" }
                rule "dup" { when job_failed; channels "oncall" }"#,
                "duplicate alert rule",
            ),
        ] {
            let src = format!("alerts {{ {ch}\n {body} }}");
            let diags = validate_src(&src);
            let errs = errors(&diags);
            assert_eq!(errs.len(), 1, "{body}: {diags:?}");
            assert!(
                errs[0].message.contains(needle),
                "{body}: {}",
                errs[0].message
            );
        }
    }

    #[test]
    fn a_channel_without_a_kind_is_an_error() {
        let diags = validate_src(r#"alerts { channel "x" { timeout 5s } }"#);
        assert!(
            errors(&diags)
                .iter()
                .any(|d| d.message.contains("has no kind")),
            "{diags:?}"
        );
    }

    #[test]
    fn a_rule_without_channels_warns() {
        let diags = validate_src(r#"alerts { rule "r" { when job_failed } }"#);
        assert!(errors(&diags).is_empty(), "{diags:?}");
        assert!(diags.iter().any(|d| d.message.contains("notifies no one")));
    }

    #[test]
    fn channel_references_are_not_checked_across_imports() {
        let diags = validate_src(
            "import ./alerts.croniq\nalerts { rule \"r\" { when job_failed; channels \"elsewhere\" } }",
        );
        assert!(errors(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn readme_croniqfile_example_validates() {
        // The README's annotated Croniqfile — including its `alerts { }`
        // block — must stay a file `croniq validate` accepts.
        let readme = include_str!("../../../README.md").replace("\r\n", "\n");
        let block = readme
            .split("```")
            .find(|b| b.contains("alerts {") && b.contains("rule \"billing-fail\""))
            .expect("README has an annotated Croniqfile with alerts");
        let src = block
            .split_once('\n')
            .map(|(_, rest)| rest)
            .unwrap_or(block);
        let ast = Parser::parse(src).unwrap_or_else(|e| panic!("README Croniqfile: {e:?}"));
        let diags = validate(&ast);
        assert!(errors(&diags).is_empty(), "README Croniqfile: {diags:?}");
    }

    /// The README's "Croniqfile reference" names these spellings; each must
    /// parse and validate clean.
    #[test]
    fn readme_reference_spellings_validate() {
        for schedule in [
            "every 15 minutes",
            "every 1 hour",
            "every 15m",
            "every 30s",
            "every 2h",
            "every day at 02:00",
            "every monday wednesday at 09:00",
            "every weekday at 09:00",
            "every weekend at 10:00",
            "every Mon..Fri at 08:30",
            "every 1st 15th of month at 03:00",
            "every last of month at 23:00",
            "once at 2026-12-31T23:00:00Z",
            "disabled",
            "ephemeral every 5 seconds",
            "every day at 02:00 { timezone Europe/Vienna; not_before 2026-01-01T00:00:00Z; not_after 2026-12-31T23:59:59Z }",
        ] {
            let src = format!("job a:b {{ {schedule}\n timezone UTC }}");
            let ast = Parser::parse(&src).unwrap_or_else(|e| panic!("{schedule}: {e:?}"));
            let diags = validate(&ast);
            assert!(errors(&diags).is_empty(), "{schedule}: {diags:?}");
        }
        let diags = validate_src(
            r#"calendar c { timezone UTC
                 include weekly monday friday; include weekly Mon; include weekly weekday
                 include weekly "Mon".."Fri"; include monthly 1 15
                 exclude annual 12-25; exclude annual 2026-04-06
                 include window "08:00".."18:00" }"#,
        );
        assert!(errors(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn bare_timezone_is_an_error_everywhere() {
        // Review 2026-10-24, F-4: a bare `timezone` reset an inherited zone to
        // UTC with a green `validate`.
        for src in [
            "defaults { timezone Europe/Vienna }\njob a:b { every day at 02:00; timezone }",
            "defaults { timezone }\njob a:b { every 5 minutes }",
            "job a:b { every day at 02:00 { timezone } }",
        ] {
            let diags = validate_src(src);
            let errs = errors(&diags);
            assert_eq!(errs.len(), 1, "{src}: {diags:?}");
            assert!(errs[0].message.contains("needs a zone name"), "{src}");
        }
    }

    #[test]
    fn job_time_values_that_do_not_parse_are_errors() {
        // Review 2026-10-24, D-8 / F-5: each of these used to compile to "no
        // constraint" with a green `validate`.
        for body in [
            "every 5 minutes; window 8:00-18:00",
            "every 5 minutes; window 08:00..25:00",
            "every 5 minutes; window",
            r#"every 5 minutes { not_after "2026-12-31" }"#,
            r#"every 5 minutes { not_before "2026-12-31T00:00:00" }"#,
            "once at 2026-04-31T03:00:00Z",
        ] {
            let diags = validate_src(&format!("job a:b {{ {body} }}"));
            assert_eq!(errors(&diags).len(), 1, "{body}: {diags:?}");
        }
    }

    #[test]
    fn job_time_values_that_parse_are_accepted() {
        for body in [
            "every 5 minutes; timezone UTC; window 08:00..18:00",
            "every 5 minutes; timezone UTC; window 22:00..06:00",
            r#"every 5 minutes { not_before "2026-01-01T00:00:00Z"; not_after "2026-12-31T23:59:59+01:00" }"#,
            "every 5 minutes { not_after {env.END} }",
            "once at 2026-04-30T03:00:00Z",
            "once at 2026-04-30T03:00:00",
        ] {
            let diags = validate_src(&format!("job a:b {{ {body} }}"));
            assert!(errors(&diags).is_empty(), "{body}: {diags:?}");
        }
    }

    #[test]
    fn job_time_check_can_be_left_to_the_loader() {
        let ast = Parser::parse("job a:b { once at 2026-04-31T03:00:00Z }").unwrap();
        let diags = validate_with(
            &ast,
            Options {
                check_job_times: false,
                ..Options::default()
            },
        );
        assert!(errors(&diags).is_empty(), "{diags:?}");
    }

    #[test]
    fn window_on_an_interval_job_without_timezone_warns() {
        // The window gate is evaluated in the *job's* zone, so an interval job
        // with a window is zone-sensitive even though its schedule is not.
        let diags = validate_src(r#"job etl:sync { every 15 minutes; window 08:00..18:00 }"#);
        assert_eq!(utc_warnings(&diags).len(), 1, "got: {diags:?}");
    }

    #[test]
    fn defaults_timezone_silences_the_warning() {
        let diags = validate_src(
            r#"
            defaults { timezone Europe/Vienna }
            job billing:invoice { every day at 03:00 }
        "#,
        );
        assert!(utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn job_level_timezone_silences_the_warning() {
        let diags = validate_src(
            r#"job billing:invoice { every day at 03:00
                                     timezone Europe/Vienna }"#,
        );
        assert!(utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn schedule_option_timezone_silences_the_warning() {
        let diags = validate_src(
            r#"job billing:invoice { every day at 03:00 { timezone Europe/Vienna } }"#,
        );
        assert!(utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn defaults_timezone_after_a_job_does_not_silence_it() {
        // compile_job inherits `defaults` in item order, so a block declared
        // after the job does not apply to it — the warning must agree.
        let diags = validate_src(
            r#"
            job billing:invoice { every day at 03:00 }
            defaults { timezone Europe/Vienna }
        "#,
        );
        assert_eq!(utc_warnings(&diags).len(), 1, "got: {diags:?}");
    }

    #[test]
    fn an_invalid_timezone_does_not_also_warn_about_utc() {
        // One diagnostic per problem: the zone is wrong, not missing.
        let diags =
            validate_src(r#"job billing:invoice { every day at 03:00 { timezone Europe/Berln } }"#);
        assert_eq!(timezone_errors(&diags).len(), 1, "got: {diags:?}");
        assert!(utc_warnings(&diags).is_empty(), "got: {diags:?}");
    }

    #[test]
    fn defaults_after_job_does_not_reject_earlier_job() {
        // A defaults block declared *after* a job does not apply to it, matching
        // compile_job's in-order handling — so no false-positive rejection.
        let diags = validate_src(
            r#"
            job etl:sync { every 1 minute; singleton }
            defaults { execution_mode ephemeral }
        "#,
        );
        assert!(
            !has_ephemeral_guard_error(&diags),
            "a later defaults block must not retroactively reject an earlier job, got: {diags:?}"
        );
    }

    // ─── Shared concurrency groups (issue #546) ──────────────────────────────

    fn group_errors(src: &str) -> Vec<String> {
        let ast = crate::parser::Parser::parse(src).unwrap();
        validate(&ast)
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.message)
            .collect()
    }

    #[test]
    fn valid_concurrency_group_and_reference_pass() {
        let msgs = group_errors(
            "concurrency_group api-x { max_concurrent 1 }\n\
             job sync:tickets { every day at 03:00\n concurrency_group api-x }\n",
        );
        assert!(msgs.is_empty(), "{msgs:?}");
    }

    #[test]
    fn duplicate_concurrency_group_name_is_an_error() {
        let msgs = group_errors(
            "concurrency_group api-x { max_concurrent 1 }\n\
             concurrency_group api-x { max_concurrent 2 }\n",
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("duplicate concurrency_group name 'api-x'")),
            "{msgs:?}"
        );
    }

    #[test]
    fn unresolved_group_reference_is_an_error() {
        let msgs =
            group_errors("job sync:tickets { every day at 03:00\n concurrency_group api-x }\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("concurrency_group 'api-x' referenced in job")),
            "{msgs:?}"
        );
    }

    #[test]
    fn group_without_max_concurrent_is_an_error() {
        let msgs = group_errors("concurrency_group api-x { }\n");
        assert!(
            msgs.iter().any(|m| m.contains("has no `max_concurrent`")),
            "{msgs:?}"
        );
    }

    #[test]
    fn group_with_zero_max_concurrent_is_an_error() {
        let msgs = group_errors("concurrency_group api-x { max_concurrent 0 }\n");
        assert!(
            msgs.iter().any(|m| m.contains("must be greater than zero")),
            "{msgs:?}"
        );
    }

    #[test]
    fn group_with_non_numeric_max_concurrent_is_an_error() {
        let msgs = group_errors("concurrency_group api-x { max_concurrent lots }\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("requires a positive integer, got 'lots'")),
            "{msgs:?}"
        );
    }

    #[test]
    fn concurrency_group_without_a_name_argument_is_an_error() {
        let msgs = group_errors(
            "concurrency_group api-x { max_concurrent 1 }\n\
             job sync:tickets { every day at 03:00\n concurrency_group }\n",
        );
        assert!(
            msgs.iter().any(|m| m.contains("requires the name of a")),
            "{msgs:?}"
        );
    }

    /// The #302 rejection extended to groups, with the sharper reason: an
    /// ephemeral member is blocked by the budget without counting toward it,
    /// so the shared limit reads as free while the job runs.
    #[test]
    fn concurrency_group_on_an_ephemeral_job_is_an_error() {
        let msgs = group_errors(
            "concurrency_group api-x { max_concurrent 1 }\n\
             job a:b { ephemeral every 5 minutes\n concurrency_group api-x }\n",
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("has no effect on the `ephemeral` job 'a:b'")
                    && m.contains("without ever counting toward it")),
            "{msgs:?}"
        );
    }

    #[test]
    fn concurrency_group_on_a_defaults_ephemeral_job_is_an_error() {
        let msgs = group_errors(
            "defaults { execution_mode ephemeral }\n\
             concurrency_group api-x { max_concurrent 1 }\n\
             job a:b { every 5 minutes\n concurrency_group api-x }\n",
        );
        assert!(
            msgs.iter()
                .any(|m| m.contains("`concurrency_group` has no effect")),
            "{msgs:?}"
        );
    }

    #[test]
    fn unknown_directive_in_a_concurrency_group_block_is_an_error() {
        let msgs = group_errors("concurrency_group api-x { max_concurent 1 }\n");
        assert!(
            msgs.iter()
                .any(|m| m.contains("unknown directive 'max_concurent'")),
            "{msgs:?}"
        );
    }

    // ── built-in retry policy (issue #983) ──────────────────────────────────

    fn retry_warnings(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
        warnings(diags)
            .into_iter()
            .filter(|d| d.message.contains("built-in policy"))
            .collect()
    }

    #[test]
    fn job_without_retry_warns_once_per_file() {
        let diags = validate_src(
            r#"
            job a:one   { every 5 minutes }
            job a:two   { every 5 minutes }
            job a:three { every 5 minutes }
            job a:four  { every 5 minutes }
            job a:own   { every 5 minutes; retry fixed { max_attempts 1 } }
        "#,
        );
        assert!(errors(&diags).is_empty(), "must not be an error: {diags:?}");
        let found = retry_warnings(&diags);
        assert_eq!(found.len(), 1, "one warning for the file: {diags:?}");
        let msg = &found[0].message;
        assert!(
            msg.starts_with("4 jobs 'a:one', 'a:two', 'a:three', and 1 more declare"),
            "{msg}"
        );
        assert!(!msg.contains("a:own"), "{msg}");
        assert!(
            msg.contains("exponential { max_attempts 3; base 2s; cap 30s; jitter 0.25 }"),
            "names the built-in values: {msg}"
        );
        assert!(msg.contains("retry none"), "names the way out: {msg}");
    }

    #[test]
    fn single_job_without_retry_reads_in_the_singular() {
        let diags = validate_src("job a:b { every 5 minutes }");
        let found = retry_warnings(&diags);
        assert_eq!(found.len(), 1, "{diags:?}");
        assert!(
            found[0]
                .message
                .starts_with("job 'a:b' declares no `retry`"),
            "{:?}",
            found[0]
        );
    }

    #[test]
    fn defaults_retry_silences_the_retry_warning() {
        for defaults in ["retry exponential { max_attempts 5 }", "retry none { }"] {
            let diags = validate_src(&format!(
                "defaults {{ {defaults} }}\njob a:b {{ every 5 minutes }}"
            ));
            assert!(retry_warnings(&diags).is_empty(), "{defaults}: {diags:?}");
        }
    }

    #[test]
    fn defaults_retry_after_a_job_does_not_silence_it() {
        // compile_job inherits only from a `defaults` block above the job.
        let diags = validate_src(
            r#"
            job a:b { every 5 minutes }
            defaults { retry none { } }
            job a:c { every 5 minutes }
        "#,
        );
        let found = retry_warnings(&diags);
        assert_eq!(found.len(), 1, "{diags:?}");
        assert!(
            found[0].message.starts_with("job 'a:b' declares"),
            "{:?}",
            found[0]
        );
    }

    #[test]
    fn ephemeral_job_without_retry_does_not_warn() {
        // Ephemeral executions are never retried.
        let diags = validate_src(
            r#"
            defaults { execution_mode ephemeral }
            job a:b { every 5 minutes }
            job a:c { every 5 minutes; execution_mode ephemeral }
        "#,
        );
        assert!(retry_warnings(&diags).is_empty(), "{diags:?}");
    }
}
