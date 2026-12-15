//! Write-time checks for schedule and calendar rows that arrive through an API
//! rather than through the Croniqfile.
//!
//! The Croniqfile gets its values checked by the compiler. A row written by
//! `POST /v1/schedules`, `PUT /v1/calendars/{id}` or one of the MCP tools that
//! mirror them only reaches the loader later, and the loader fails such a row
//! closed rather than refusing it: an unparseable `cron_expression` became "no
//! trigger" and the job silently left the scheduler, a typo in `window` became
//! "no window" (review 2026-10-24, P-6). The HTTP handlers and the MCP tools
//! each grew their own subset of checks, so the same row was refused on one
//! surface and accepted on the other (P-8).
//!
//! These are the stateless halves, in one place for both surfaces. The checks
//! that need server state (does the Croniqfile own this name, is this calendar
//! known) live with the handlers in `croniq-server` and reach the MCP through
//! its host hook. Each function treats `None` and an empty string as "unset",
//! the convention the update endpoints use to clear a field.

use crate::schedule::{MAX_INTERVAL_SECONDS, Schedule};
use crate::trigger::TimeWindow;

/// Why a value was refused: a stable machine-readable `code` (the `error`
/// field of the HTTP body) and a message for the person who sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputError {
    pub code: &'static str,
    pub message: String,
}

impl InputError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// Build a runtime [`Schedule`] from a persisted `cron_expression`.
///
/// API-created triggers store interval shorthand (`"5m"`, `"300"`,
/// `"*/5 * * * *"`) or a DSL schedule line; DSL-synthesized and adopted
/// triggers store a canonical DSL
/// schedule line (`"every day at 02:00"`). The shorthand is tried first, then
/// the full DSL grammar. Malformed expressions yield `None`.
///
/// This is what the loader builds a stored trigger from, so [`check_schedule`]
/// accepting a value means the loader can schedule it.
pub fn schedule_from_expr(expr: &str) -> Option<Schedule> {
    if let Some(seconds) = parse_interval_seconds(expr) {
        return Some(Schedule::Interval { seconds });
    }
    let kind = croniq_config::parser::parse_schedule_expr(expr).ok()?;
    Schedule::from_ast(&kind).ok()
}

/// The interval shorthand an API trigger may carry: `"300"`, `"30s"`, `"5m"`,
/// `"1h"` or `"*/N * * * *"` (every N minutes), at most
/// [`MAX_INTERVAL_SECONDS`] long.
///
/// The `*/N` form is the one cron expression accepted, and only with every
/// other field a wildcard. It used to look at the first field alone, so
/// `*/5 2 * * *` ("every 5 minutes during 02:xx") read as an unconditional
/// 5-minute interval (issue #1004). Any other field restricts *when* the
/// interval runs, which an interval cannot say, so such an expression is not
/// shorthand and [`check_schedule`] refuses it.
///
/// Every form is an interval counted from when the trigger is built — the
/// registration, or the restart that rebuilds it — not aligned to the clock
/// as cron's steps are: `*/15 * * * *` registered at 10:03 fires at 10:18,
/// 10:33, … where cron fires at 10:15, 10:30. The Croniqfile's
/// `every 15 minutes` behaves the same; the DSL has no clock-aligned
/// sub-daily form, only wall-clock times (`every day at 02:00`, weekday and
/// monthly lines).
pub fn parse_interval_seconds(s: &str) -> Option<u64> {
    match interval_shorthand(s)? {
        Shorthand::Seconds(n) => Some(n),
        Shorthand::TooLong => None,
    }
}

/// What [`interval_shorthand`] found.
enum Shorthand {
    /// A usable interval.
    Seconds(u64),
    /// Shorthand in form, but longer than [`MAX_INTERVAL_SECONDS`] — or too
    /// long to compute at all. `v * 3600` used to be unchecked: a panic in a
    /// debug build, a wrapped interval in a release one, and an unwrapped one
    /// panicked chrono when the trigger was built (review 2026-12-15).
    TooLong,
}

/// Recognise interval shorthand by its form first and its size second, so a
/// value that is shorthand but too long is refused as exactly that rather
/// than as "does not parse".
fn interval_shorthand(s: &str) -> Option<Shorthand> {
    let s = s.trim();
    let (count, unit) = if let Some(rest) = s.strip_prefix("*/") {
        let mut fields = rest.split_whitespace();
        let n = fields.next()?;
        let others: Vec<&str> = fields.collect();
        // `*/N` alone, or `*/N * * * *`: nothing else may narrow it.
        if !(others.is_empty() || (others.len() == 4 && others.iter().all(|f| *f == "*"))) {
            return None;
        }
        (n, 60)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600)
    } else {
        (s, 1)
    };
    // `u64::from_str` takes one leading `+`; the shorthand always did.
    let digits = count.strip_prefix('+').unwrap_or(count);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit)) {
        Some(n) if n <= MAX_INTERVAL_SECONDS => Some(Shorthand::Seconds(n)),
        _ => Some(Shorthand::TooLong),
    }
}

/// How many characters of a caller's value a refusal quotes.
const ECHO_MAX_CHARS: usize = 100;

/// A caller's value as a refusal quotes it: at most [`ECHO_MAX_CHARS`]
/// characters and an ellipsis, Debug-quoted so a newline or other control
/// character prints escaped.
///
/// The refusal goes into the `400` body and into the `tracing::warn!` of the
/// handler that refused it. Echoed whole, an authenticated caller could write
/// up to the request body limit (~2 MB) into one log line per request, and a
/// newline in it split the line and could forge the next one (security
/// review 2026-12-15, S2).
pub fn shown(value: &str) -> String {
    let mut chars = value.chars();
    let head: String = chars.by_ref().take(ECHO_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head:?}…")
    } else {
        format!("{head:?}")
    }
}

/// Refuse a job key the API must not store or dispatch (security review
/// 2026-12-15).
///
/// A job key travels into every `tracing!` line that names the job, into
/// metric labels, alerts, the dashboard and each work assignment. Nothing
/// checked it on the way in, so a caller could create a job whose key was
/// empty, ~2 MB long, or carried CR/LF or ANSI escapes.
///
/// The rule is the runner SDKs' assignment guard, so server and runners agree
/// on what a job key is: `sdks/dotnet/src/Croniq.Runner.Sdk/Internal/
/// IdentifierGuard.cs` (and its siblings in every SDK) refuses an assignment
/// whose key is empty, longer than 256 Unicode scalar values or carries a
/// control character — such a job could be stored but never run. The server
/// also refuses leading and trailing whitespace. The DSL grammar
/// `namespace:name[:variant]` is deliberately not required: the API has always
/// accepted other shapes. See [`croniq_config::validate::job_key_problem`],
/// which the Croniqfile validator shares.
///
/// Only write paths run this. A lookup by key (`GET`/`DELETE
/// /v1/jobs/{key}`) does not, so a row stored before the check can still be
/// read and deleted.
pub fn check_job_key(key: &str) -> Result<(), InputError> {
    match croniq_config::validate::job_key_problem(key) {
        None => Ok(()),
        Some(problem) => Err(InputError::new(
            "invalid_job_key",
            format!(
                "job key {} {}: a job key is 1 to {} characters, with no control characters \
                 and no leading or trailing whitespace",
                shown(key),
                problem.describe(),
                croniq_config::validate::MAX_JOB_KEY_CHARS,
            ),
        )),
    }
}

/// Does `expr` look like a cron expression — `@daily`, or five to seven
/// fields made only of cron tokens?
///
/// It used to want a `*` as well, so a fully specified line such as
/// `0 2 1 1 1` got no hint (review 2026-12-15, finding 9). Five and six
/// fields are the common forms; seven is Quartz with a year. A DSL line never
/// qualifies: its words are not cron tokens.
fn looks_like_cron(expr: &str) -> bool {
    let expr = expr.trim();
    if expr.starts_with('@') {
        return true;
    }
    let fields: Vec<&str> = expr.split_whitespace().collect();
    (5..=7).contains(&fields.len())
        && fields.iter().all(|f| is_cron_field(f))
        && fields
            .iter()
            .any(|f| f.bytes().any(|b| b.is_ascii_digit() || b == b'*'))
}

/// One cron field: numbers, `*`, `?`, month and weekday names, joined by
/// `,`, `-`, `/` or `#`, with the `L`/`W` suffixes some dialects allow.
fn is_cron_field(field: &str) -> bool {
    const NAMES: [&str; 19] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec", "sun",
        "mon", "tue", "wed", "thu", "fri", "sat",
    ];
    field.split([',', '-', '/', '#']).all(|part| {
        let lower = part.to_ascii_lowercase();
        let number = lower.trim_end_matches(['l', 'w']);
        part == "*"
            || part == "?"
            || NAMES.contains(&lower.as_str())
            || matches!(lower.as_str(), "l" | "lw")
            || (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// What to say about a refused `expr` that looks like a cron expression.
///
/// Cron is not a schedule the API accepts (issue #1004): the stored value is
/// read by [`schedule_from_expr`], which knows interval shorthand and the DSL
/// grammar only. A plain `0 2 * * *` used to be stored with `200` and never
/// fired. The CLI already translates cron (`croniq convert`); the refusal
/// names the translation when the converter has one, so the caller can
/// resend it, and points at the command otherwise.
///
/// A translation to an interval is never called "equivalent", warnings or
/// not: the interval counts from registration, cron's steps from the top of
/// the hour, so `0 */2 * * *` and `every 2 hours` fire at different times
/// (review 2026-12-15, finding 4).
fn cron_hint(expr: &str) -> Option<String> {
    if !looks_like_cron(expr) {
        return None;
    }
    let Ok(converted) = croniq_config::convert::convert(expr) else {
        return Some(
            "; standard cron is not accepted here, translate it with `croniq convert`".to_string(),
        );
    };
    let schedule = shown(&converted.schedule);
    let interval = matches!(
        schedule_from_expr(&converted.schedule),
        Some(Schedule::Interval { .. })
    );
    Some(if interval {
        format!(
            "; standard cron is not accepted here, the closest Croniqfile schedule is {schedule}, \
             which counts from when the job is registered rather than from the top of the hour \
             as cron does (`croniq convert`)"
        )
    } else if converted.warnings.is_empty() {
        format!(
            "; standard cron is not accepted here, its Croniqfile equivalent is {schedule} (`croniq convert`)"
        )
    } else {
        format!(
            "; standard cron is not accepted here, the closest Croniqfile equivalent is {schedule} (run `croniq convert` to see what it leaves out)"
        )
    })
}

/// Refuse a `cron_expression` the loader could not turn into a schedule
/// (P-6). Absent is allowed — a trigger row without an expression is how a
/// schedule is parked — but a blank one is not: it is the same "never fires"
/// as a typo, reached by a different keystroke.
///
/// Interval shorthand longer than [`MAX_INTERVAL_SECONDS`] is refused with
/// its own message: the loader cannot build it either, and before the cap it
/// was stored and panicked the scheduler (review 2026-12-15).
pub fn check_schedule(expr: Option<&str>) -> Result<(), InputError> {
    let Some(expr) = expr else { return Ok(()) };
    if let Some(Shorthand::TooLong) = interval_shorthand(expr) {
        return Err(InputError::new(
            "invalid_schedule",
            format!(
                "schedule {} is longer than the longest interval allowed (10 years); a job that fires that rarely is a `once at …` schedule",
                shown(expr)
            ),
        ));
    }
    let refuse = || {
        InputError::new(
            "invalid_schedule",
            format!(
                "schedule {} does not parse: use interval shorthand (\"30s\", \"5m\", \"1h\", \"*/5 * * * *\") or a Croniqfile schedule line (\"every day at 02:00\"){}",
                shown(expr),
                cron_hint(expr).unwrap_or_default()
            ),
        )
    };
    match schedule_from_expr(expr) {
        // An interval of zero would fire on every tick.
        Some(Schedule::Interval { seconds: 0 }) => Err(InputError::new(
            "invalid_schedule",
            "an interval schedule must be longer than zero seconds",
        )),
        Some(_) => Ok(()),
        None => Err(refuse()),
    }
}

/// The stored form of an optional field the checks here treat as unset:
/// `None` for an absent, empty or blank value, the value otherwise.
///
/// The checks pass `""` as "unset", so a handler that stored the request
/// field as sent wrote `Some("")`: a zone `timezone::parse` refuses and a
/// calendar nobody defines, and the loader paused the job for either
/// (review 2026-12-15, finding 5). Every create path runs its optional
/// strings through this before writing them.
pub fn unset_if_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// Refuse a daily `window` that does not parse as `HH:MM..HH:MM` (P-6).
pub fn check_window(window: Option<&str>) -> Result<(), InputError> {
    let Some(window) = window.filter(|w| !w.is_empty()) else {
        return Ok(());
    };
    if TimeWindow::parse(window).is_some() {
        Ok(())
    } else {
        Err(InputError::new(
            "invalid_window",
            format!(
                "window {} does not parse: expected HH:MM..HH:MM, e.g. 02:00..06:00",
                shown(window)
            ),
        ))
    }
}

/// Refuse a `timezone` that is not an IANA zone name (issue #426), with the
/// did-you-mean from `croniq_config::timezone`.
pub fn check_timezone(timezone: Option<&str>) -> Result<(), InputError> {
    let Some(name) = timezone.filter(|t| !t.is_empty()) else {
        return Ok(());
    };
    // The did-you-mean message quotes the value whole. A zone name is a few
    // dozen characters of ASCII; anything else gets the capped echo instead
    // (security review 2026-12-15, S2).
    if name.chars().count() > ECHO_MAX_CHARS || name.chars().any(char::is_control) {
        return Err(InputError::new(
            "unknown_timezone",
            format!("unknown timezone {}", shown(name)),
        ));
    }
    croniq_config::timezone::parse(name)
        .map(|_| ())
        .map_err(|e| InputError::new("unknown_timezone", e.to_string()))
}

/// Validate free-form calendar rules with the calendar-body parser plus
/// semantic validation (#356).
///
/// The MCP tools used to run the parser only, so a rule the loader rejects
/// (`include weekly funday`) was refused over HTTP and stored over `/mcp`
/// (P-8).
pub fn check_calendar_rules(rules: &str) -> Result<(), InputError> {
    if rules.trim().is_empty() {
        return Ok(());
    }
    // A dedicated entry point rather than splicing the text into a synthetic
    // `calendar { … }` block: it refuses braces and placeholders, which a
    // stored calendar would otherwise resolve against the server's own
    // environment and files (review 2026-10-24, F-2/F-11).
    let ast = croniq_config::parser::Parser::parse_calendar_rules("__validate__", rules)
        .map_err(|e| InputError::new("invalid_rules", e.to_string()))?;
    let errors: Vec<String> = croniq_config::validate::validate(&ast)
        .into_iter()
        .filter(|d| d.severity == croniq_config::validate::Severity::Error)
        .map(|d| d.message)
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(InputError::new("invalid_rules", errors.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_accepts_shorthand_and_dsl_lines() {
        for ok in ["5m", "300", "1h", "*/5 * * * *", "every day at 02:00"] {
            assert_eq!(check_schedule(Some(ok)), Ok(()), "{ok}");
        }
        assert_eq!(check_schedule(None), Ok(()));
    }

    #[test]
    fn schedule_refuses_what_the_loader_cannot_build() {
        for bad in ["jeden Tag", "", "every day at 25:00", "0", "0m"] {
            let err = check_schedule(Some(bad)).unwrap_err();
            assert_eq!(err.code, "invalid_schedule", "{bad}");
        }
    }

    /// Issue #1004: plain cron used to be stored and never fire.
    #[test]
    fn schedule_refuses_cron_and_names_the_translation() {
        let err = check_schedule(Some("0 2 * * *")).unwrap_err();
        assert_eq!(err.code, "invalid_schedule");
        assert!(
            err.message.contains("\"every day at 02:00\""),
            "{}",
            err.message
        );
        assert!(err.message.contains("croniq convert"), "{}", err.message);

        // Six fields: no translation, still the pointer at the command.
        let err = check_schedule(Some("0 0 2 * * *")).unwrap_err();
        assert!(err.message.contains("croniq convert"), "{}", err.message);

        // Not cron-shaped: no cron talk.
        let err = check_schedule(Some("jeden Tag")).unwrap_err();
        assert!(!err.message.contains("croniq convert"), "{}", err.message);
    }

    /// Issue #1004: `*/N` followed by anything but wildcards is not an
    /// interval — the other fields restrict when it runs.
    #[test]
    fn step_shorthand_needs_every_other_field_to_be_a_wildcard() {
        assert_eq!(parse_interval_seconds("*/5 * * * *"), Some(300));
        assert_eq!(parse_interval_seconds("*/5"), Some(300));
        for narrowed in [
            "*/5 2 * * *",
            "*/5 * * * 1-5",
            "*/5 * 1 * *",
            "*/5 * * * * *",
        ] {
            assert_eq!(parse_interval_seconds(narrowed), None, "{narrowed}");
            assert_eq!(
                check_schedule(Some(narrowed)).unwrap_err().code,
                "invalid_schedule",
                "{narrowed}"
            );
        }
    }

    /// Review 2026-12-15, finding 3: `9999999999999s` passed the check, was
    /// stored, and panicked when the trigger was built — on every boot.
    #[test]
    fn schedule_refuses_an_interval_longer_than_the_maximum() {
        for too_long in ["9999999999999s", "9999999999999", "999999999m", "99999999h"] {
            let err = check_schedule(Some(too_long)).unwrap_err();
            assert_eq!(err.code, "invalid_schedule", "{too_long}");
            assert!(err.message.contains("10 years"), "{}", err.message);
            assert!(schedule_from_expr(too_long).is_none(), "{too_long}");
        }
        assert_eq!(check_schedule(Some("87600h")), Ok(()), "ten years is fine");
    }

    /// The multiplication itself overflowed (`v * 3600`): a panic in a debug
    /// build, a wrapped, wrong interval in a release one.
    #[test]
    fn interval_shorthand_does_not_overflow() {
        for huge in [
            "6000000000000000h",
            "400000000000000000m",
            "*/400000000000000000",
        ] {
            assert_eq!(parse_interval_seconds(huge), None, "{huge}");
            assert!(check_schedule(Some(huge)).is_err(), "{huge}");
        }
    }

    /// Review 2026-12-15, finding 4: an interval counts from registration,
    /// cron's steps from the top of the hour — `0 */2 * * *` is not
    /// "equivalent" to `every 2 hours`, only the closest the DSL has.
    #[test]
    fn a_cron_that_becomes_an_interval_is_called_closest_not_equivalent() {
        for cron in ["0 */2 * * *", "* * * * *", "0 * * * *", "@hourly"] {
            let err = check_schedule(Some(cron)).unwrap_err();
            assert!(
                !err.message.contains("equivalent is"),
                "{cron}: {}",
                err.message
            );
            assert!(err.message.contains("closest"), "{cron}: {}", err.message);
            assert!(
                err.message.contains("croniq convert"),
                "{cron}: {}",
                err.message
            );
        }
        // A wall-clock translation is still exact.
        let err = check_schedule(Some("0 2 * * *")).unwrap_err();
        assert!(err.message.contains("equivalent is"), "{}", err.message);
    }

    /// Review 2026-12-15, finding 9: the cron heuristic wanted a `*`, so a
    /// fully specified cron got no hint.
    #[test]
    fn a_cron_without_a_wildcard_still_gets_the_hint() {
        for cron in [
            "0 2 1 1 1",
            "30 2 1-5 1,6 0",
            "0 9 1 JAN MON-FRI",
            "0 0 2 1 1 1",
        ] {
            let err = check_schedule(Some(cron)).unwrap_err();
            assert!(
                err.message.contains("croniq convert"),
                "{cron}: {}",
                err.message
            );
        }
        // Five words that are not cron stay without cron talk.
        let err = check_schedule(Some("every second friday of june")).unwrap_err();
        assert!(!err.message.contains("croniq convert"), "{}", err.message);
    }

    /// Security review 2026-12-15, S2: the refusal echoed the raw input in
    /// full into the 400 body and the `tracing::warn!` of register — up to the
    /// body limit, newlines included, which split and flooded log lines.
    #[test]
    fn a_refusal_echoes_a_capped_single_line_value() {
        let long = "x".repeat(10_000);
        for err in [
            check_schedule(Some(&long)).unwrap_err(),
            check_window(Some(&long)).unwrap_err(),
            check_timezone(Some(&long)).unwrap_err(),
        ] {
            assert!(
                err.message.len() < 1_000,
                "{}: {} bytes",
                err.code,
                err.message.len()
            );
            assert!(err.message.contains('…'), "{}", err.message);
        }
        let forged = "5m\nINFO forged log line\r\n";
        for err in [
            check_schedule(Some(forged)).unwrap_err(),
            check_window(Some(forged)).unwrap_err(),
            check_timezone(Some(forged)).unwrap_err(),
        ] {
            assert!(
                !err.message.contains('\n') && !err.message.contains('\r'),
                "{}: {:?}",
                err.code,
                err.message
            );
        }
    }

    #[test]
    fn window_must_be_a_range_of_times() {
        assert_eq!(check_window(Some("02:00..06:00")), Ok(()));
        assert_eq!(check_window(Some("")), Ok(()));
        assert_eq!(check_window(None), Ok(()));
        assert_eq!(
            check_window(Some("02:00-06:00")).unwrap_err().code,
            "invalid_window"
        );
    }

    #[test]
    fn timezone_must_be_iana() {
        assert_eq!(check_timezone(Some("Europe/Berlin")), Ok(()));
        assert_eq!(check_timezone(Some("")), Ok(()));
        assert_eq!(
            check_timezone(Some("Europe/Berln")).unwrap_err().code,
            "unknown_timezone"
        );
    }

    #[test]
    fn calendar_rules_get_semantic_validation() {
        assert_eq!(check_calendar_rules("include weekly weekday"), Ok(()));
        assert_eq!(check_calendar_rules("   "), Ok(()));
        assert_eq!(
            check_calendar_rules("include weekly funday")
                .unwrap_err()
                .code,
            "invalid_rules"
        );
        assert_eq!(
            check_calendar_rules("include {").unwrap_err().code,
            "invalid_rules"
        );
    }

    /// The rule the SDK assignment guards apply, plus surrounding whitespace.
    /// Not the DSL grammar: the API accepts other shapes.
    #[test]
    fn job_key_accepts_what_the_runners_accept() {
        for ok in [
            "billing:invoice",
            "billing:invoice:eu",
            "plain-name",
            "billing:monthly invoice",
            "räumung:büro",
            "🚀",
        ] {
            assert_eq!(check_job_key(ok), Ok(()), "{ok}");
        }
    }

    /// 256 two-byte characters are 512 bytes and still a valid key; one more
    /// is not. The bound counts scalar values, as the SDKs do.
    #[test]
    fn job_key_bound_counts_scalar_values_not_bytes() {
        assert_eq!(check_job_key(&"ä".repeat(256)), Ok(()));
        assert_eq!(check_job_key(&"🚀".repeat(256)), Ok(()));
        let err = check_job_key(&"ä".repeat(257)).unwrap_err();
        assert_eq!(err.code, "invalid_job_key");
        assert!(err.message.contains("longer than 256"), "{}", err.message);
    }

    #[test]
    fn job_key_refuses_empty_control_characters_and_surrounding_whitespace() {
        for bad in [
            "",
            "api:job\nINFO forged",
            "api:job\r",
            "api:\u{1b}[31mred",
            "api:\u{7f}",
            "api:\u{85}",
            "api:\u{9b}31m",
            " api:job",
            "api:job ",
            "\tapi:job",
        ] {
            let err = check_job_key(bad).unwrap_err();
            assert_eq!(err.code, "invalid_job_key", "{bad:?}");
        }
    }

    /// The refusal quotes the key the way every other refusal here does:
    /// capped, escaped, on one line — it goes into the `400` body and the
    /// handler's warning.
    #[test]
    fn job_key_refusal_echoes_a_capped_single_line_key() {
        let key = format!("api:\u{1b}[31m\n{}", "x".repeat(2_000_000));
        let message = check_job_key(&key).unwrap_err().message;
        assert!(message.len() < 400, "{} bytes", message.len());
        assert!(!message.contains('\n'), "{message:?}");
        assert!(!message.contains('\u{1b}'), "{message:?}");
        assert!(message.contains("\\u{1b}"), "{message:?}");
    }
}
