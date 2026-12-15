# Changelog

All notable changes to Croniq are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

**Upgrading from 0.52**, the changes that can need action:

- **An invalid job key is refused with `400 invalid_job_key`** on
  `POST /v1/jobs`, `POST /v1/jobs/register`, `POST /v1/schedules` and
  `POST /v1/trigger`, and by the MCP tools `create_job`, `create_schedule`,
  `enqueue_job` and `job_trigger`. A job key is now 1 to 256 characters, with
  no control characters and no leading or trailing whitespace. Any other
  shape the API accepted before still works; `namespace:name` is not
  required. Jobs, schedules and executions already stored under a key that
  breaks the rule are not touched: they keep working, can be read, and can be
  deleted with `DELETE /v1/jobs/{job_key}` (percent-encode the key). Such a key
  can no longer be created, so rename it by creating the job under a valid key
  and deleting the old one.

### Security

- **Job keys are checked at every write entry point** (security review
  2026-12-15). Nothing checked them, so an authenticated caller could create a
  job whose key was empty, as long as the ~2 MB body limit, or carried CR/LF
  or ANSI escapes. That key went into every log line naming the job, into
  metric labels, alerts, the dashboard and each work assignment, where the
  runner SDKs refuse it, so such a job could never run. The rule is the SDK
  assignment guard (non-empty, at most 256 Unicode scalar values, no control
  characters), plus no leading or trailing whitespace; it lives in
  `croniq_scheduler::input::check_job_key`, shared by the HTTP handlers and the
  MCP tools. The refusal quotes the key capped and on one line. Lookups by
  key do not run the check, and `DELETE /v1/jobs/{job_key}` logs the
  unchecked path key capped. The Croniqfile validator warns about a quoted
  job key that breaks the same rule (`job "a:b\n" { … }`); a warning rather
  than an error, so an existing file still loads. `openapi.yaml` documents the
  constraint as a `JobKey` schema.

## [0.52.0] - 2026-12-15

The API refuses schedules it cannot run instead of storing them silently,
a job's first fire survives a restart, and the follow-ups from the
pre-release code and security reviews. Security updates for lettre (SMTP
and header injection), cross-spawn, minimatch and `@nuxt/schema`.

**Upgrading from 0.51**, the changes that can need action:

- **`POST /v1/jobs/register` answers `400 invalid_schedule`** for a schedule
  it cannot run, plain cron included (`0 2 * * *`), as `POST /v1/schedules`
  already did. Before, the job was stored with `registered_no_schedule` and
  never fired. The message names the Croniqfile translation; `croniq convert`
  prints it too.
- **A stored API trigger whose schedule no longer parses comes back paused
  with a config fault** instead of firing. This hits `*/N` followed by
  anything but wildcards (`*/5 2 * * *` used to run every 5 minutes around
  the clock). `GET /v1/jobs/states` shows such a job as `disabled` with
  `config_error`; re-register it with interval shorthand or a Croniqfile
  schedule line.
- **Intervals longer than ten years are refused**; before, they crashed the
  server on every boot.
- **Re-registering with `"timezone": ""` clears a stored timezone**; an empty
  `timezone`, `calendar` or `window` now means unset everywhere.
- **Jobs that have not fired yet get a `job_states` row**, so the overdue
  badge and the `job_missed_fire` alert now cover them from registration on.


### Security

- **cross-spawn 7.1.2 in `ui/` and the TypeScript SDK** (GHSA-ghv9-86vm-4v8m,
  GHSA-m6qr-m48x-3xhh, GHSA-w3gc-668g-rf8f: command and argument injection on
  Windows, critical). The required UI check failed `npm audit` on every PR.
- **lettre 0.11.26** for alert and invite mail (RUSTSEC-2026-0665 to -0669,
  among them SMTP command and header injection through CR/LF). The yanked
  serde 1.0.229 and pin-project-lite 0.2.17 move on as well.
- **minimatch 11 in the lint tooling of `ui/` and the TypeScript SDK**
  (GHSA-g3hv-75wg-m249, pattern amplification DoS, medium). eslint,
  `@eslint/config-array` and `@typescript-eslint/typescript-estree` still
  declare `^10`, and 11.0.1 is the first fixed release, so an npm `overrides`
  entry lifts them. The patterns come from the repository's own lint config,
  and nothing of it ships. ESLint lints the same files as before.
- **`@nuxt/schema` 4.6.4 in the dashboard build of `ui/`**
  (GHSA-mjrq-cffv-q4qc, Nuxt dev server serves files from a parent directory
  with a stray lockfile or workspace file, medium). `@nuxt/ui` pulls it in
  with `^4.6.1`, so the lockfile update reaches the fixed release without an
  `overrides` entry; `pkg-types` moves to 2.4.0 with it. The dashboard runs on
  Vite, not on a Nuxt dev server, and the package is read only by the
  `@nuxt/ui` build plugin, so nothing of it ships.
- **The TOTP seed key is derived straight into its buffer.** HKDF used to
  write into a zeroed `[0u8; 32]` scratch array that was then copied into the
  key; the copy is gone, and with it CodeQL's reading of the zero initialiser
  as a hard-coded key. The derived key is unchanged (golden-vector test).
- **The TypeScript SDK release job pins npm** to 11.21.3 instead of
  installing whatever `npm@^11.5.1` resolves to. The job publishes through
  npm Trusted Publishing, so a compromised npm 11.x release would have run
  with publish rights. Dependabot does not see the pin; it is raised by hand.
- **The Java SDK's Gradle wrapper verifies its distribution**
  (`distributionSha256Sum` for Gradle 9.9.4), so a tampered download fails
  instead of running the build.

### Fixed

- **`POST /v1/jobs/register` refuses a schedule it cannot run** (#1004). An
  unparseable `schedule` — a plain cron line such as `0 2 * * *` among them —
  was stored with `201`/`200` and `"status": "registered_no_schedule"`, so a
  client checking the status code alone believed the job was scheduled while
  it never fired. It is now `400 invalid_schedule` with the message the
  schedule endpoints already used; for a cron expression the message names the
  Croniqfile translation `croniq convert` produces (`every day at 02:00`).
  Nothing is stored. Standard cron stays unsupported on purpose: the
  converter is lossy for some expressions (month field, `dom` together with
  `dow`), and the stored value is what the scheduler runs. A refused timezone
  answers with an `unknown_timezone` body now instead of an empty `400`.
  `registered_no_schedule` is no longer produced.
- **`*/N` followed by anything but wildcards is no longer an interval**
  (#1004). The shorthand parser read only the first field, so `*/5 2 * * *`
  ("every 5 minutes during 02:xx") ran every 5 minutes around the clock. It is
  refused now, on register and on `POST`/`PUT /v1/schedules` and the MCP tools
  alike. **Upgrade note:** a trigger stored with such an expression before
  this release no longer runs; it is paused with a config fault (`stored
  schedule "…" does not parse`) shown in `GET /v1/jobs/states` and the
  dashboard — register it again with interval shorthand or a Croniqfile
  schedule line.
- **A job's first fire survives a restart** (#1005). The `job_states` row a
  restart restores the pending fire from was written by the first fire alone,
  so a job whose first fire fell into server downtime was rebuilt from the new
  `now` and the fire vanished without a catch-up or skip line;
  `GET /v1/jobs/states`, `croniq_job_overdue` and `job_missed_fire` did not
  see the job either. This hit API-registered jobs and newly added Croniqfile
  jobs alike. The scheduler now writes the row with the computed
  `next_fire_at` when it takes a job and none exists yet: on `AddJob` (register
  and the other API routes), at boot for every trigger after the restore, and
  on a reload for the jobs it adds. A paused trigger gets none.
- **The schedule wording in the OpenAPI spec, the SDK docs and the
  dashboard** no longer invites cron: the `schedule` field of
  `POST /v1/jobs/register` read `Interval: 5m, 1h, 300, or */5 * * * *`, the
  TypeScript SDK promised "a 5-field crontab expression", and the dashboard's
  schedule editor said "Cron, or one of the DSL shorthands" over a
  `0 3 * * *` placeholder — a value the server refuses. They describe interval
  shorthand or a Croniqfile schedule line and point at `croniq convert`.
- **The 0.51.0 upgrade notes name the one-time `run_on_register` fire.** A
  job with `retry none` and `run_on_register` runs once when a 0.50 server is
  upgraded, because compiling `retry none` to one attempt moved the job's
  definition fingerprint; the notes said nothing changes at runtime. The
  fingerprint stays as 0.51 computes it: reverting it would fire the same jobs
  a second time on every server already on 0.51.
- **The DSL generator can emit `defaults { retry none { } }`**, the file-wide
  single attempt that `croniq validate` suggests. Its Defaults form offered no
  `none`, and the block emitter dropped a `retry` block without fields — the
  gap 0.51.0 closed for the job form only.
- **`croniq validate` and `croniq compile` follow `import`s** the way the
  server does. They checked the named file on its own, so a split
  configuration the server loads without complaint failed with "calendar … is
  not defined" or "concurrency_group … is not defined" when the calendar or
  group came from an import, and warned about a missing timezone or retry
  policy that an imported `defaults { }` supplies. `compile` printed the jobs
  without those defaults. Both now inline imports first, with the same
  implementation the server loads with.
- **`croniq validate` and `croniq compile` fail on an import they cannot
  inline**: a pattern that matches no file, a cycle, or an imported file that
  does not parse. The server skips such an import with a warning and loads
  the rest, so the jobs in it go missing without anything failing; the CLI is
  the check before a deploy, so there it is an error (exit 1, and `compile`
  prints no JSON). The server's behaviour is unchanged.
- **A job's `job_states` row follows its schedule.** The row was written at
  registration and otherwise only by a fire or a skip, so a re-registration,
  `PUT /v1/schedules`, a calendar change or a Croniqfile reload that moved the
  pending fire left the old `next_fire_at` in it until the next fire — for new
  jobs and for jobs that had fired before. The watchdog raised
  `job_missed_fire` for a fire that was never due, `croniq_job_overdue` went
  to 1, and a restart past the old instant restored it and caught up a fire
  the current schedule never had. The scheduler now rewrites the row whenever
  a trigger it takes names a different `next_fire_at`, keeping `fire_count`
  and `last_fired_at`.
- **A stored API schedule that no longer parses is reported, not dropped.**
  A trigger stored before the API refused such values (`*/5 2 * * *` from
  0.51, or an over-long interval) left the scheduler with one boot log line,
  and silently on every reload and job edit. The job now stays in the
  scheduler paused, with a config fault that `GET /v1/jobs/states` and the
  dashboard show (`stored schedule "…" does not parse …`), on boot, reload and
  edit alike; re-registering it with a valid schedule clears the fault.
- **An over-long interval no longer crashes the server.** `"schedule":
  "9999999999999s"` passed the check, was stored, and panicked the scheduler
  when the trigger was built — on every boot after. The shorthand arithmetic
  is checked, intervals are capped at 10 years (refused with `400
  invalid_schedule` naming the cap, and by `croniq validate` for
  `every N hours` in a Croniqfile), and the next-fire computation can no
  longer panic on a row stored before the cap: such a job is paused with a
  config fault.
- **An empty `timezone`, `calendar` or `window` is stored as unset.**
  `POST /v1/jobs/register`, `POST /v1/schedules`, `POST /v1/calendars` and the
  MCP create tools passed `""` through their checks as "unset" but stored it
  as `""`, which the loader cannot parse: the job was paused (an unknown zone
  or calendar). Register with `"timezone": ""` also overwrote a zone set
  before; it now clears it, as the update endpoints do. Rows already stored
  with `""` read as unset.
- **The Croniqfile watcher reacts to the Croniqfile only.** It watches the
  file's directory (editors save by rename) and reloaded on every change in
  it; with `croniq.db` next to the Croniqfile, each SQLite WAL write reloaded
  the configuration. Only events on the config file itself count now,
  including a rename onto it.
- **A cron expression refused by the API is no longer called "equivalent" to
  an interval.** `0 */2 * * *` was answered with "its Croniqfile equivalent is
  `every 2 hours`", but an interval counts from registration while cron's
  steps are aligned to the clock. A translation to an interval is now "the
  closest Croniqfile schedule" with that difference named, and the OpenAPI
  spec says that `*/N` and interval shorthand count from registration. A
  fully specified cron line without `*` (`0 2 1 1 1`) now gets the hint too.
- **A refused schedule, window or timezone is echoed capped and on one line.**
  The `400` message and the server's warning quoted the caller's value in
  full, up to the request body limit and with its newlines, which flooded and
  split log lines. It is cut after 100 characters and printed with control
  characters escaped.

### Changed

- **`devstack.toml` needs devstack 0.48.0 and is up to date with 0.54.0**
  (`reviewed = "0.54.0"`). The dashboard is a shortcut card at the top of
  devstack's dashboard (`shortcut = true`, the reason for 0.48.0). A change to
  `ui/package-lock.json` restarts vite, and since devstack 0.54.0 that start
  runs `npm ci` in the main tree too, so a pull with new packages no longer
  leaves the dev server on the old `node_modules`. `[prepare] warm =
  ["origin/main"]` has the daemon install them for origin/main ahead, so the
  first worktree lane after a lockfile change copies them from the store. The
  services themselves are unchanged.

## [0.51.1] - 2026-11-10

A patch release: the watchdog stops reporting work as stranded that was only
on its way to the queue.

**Upgrading from 0.51**, nothing needs action. After the upgrade, a WARN
`re-enqueued stranded queued execution` means a queued row really went missing
for at least a minute; under steady load it should no longer appear.

### Fixed

- **The watchdog no longer re-enqueues executions that were never stranded**
  (#987). Its queued-reconcile sweep treated every `queued` row missing from
  the in-memory queue as stranded, but the scheduler writes all rows of a tick
  before it publishes their work items as one wave (#841). A sweep landing in
  that window logged `re-enqueued stranded queued execution` for work that was
  milliseconds from the queue — in bursts, under steady load with many
  every-minute jobs. Worse, the requeue checked the row's state before taking
  the queue lock: when a poll claimed the execution in between, the duplicate
  went back in and the next poll dropped it (`work item dropped`). No run was
  lost or doubled — the store's claim guard held — but the warnings read like
  lost work. The sweep now leaves rows younger than 60 s to their producer,
  the requeue re-reads the row under the queue lock (which also covers the
  dead-runner and stale-claim requeues), and both warnings carry more context:
  `queued_for_secs` on the re-enqueue, the store's answer on the drop.

## [0.51.0] - 2026-11-09

A maintenance release: the built-in retry policy is documented and reported,
`retry none` reads as one attempt, the bundled SQLite and rmcp move past two
advisories, and a batch of dependency updates.

**Upgrading from 0.50**, the changes that can need action:

- **`croniq validate` and the server's boot log may show a new warning** about
  jobs that inherit the built-in retry policy (three runs in total). Nothing
  changes at runtime. Declare `retry` in `defaults { }` to make the policy
  explicit, or `retry none { }` where a job must not run twice.
- **A job with `retry none` now reports `max_retries` 1** in the API and the
  dashboard instead of 3. It already ran only once.
- **A job with `retry none` and `run_on_register` fires once after the
  upgrade** (added after the release). `retry none` now compiles to one
  attempt, which changes the job's definition fingerprint, so the upgraded
  server adopts it as a changed job and runs it once. This holds for `retry
  none` on the job and for one inherited from `defaults { }`.

### Added

- **The dashboard header's version tooltip names the server and the UI
  version.** After an upgrade the tab can still run the old bundle against the
  new server; the tooltip now shows both (`UI unstamped` for a build without a
  version stamp).

### Changed

- **The live view's Expand / Collapse toggle sits in the card header**, next
  to the other controls, and appears only when there are more jobs than the
  collapsed card shows. Expanded, it used to be a full scroll away below the
  list.
- **rmcp 3.9 for `croniq-mcp`** (RUSTSEC-2026-0462). The advisory covers
  rmcp's Streamable HTTP *clients*, which croniq does not use (it only serves
  MCP), but cargo-deny fails on it. The bundled SQLite advisory
  RUSTSEC-2026-0459 was already fixed by rusqlite 0.41 (#974).
- **`devstack.toml` needs devstack 0.23.0 and is up to date with 0.35.0**
  (`reviewed = "0.35.0"`). The dashboard's `prepare` now names its
  `outputs` (`ui/node_modules`) and a `version` (`node --version`), so a lane
  with the same `ui/package-lock.json` copies `node_modules` from devstack's
  per-machine store instead of running `npm ci` again. `.mcp.json` registers
  devstack's MCP server (`devstack mcp`) for Claude Code. The stack itself is
  unchanged.
- **Dependency batch of 2026-10-27** (supersedes Dependabot #959, #961, #962
  and #969; merged alongside #956–#958, #960, #963, #966–#968 and #970).
  rand 0.10 in every crate (the demo runner was still on 0.8): `Rng` is now
  `RngExt` and `RngCore` is now `Rng`, so the TOTP secret and the OIDC
  state/nonce generators only change their imports; both still draw from the
  thread-local CSPRNG. criterion 0.8 for the benchmarks, which now use
  `std::hint::black_box`. WireMock.Net 2 in the .NET SDK's conformance tests
  (#964): the mock's response provider takes the new `HttpContext` argument.
  aes-gcm 0.11, which wraps the TOTP seeds at rest, no longer re-exports `OsRng`;
  the 96-bit nonce comes from the thread-local CSPRNG, the stored format is
  unchanged, and a test now unwraps a seed wrapped by the 0.50.0 build.
  bcrypt 0.19 still truncates at 72 bytes in `hash`/`verify`, so existing
  password hashes keep verifying. Also: base64 0.23, similar 3, rusqlite 0.40,
  YamlDotNet 18 in the .NET tests, the cargo and .NET minor/patch groups and
  `xunit.runner.visualstudio` 4. TypeScript 7 stays out of the TypeScript SDK
  for the same reason as in `ui/`: typescript-eslint does not support it yet
  (#955).
- **Dependency batch of 2026-10-26** (supersedes Dependabot #941, #942 and
  #944; merged alongside #933, #936, #939, #940, #943 and #945–#948). sha2
  0.11, hkdf 0.13 and hmac 0.13 move together, because hkdf and hmac 0.13 are
  built on the `digest` 0.11 that sha2 0.11 implements; one at a time none of
  them compiles. The digest output no longer implements `LowerHex`, so the
  Croniqfile fingerprint hex-encodes byte by byte (same string as before), and
  `Hmac::new_from_slice` now needs `KeyInit` in scope. rmcp 3.7 for
  `croniq-mcp` (#951) only renames `ServerInfo` to `ServerConfig`. The release
  image builds with `rust:1.99` and runs on `alpine:3.24`. Also: tower-http
  0.7, the cargo minor/patch group, `docker/login-action` 4.7, MinVer 8 for
  the .NET SDK (tag prefix and `preview.0` pre-release versions checked
  against `dotnet-sdk-v0.10.0`), `Microsoft.NET.Test.Sdk` 18 and the .NET
  minor/patch group, JUnit 6 and the Spotless Gradle plugin 8 in the Java
  SDK. In the SDKs these are build and test tooling only; no published SDK's
  dependency floor moves.

### Fixed

- **The built-in retry policy is documented and no longer silent** (#983). A
  queued job with no `retry` block, in a file whose `defaults { }` declares
  none either, has always been retried with `retry exponential { max_attempts
  3; base 2s; cap 30s; jitter 0.25 }`, three runs in total. Nothing said so,
  and the README's `defaults { }` example read as an opt-in, so a job with a
  side effect that must not repeat was run three times. The policy is
  unchanged; the README now states it under "Retry default", and `croniq
  validate` (and the server at boot) warns once per file, naming the jobs that
  inherit it. `defaults { retry … }` or a job's own `retry` silences it.
- **`retry none { }` compiles to one attempt.** It already ran once, but
  `croniq compile` and the job's stored `max_retries` kept the inherited
  `max_attempts 3` and backoff values. They now read `max_attempts 1` with no
  backoff. A `defaults { retry none }` still acts as a field-merge base: a job
  that opts back in with `retry exponential { … }` inherits the built-in counts.
- **The DSL generator can emit `retry none`.** Its retry checkbox read "Retry
  on failure" and, unchecked, emitted no block, which inherits the built-in
  retries. It is now "Own retry policy" with a note on what unchecked means,
  and offers `none`, which the bridge used to drop for having no fields.

## [0.50.0] - 2026-10-26

Most of this release works off a whole-repository review (the entries cite
"review 2026-10-24"), including security fixes; see the `### Security`
section and the repository's security advisories.

**Upgrading from 0.49**, the changes that can need action:

- **The Croniqfile is validated more strictly.** Unknown values for
  `catch_up`, `execution_mode` and `retry`, a bare `timezone`, an empty
  `runner { require }`, `__`-prefixed `metadata` keys and typos in `alerts { }`
  are now errors, and a server refuses to boot on them where it used to run
  without the setting. Run `croniq validate` against the new version first.
- **The image runs as uid 100:101 (`croniq`) instead of root.** A bind mount or
  an old volume that this user cannot write needs `chown 100:101`, or one start
  with `--user 0` so the entrypoint fixes the owner.
- **`:latest` now moves only on a release.** Builds of `main` are published as
  `:main` and `:<sha>`.
- **Rust runners (shell runner, demo runner, the Rust SDK) refuse cleartext
  `http://` to a host other than loopback.** Use https, or set
  `CRONIQ_ALLOW_INSECURE_HTTP=1` (SDK: `allow_insecure_http()`) on a trusted
  network such as a Compose network.
- **Behind a reverse proxy, set `CRONIQ_TRUSTED_PROXIES`** so the login
  throttle keys on the client address instead of the proxy's.
- **Shell alert channels get an allowlisted environment.** A script that read
  other server variables needs them named in `CRONIQ_ALERT_ENV_PASSTHROUGH`.
- **`POST /v1/jobs` on an existing key answers `409 job_exists`**; change a job
  with `PUT /v1/jobs/{key}`.
- **Stored calendar rules may no longer contain `{…}` placeholders**, and
  calendar names are unique: migration 037 renames existing duplicates to
  `<name> (duplicate <calendar_id>)`.
- **Managing admin accounts needs the `admin` scope**, and a personal access
  token never grants more than its owner's current role.

### Added

- **`CRONIQ_REFRESH_COOKIE` renames the dashboard's refresh cookie** (#880).
  Browsers keep cookies per host, not per port, so two croniq servers on one
  host — devstack lanes on `localhost`, staging beside production — shared the
  one `croniq_refresh` cookie, and a login on either signed the other out. Each
  server now reads, sets and clears the cookie under its own name; the default
  stays `croniq_refresh`. A name that is not a cookie-name token, or that
  starts with `__Host-`/`__Secure-`, stops the server at boot. `devstack.toml`
  sets `croniq_refresh{lane_suffix}`, so a lane's dashboard no longer logs the
  main tree's out. See
  [Where the dashboard keeps its tokens](docs/operations.md#where-the-dashboard-keeps-its-tokens).
- **Rust runner SDK: `renew_interval`, `drain_timeout`, `bearer_token` and
  `run_until` on the builder** (review 2026-10-24, K-3). The other five SDKs
  had all of them. `renew_interval` (default 15 s) makes conformance case 05
  drivable. `drain_timeout` (default 30 s) bounds a drain that used to wait
  forever on a hung handler: what is still running is aborted and acked as
  `failure`. `run_until(shutdown_signal())` runs until SIGTERM / Ctrl-C and
  then drains. A `select!` that dropped `start()` and then called `drain()`,
  as `examples/basic.rs` did, drained nothing.

- **Runner conformance cases 23–27 pin ack retry, the ack after a drain
  timeout, and duplicate delivery** (review 2026-10-24, K-1, K-4, K-11). Where
  the suite had no case, the six SDKs had six answers. The new cases fix one
  for all five bindings: an ack answered with a transport error or 5xx is
  retried, three attempts at most (23, 24); a 4xx ack is not (25); a handler
  hard-cancelled by the drain timeout still gets its failure ack, retry
  included (26); a re-delivered `execution_id` still in flight runs once (27).
  The Go, Python, TypeScript, .NET and Java SDKs implement all of it; their
  own CHANGELOGs have the details. The suite's README now lists all five
  bindings, and case 04 no longer claims that a single-slot runner cannot
  receive a cancel (case 04a shows it can).

- **`docs/operations.md` documents where each SDK keeps its `runner_id`**
  (review 2026-10-24, K-6). The default state directories differ between
  SDKs and stay that way, since moving one would give every deployed runner a
  new identity; the new section says so and recommends
  `CRONIQ_RUNNER_DATA_DIR` on a volume. See
  [Where runners keep their `runner_id`](docs/operations.md#where-runners-keep-their-runner_id).

### Changed

- **The Go SDK's OpenTelemetry adapter needs Go 1.26** (#911). It moves to
  OpenTelemetry Go 1.47 (`otel`, `otel/sdk`, `otel/trace`), which requires Go
  1.26; Go 1.25 left upstream support when 1.27 shipped. The stdlib-only core
  module `github.com/nuetzliches/croniq/sdks/go` keeps its Go 1.25 floor. CI
  and the release workflow now build with Go 1.26, and staticcheck moves to
  2026.2.2, the first release that understands it.
- **The OTLP exporter retries failed exports** (#913, #914). The `otlp` build
  moves to OpenTelemetry Rust 0.33 (`opentelemetry`, `opentelemetry_sdk`,
  `opentelemetry-otlp`, `opentelemetry-appender-tracing`) and
  `tracing-opentelemetry` 0.34. Since 0.33, a span or log batch the collector
  rejects with a retryable error, or that hits a transport error, is retried up
  to three times with exponential backoff and jitter instead of being dropped
  on the first failure. Configuration through `OTEL_EXPORTER_OTLP_*` is
  unchanged.
- **The Python SDK release runs the unit and conformance tests on the tag**
  (review 2026-10-24, K-8). The .NET, TypeScript, Go and Java releases already
  did; a tag on a commit whose PR CI the paths filter had skipped went to PyPI
  untested.
- **The runners refuse a cleartext `http://` server URL to a non-loopback
  host** (review 2026-10-24, K-3; issue #440 for the other SDKs). The API key
  goes out on every request. `croniq-shell-runner`, `croniq-demo-runner` and
  the Rust SDK (`CroniqRunner`, `TriggerClient`) now stop at startup with a
  message unless the URL is `https://`, or `http://` to `localhost`,
  `127.0.0.0/8` or `::1`. **Upgrade note:** a runner that reaches the server
  as `http://server:4000` on a Compose network needs
  `CRONIQ_ALLOW_INSECURE_HTTP=1` (SDK: `allow_insecure_http()`).
  `docker-compose.yml` sets it for the demo runners. `max_inflight(0)`
  (`RUNNER_MAX_INFLIGHT=0`), which made a runner poll forever without taking
  work, is refused the same way (review 2026-10-24, R-12).
- **Rust runner SDK: poll retries back off exponentially, with jitter**
  (review 2026-10-24, R-8 / K-9). After a 5xx or a transport failure the wait
  doubles per failure in a row, from `poll_retry_delay` up to 60 s. Every
  retry wait is ±20 %, so a fleet no longer polls a restarting server in
  lockstep. 401 and 409 keep the plain delay their budgets are counted in.

- **`devstack.toml` needs devstack 0.20.0.** The stack file is now up to date
  with devstack 0.20.0 and says so (`reviewed = "0.20.0"`), a key older
  versions don't know, so an older devstack asks to be updated before it
  starts the stack. Apart from the `CRONIQ_REFRESH_COOKIE` line above, the
  stack itself is unchanged.
- **Release binaries can send mail** (review 2026-10-24, C-7). The tarballs
  and the Homebrew formula were built without the `smtp` feature, so
  `CRONIQ_SMTP_*` worked in the Docker image and silently did nothing with
  the binaries (boot diagnostics did flag `email.smtp_feature_missing`). They
  are now built with `otlp,smtp,postgres` like the image, and every PR
  compiles, tests and lints the `smtp`-gated code instead of leaving it to the
  image build after the merge.
- **`:latest` is the latest final release, and nothing else** (review
  2026-10-24, C-1). Every push to `main` used to retag `:latest` as well, so
  it pointed at whichever ran last, a release or an untagged `main` build,
  and a pre-release tag moved it too. `main` builds are now published as
  `:main` and `:<sha>`; `:latest` moves only on a release tag without a `-`.
  **If you pull `:latest` to track `main`, switch to `:main`.** Applies to
  `croniq`, `croniq-server` and `croniq-ui`. See
  [Image tags](docs/operations.md#image-tags).
- **Builds say which build they are** (review 2026-10-24, C-2). Every
  non-release build reported version 0.4.0 in `--version`, `GET /version`,
  the MCP handshake and alert payloads. `main` images now report
  `<last release>+main.<sha>` (e.g. `0.49.0+main.a1c20f2`), and other source
  builds report `0.0.0-dev`; releases are unchanged.
- **`docker compose up` pulls the published image** (review 2026-10-24,
  C-12). The quickstart built the image from source, a 10–20 minute Rust
  build, although its comment and the README said it pulled `:latest`. The
  build moved to `docker-compose.build.yml`:
  `docker compose -f docker-compose.yml -f docker-compose.build.yml up --build`.

- **`POST /v1/jobs` no longer overwrites an existing job** (review 2026-10-24,
  P-4). For a key that already had a row, create was a full upsert: it set
  `is_active` back to `true`, so a job an operator had deactivated started
  firing again, and it dropped the job's tags and metadata. It now answers
  `409 job_exists`, and `PUT /v1/jobs/{key}` remains the way to change a job.
  The MCP `create_job` tool refuses the same way.

### Fixed

- **`CRONIQ_REFRESH_COOKIE` holds its boot contract in every case** (#880).
  A value that is not valid Unicode was read as unset and fell back to the
  shared `croniq_refresh` name; it now stops the boot like any other unusable
  name. `croniq-server doctor` reports an unusable name as a critical finding
  instead of calling a configuration healthy that the next start refuses.
- **A migration interrupted half-way no longer stops every later boot**
  (review 2026-10-24, S-1). SQLite migrations ran statement by statement, and
  SQLite has no `ADD COLUMN IF NOT EXISTS`: a process killed between two
  `ALTER TABLE`s of one migration kept the first column but not the record, so
  the next start replayed the migration into `duplicate column name` and
  failed for good. Each migration now commits together with its record, on
  SQLite and on Postgres, so it is applied whole or not at all.
- **One malformed database row no longer takes the whole server down**
  (review 2026-10-24, S-5). The SQLite store panicked on a timestamp that is
  not RFC 3339 (such as `datetime('now')`'s `2026-01-01 00:00:00`) or on an id
  that is not a UUID, with the connection mutex held. The mutex was then
  poisoned and every later store call panicked too — scheduler, watchdog and
  every API route — until a restart, after which the same row did it again.
  Such a row now fails only the call that reads it, with an error naming the
  value, and a panic under the lock no longer poisons the store on either
  backend. On Postgres a panicking call no longer ends the store thread.
- **The per-job concurrency guard no longer scans the job's whole history**
  (review 2026-10-24, S-3). Every poll that offers a `singleton` or
  `max_concurrent` job counts the job's claimed runs, under the queue lock.
  That count walked every execution the job ever had, so a job with a long
  history and no retention slowed every poll. Migration 036 adds a partial
  index over queued and claimed runs, on SQLite and Postgres, and the count
  now reads only that.
- **The store clamps every listing's `limit`** (review 2026-10-24, S-4).
  `list_executions` took any `limit` as-is on both backends, so
  `?limit=4000000000` read the entire history in one call with the store lock
  held; it is now clamped to 100 000, the most the stats endpoints aggregate
  over. Dead letters, alert deliveries and notes are clamped to 1 000 on both
  backends — dead letters had been clamped on SQLite only. This is a backstop
  behind the HTTP handlers' own, lower limits.
- **Postgres no longer keeps log lines of executions that do not exist**
  (review 2026-10-24, S-6). On SQLite a log line has always had to name an
  existing execution; on Postgres it did not, so a runner's late log batch for
  a run that retention had already pruned was stored, and retention, which
  deletes only the logs of the runs it prunes, never removed it. Migration 038
  deletes such orphans and adds the missing foreign key; a late batch is now
  rejected on both backends.
- **Calendar names are unique** (review 2026-10-24, P-12). Triggers refer to a
  calendar by name, but two API calendars could share one, and which of them
  gated a trigger then depended on read order. `POST /v1/calendars`, a rename
  through `PUT /v1/calendars/{id}`, and adopting a Croniqfile calendar whose
  name an API calendar already holds now answer `409` with
  `error: name_taken`. Migration 037 adds a unique index; a database that
  already holds duplicates keeps the oldest row under the name (and with it
  every trigger naming it) and renames the others to
  `<name> (duplicate <calendar_id>)`, so they stay visible and can be checked
  and deleted.
- **The audit log and the alert-delivery log page past same-instant rows**
  (review 2026-10-24, S-8). `GET /v1/audit` paged by an inclusive `until`
  alone, so a group of events sharing one timestamp that was larger than
  `limit` — one request writes several — returned the same page forever.
  `GET /v1/alerts/deliveries` had no cursor at all. Both now take
  `until` plus `until_id` (the `event_id` / `delivery_id` of the last row
  seen), the keyset cursor `GET /v1/executions` has had since #654; without
  `until_id`, `until` keeps its inclusive meaning.
- **A dead completion processor or watchdog now restarts the server** (review
  2026-10-24, D-1). Only the scheduler task was supervised; a panic in either
  of the other two ended it without a word. Runners then got
  `200 {received: true}` for results nothing would process, and every claim
  stayed `claimed` until the reaper ran it again. All three tasks now exit the
  process with code 70 when they stop, so the orchestrator's restart policy
  brings back a whole server. `POST /v1/work/ack` answers `503` when the
  completion processor is not running, so the runner keeps the result and
  retries. A panic source is gone too: alert error texts were cut at a byte
  count, which panicked when the cut fell inside a multibyte character, such
  as an umlaut in an alert script's stderr.
- **A hanging `shell` alert channel no longer stalls completion processing**
  (review 2026-10-24, D-7). The script ran synchronously inside the completion
  processor, which handles one completion at a time, so a `curl` without
  `--max-time` against an endpoint that never answered stopped every
  completion behind it and held a runtime worker. The script now runs
  asynchronously and is killed after 30 seconds; the delivery is recorded as
  failed.
- **A Croniqfile reload now reaches the completion processor, the watchdog
  and the MCP tools** (review 2026-10-24, D-2, D-3, P-1). All three worked
  from the jobs the server had booted with; only the scheduler saw a reload
  (`--watch`, `SIGHUP`, `POST /v1/admin/reload-config`). A job a reload added
  fired, but its result was dropped as unknown and the run was later cancelled
  as stranded, with no retry, dead letter or alert. A reload that changed
  `retry`, `dead_letter`, `keep_last` or `queue_ttl` was reported as applied
  and was not. Over `/mcp`, `job_trigger` and `enqueue_job` stamped the
  `runner shell` command the file had before the reload, so the shell runner
  ran the old command, and `create_job` accepted a key the file had declared
  since boot, letting a store row shadow the Croniqfile's definition
  (ADR-0006). All three now read the Croniqfile's current jobs on every use.
- **The watchdog leaves adopted jobs to the store and forgets settled
  alerts** (review 2026-10-24, D-13). It applied the Croniqfile's `keep_last`
  and `queue_ttl` to jobs adopted through the API, which ADR-0006 gives to the
  store. The sets that keep `job_sla_missed` and `job_missed_fire` alerts from
  repeating only grew, by one entry per alert, for as long as the process
  ran. Now each sweep drops the entries that can no longer match.
- **A monthly schedule with its days out of order fires on every one of
  them** (review 2026-10-24, D-6). The next fire was the first listed day
  still ahead, not the earliest: with `every 15th, 1st of month`, the 15th of
  the next month came before its 1st, so the 1st never fired. The dashboard
  forecast had the same gap.
- **A fire skipped for a full queue or the rate limit no longer reads as
  missed** (review 2026-10-24, D-5). Only a fire skipped for maintenance wrote
  the advance to `job_states`. The other skips moved the schedule on in
  memory alone and counted the skip as a fire. The stored next fire stayed at
  the skipped one, so `job_missed_fire` and `croniq_job_overdue` reported a
  healthy scheduler as stalled. A restart rebuilt the trigger from that time,
  and under `catch_up all` it replayed the skipped fires into the queue the
  overflow guard had just capped. Skips now persist the advance and leave
  `fire_count` and `last_fired_at` alone.
- **A store error while reading an API job no longer brings a deactivated job
  back** (review 2026-10-24, D-9). Boot and reload read a failed lookup of the
  job's own row as "no row". That skipped the deactivation check, so a job
  stopped through the API fired again, and it reset the job's timeout and
  retries to the defaults. A reload now fails with the store error and leaves
  the running state as it was; at boot, the server stops and its restart
  retries.
- **Interval jobs keep their phase** (review 2026-10-24, D-10). After a
  reload, the dashboard forecast and `gate_closed_reason` showed every
  `every …` job as anchored at the reload, while the scheduler kept firing on
  its old phase. The next interval fire was also computed from the tick that
  made the fire, so the tick latency added up: `every 10 seconds` drifted
  later with every run. A fire made within one interval of its instant now
  advances from the instant itself. A fire caught up after downtime still
  restarts the cadence from the moment it ran, as `catch_up` describes.
- **A failed cancel no longer counts as done** (review 2026-10-24, D-12). When
  the `queue_ttl` sweep could not cancel an expired run in the store, it took
  the run off the queue anyway and counted it as expired. The run stayed
  `queued` in the store, so the reconcile sweep put it back and the next pass
  expired it again. The `queue_ttl` sweep now cancels in the store first and
  keeps the run queued if that fails. Restarts handled a failed cancel under
  `catch_up none` / `latest` the same way; they now log it and leave it out
  of the count.
- **A result the store could not record no longer starts a second retry
  chain** (review 2026-10-24, D-14). When writing a finished run's outcome
  failed, the completion processor still reported a success, or still created
  the next retry, although the run stayed `claimed` and the stale-claim reaper
  later ran it again. Now nothing is decided from such a completion; the
  reaper's re-run is the only follow-up.
- **A job whose `not_after` passed during downtime finishes at restart**
  (review 2026-10-24, D-15). The restart took over its last pending fire,
  which could never run past `not_after`. The job then showed as overdue for
  good (`croniq_job_overdue`, `job_missed_fire`) instead of finished. It is
  now marked exhausted at restart.
- **`run_on_register` no longer re-fires on a restart of a job with a runner
  `env { }`** (review 2026-10-24, F-1). The compiled `runner shell|exec`
  block is stamped on the job as a JSON string, and its `env` map was written
  in a per-process random order, so with two or more variables the job's
  fingerprint changed on about every other restart and the job ran although
  nothing had changed. The map is now written in key order, and the
  fingerprint re-renders the embedded document instead of hashing it
  verbatim. Jobs with at most one env variable keep their stored fingerprint.
- **A `window`, `not_before` or `not_after` that does not parse no longer
  lifts the constraint** (review 2026-10-24, D-8 / F-5). The loader read all
  three with `.ok()`, so `not_after "2026-12-31"` (no time, no offset) ran
  forever and `window 8:00-18:00` ran around the clock, with a green
  `croniq validate`. `croniq validate` now reports each, and the server loads
  the job paused with a `config_error` on `GET /v1/jobs/states`, like an
  unresolved calendar. An impossible `once at` date (`2026-04-31`) now does the
  same instead of aborting the boot for every job. A stored API trigger whose
  `window` does not parse is paused the same way.
- **A bare `timezone` no longer resets a job to UTC** (review 2026-10-24,
  F-4). `timezone` with its argument forgotten compiled to "no zone" and
  overrode a `defaults { timezone … }`, so the job ran in UTC, and the
  validator stayed silent. It is now an error in `croniq validate`, in a job,
  a schedule option and `defaults { }` alike, and the compiler keeps the
  inherited zone.
- **`croniq validate` checks the values of `catch_up`, `execution_mode`,
  `max_queue_depth`, `keep_last` and `retry`** (review 2026-10-24, F-3). A
  typo compiled to some value nobody wrote: `catch_up non` became an explicit
  `all` and replayed every fire missed during a downtime, `execution_mode
  ephemral` ran queued, an unknown `retry` strategy became exponential, and a
  non-numeric queue depth or `max_attempts` vanished. Each is now an error
  with a did-you-mean, and the compiler keeps the inherited setting instead.
- **A bare `runner { require }` no longer parks a job's executions forever**
  (review 2026-10-24, F-10). It stamped the capability `""`, which no runner
  advertises. `require`, `prefer` and `exclude` now take exactly one
  capability in `croniq validate`, and an empty one is never stamped.
- **`croniq fmt` no longer panics on a bare `description` or breaks strings
  with escapes** (review 2026-10-24, F-6 / F-8). A `description` without a
  value crashed the formatter (and the generator's wasm), and a quoted
  `"line 1\nline 2"` was written back with a real newline, so the output of
  `croniq fmt --write` no longer parsed. The formatter now escapes `\n`, `\r`
  and `\t`, keeps a second `description`, and `validate` reports the bare one.
  The generator on the website escapes a multi-line description the same way.
- **`croniq fmt --write` no longer deletes comments** (review 2026-10-24,
  F-7). The formatter keeps comments only at the top level, in job bodies and
  in `defaults { }`; everything inside `server { }`, `calendar { }`,
  `alerts { }` and the other blocks was dropped when the file was
  overwritten — about twenty lines of `Croniqfile.example`. `--write` now
  refuses and lists the comments it would lose; without `--write` the output
  is printed with the same warning.
- **`croniq validate` checks `alerts { }`** (review 2026-10-24, F-12). There
  was no check at all: `when job_faild`, a `job_sla_missed` /
  `job_missed_fire` / `job_blocked` / `maintenance_active` rule without
  `expected_within`, `channels "oncal"` naming no declared channel, or a
  channel written `webhok …` each compiled to a rule that never fires. These
  are now errors, as are unknown directives, non-numeric `min_attempts` /
  `min_consecutive`, unreadable `throttle` / `expected_within`, a channel with
  no or several kinds, and `sign` / `timeout` outside a webhook channel. A
  rule without `channels` is a warning. Since the server validates at boot,
  a Croniqfile with one of these mistakes now fails to load instead of
  running without the alert. The README's annotated Croniqfile, which was
  missing a closing brace, is now tested to validate.
- **`metadata { }` rejects the reserved `__` keys** (review 2026-10-24, F-13).
  Keys such as `__runner_exec`, `__max_concurrent` or `__timeout` are what
  croniq stamps itself; written by hand they passed through, and a
  `metadata { __runner_exec … }` after a `runner shell { }` block replaced its
  payload. `croniq validate` now reports them and the compiler drops them.
- **A placeholder that does not resolve is reported** (review 2026-10-24,
  F-14). An unset `{env.PGPASSWORD}` or an unreadable `{file.…}` compiled to
  its own text, so a child process got the password `env.PGPASSWORD` and a
  webhook was signed with the string `env.X`, without a word. The server now
  logs each such placeholder at error level on every load, and `croniq
  validate` lists them as warnings (they resolve against the shell running
  it, which need not be the server's). The literal fallback itself is
  unchanged.
- **`defaults { }` after a job, calendar or `import` warns** (review
  2026-10-24, F-15). `defaults` applies only to what is declared after it,
  while `vars` and `concurrency_group` are file-wide, so an `import` of
  calendars above `defaults { timezone … }` left them on UTC silently.
- **Smaller DSL fixes** (review 2026-10-24, F-16). `croniq fmt` quotes a job
  key that is not one bare token (`"a b:c"`) instead of writing it back
  unparseable; a key with an empty segment (`job :x`) is a `validate` error;
  the generator's `parseCalendarRules` returns the validator's diagnostics,
  not only parse errors; and `Croniqfile.example` no longer claims that an
  unquoted `//` starts a comment (only `#` does).
- **Crontab import warns about a restricted month** (review 2026-10-24, F-9).
  A Croniqfile schedule has no month field, and `croniq convert` / `croniq
  migrate` dropped it silently: `0 0 1 1 *` (yearly) became a monthly job.
  Both now warn; `croniq migrate` writes every conversion warning into the
  file as a comment above the job's schedule instead of discarding it.
- **`croniq migrate` quotes the crontab command correctly** (review
  2026-10-24, R-11). The command was pasted into `original_command "…"`
  verbatim, so a `"` or a backslash in it produced a Croniqfile that did not
  parse.
- **Dashboard live views survive a server restart behind an expired token**
  (review 2026-10-24, U-1). When the access token ran out while the server
  was restarting, the stream's refresh met a network error or a 502 from the
  proxy, and the runners view, the live timeline and the console ended for
  good while the page stayed signed in. A refresh now tells "renewed",
  "session ended" and "server unreachable" apart; only the server rejecting
  the session ends a stream, everything else backs off and tries again.
- **A refresh answered with HTML no longer leaves a blank page** (review
  2026-10-24, U-2). A proxy that serves `index.html` for `/v1/auth/refresh`, or
  a captive portal, answered 200 with something that was not JSON; the
  dashboard threw during start-up and waited forever behind a white page. JSON
  without an `access_token` marked the session signed in with no token. Both
  now count as "could not ask", start-up always settles, and while it waits
  the page says it is connecting, with a hint about the proxy after ten
  seconds.
- **"Session expired" only when it has** (review 2026-10-24, U-3). A request
  whose token refresh failed for a network error or a 5xx reported "Session
  expired" while the user stayed signed in; it now reports that the server
  could not be reached. A 401 for a token that was already renewed by another
  request repeats with the new token instead of rotating the refresh token a
  second time.
- **The dashboard type check covers the e2e suite** (review 2026-10-24, U-6).
  `playwright.config.ts`, `vitest.config.ts` and `ui/e2e/*.ts` belonged to no
  TypeScript project, so `vue-tsc --build` never checked them; a new
  `tsconfig.e2e.json` brings them in.
- **Long dashboard sessions stay responsive** (review 2026-10-24, U-4). "Load
  older" on the Runs page added pages without limit to a list that is not
  virtualised and is re-merged on every poll; it now stops at ten older pages
  (2 200 runs) and points to the filters and the time window instead. The
  console formatted every buffered event again for each new line; each row is
  now computed once, when its event arrives.

- **A schedule the server cannot run is refused when it is written** (review
  2026-10-24, P-6). `POST /v1/schedules {"cron_expression": "jeden Tag"}`
  answered `201`, and the job then left the scheduler without a word: the
  loader could not build the expression, so the sync removed the job and
  recorded no fault. A typo in `window` parsed as "no window", and the job
  fired around the clock. `POST` and `PUT /v1/schedules` now answer
  `400 invalid_schedule` or `400 invalid_window`, using the parser the loader
  uses. `PUT` checks only the fields it is sent, so an older row with a bad
  expression can still be disabled.
- **An API schedule for a job the Croniqfile now declares is read-only**
  (review 2026-10-24, P-2). `POST /v1/schedules` refused a Croniqfile job key
  only at create time. Once the file took the job over, the old API row stayed
  editable: `PUT` replaced the file's trigger in the running scheduler and
  `DELETE` stopped the file's job until the next reload. Both now answer
  `409 dsl_managed`, and the scheduler sync leaves a Croniqfile key alone
  whatever API rows still carry it.

- **The MCP calendar and schedule tools refuse what the HTTP endpoints
  refuse** (review 2026-10-24, P-8). `create_calendar` stored a calendar named
  like a Croniqfile one (which then shadowed it), took any timezone, and ran
  the rule parser without the semantic checks, so `include weekly funday`
  was stored over `/mcp` and refused over HTTP. `update_calendar` could
  rename a calendar onto a Croniqfile name, and calendar edits did not reach
  running triggers until the next reload. `create_schedule` and
  `update_schedule` checked neither the expression, the window, the timezone
  nor the calendar. Both surfaces now call the same checks, and a calendar
  write over `/mcp` re-attaches the gate on running triggers as
  `PUT /v1/calendars/{id}` does.

- **A runner's registration no longer undoes what an operator set** (review
  2026-10-24, P-4). SDK runners call `POST /v1/jobs/register` at every boot,
  and on an existing job it replaced the whole row: tags and metadata gone,
  `is_active` back to `true`, the trigger re-enabled and its `window` cleared.
  A job deactivated from the dashboard fired again after the runner's next
  restart. Register now patches: the fields the request carries replace the
  stored ones, and `is_active`, tags, metadata, the trigger's `enabled` and
  `window`, and both `created_at` stay. A deactivated job is updated but stays
  out of the scheduler, and the response says `registered_inactive`. A
  malformed `timeout` is refused with `400 invalid_duration`, as on
  `POST /v1/jobs`.

- **`POST /v1/trigger` uses an API job's own `timeout`** (review 2026-10-24,
  P-3). The handler looked a job up in the Croniqfile only, so a job created
  with `POST /v1/jobs {"timeout": "2h"}` and fired by hand ran under the
  `5m` default, and the stale-claim reaper took it back after five minutes
  plus grace. The handler now falls back to the stored job, as the
  dead-letter replay and the watchdog's requeue already did.

- **`GET /v1/executions` caps `limit` at 1000** (review 2026-10-24, P-5).
  The value went into the query as given, so `?limit=4000000000` read the
  whole execution history, metadata included, into one response while every
  other request waited on the store. A larger `limit` is now clamped to 1000;
  page on with `until`/`until_id`.

- **The MCP `cancel_execution` tool cancels a running execution on its
  runner** (review 2026-10-24, P-7). The tool said it had "no effect if
  already dispatched", but it marked a claimed execution `cancelled` in the
  store without telling the runner: the run carried on, its ack was refused,
  and the history called a finished run cancelled. It now pushes the cancel
  to the runner, as `POST /v1/executions/{id}/cancel` does, and refuses a
  finished execution.

- **An unknown path under `/v1/` answers `404` JSON** (review 2026-10-24,
  P-9). With the dashboard served, `GET /v1/jobz` fell through to the SPA
  fallback and answered `200 text/html`, so a client typo looked like success
  with a body it could not parse. Paths under `/v1/` that no endpoint serves
  now answer `404 {"error": "not_found"}`; the dashboard's own client-side
  routes are unchanged.

- **`POST /v1/work/{id}/events` answers `503` when the store cannot take the
  batch** (review 2026-10-24, P-11). It answered `200 {"accepted": 0}`, and
  the SDKs treat any 2xx as delivered and drop the batch, so a store hiccup
  lost the logs without anyone retrying. The status is now `503`, the
  retryable answer `POST /v1/work/renew` already gives for a store failure.

- **Deregistering a runner hands its work back and frees its id on every
  path** (review 2026-10-24, P-13 and P-15). `DELETE /v1/runners/{id}` left
  the executions the runner held `claimed` until the stale-claim reaper's
  `timeout + grace`, and a poll that raced the delete took an execution off
  the queue, marked it claimed, and gave it to nobody. The MCP `delete_runner`
  tool removed the registry entry only, so the runner id stayed bound to the
  old credential and the next poll with another one got `403`. Both paths now
  release the binding and requeue the runner's claims, and a claim the
  registry refuses mid-poll goes back to the queue.

- **Store errors no longer reach API and MCP callers verbatim** (review
  2026-10-24, P-10). The job adopt/unadopt endpoints and every MCP tool put
  the database driver's error text (table and column names, at worst parts of
  the connection string) into their answer, which over `/mcp` lands in an LLM
  agent's context. They now say which step failed and log the detail, as the
  other endpoints do.

- **`openapi.yaml` matches the handlers again** (review 2026-10-24). The
  spec now documents the `409` and `404` answers of the job, schedule and
  calendar endpoints, the `400` the schedule, calendar, register, log and
  dead-letter endpoints give, the full status set of `POST /v1/jobs/register`,
  the request bodies of `POST` and `PUT /v1/calendars` (missing until now),
  the lowercase runner `status` and the runner `tags`, `started_at`,
  `dead_reason`, `metadata` and `idempotency_key` on executions, `seq` and
  `?level=` on execution logs, `tags` on `POST /v1/work/poll`, and the
  `cancelled` ack status.
- **Go SDK: a failed ack is retried instead of costing a second run**
  (review 2026-10-24, K-1). A handler that had succeeded lost its ack to a
  connection reset or a request timeout; the runner logged "failed to ack",
  dropped the execution from its in-flight set, the next poll reported it
  missing, and the stale-claim reaper requeued a job that had already run. The
  ack is idempotent on the server, so the runner now makes up to three
  attempts, about 1 s and then 2 s apart, on a transport error (timeouts
  included) or a 5xx, never on a 4xx. The execution stays in flight until the
  ack is settled, and the retries also run after a drain timeout, so the final
  failure ack of a hard-cancelled handler still arrives (K-4, now covered by a
  test). Conformance cases 23–26 pin it for every SDK binding.

- **Go SDK: a re-delivered `execution_id` is not dispatched twice**
  (review 2026-10-24, K-11). An assignment whose `execution_id` was still in
  flight ran its handler a second time, acked twice, and overwrote the first
  run's cancel handle, so a later server cancel could not reach it. The runner
  now ignores it with a warning, as the Python, TypeScript and .NET SDKs
  already did. Conformance case 27.

- **Go SDK: the poll retry delay carries ±20 % jitter** (review 2026-10-24,
  K-9). After a server restart every runner's poll failed at the same moment,
  and a fixed `PollRetryDelay` brought them all back in the same instant. Each
  wait is now drawn from 0.8–1.2 × the configured delay.

- **Go SDK: the OpenTelemetry module requires the current core**
  (review 2026-10-24, K-10). `sdks/go/otel/go.mod` still pinned core
  `v0.5.0`; it now requires `v0.6.2`, the latest release.
- **`docker stop` drains the shell and demo runners** (review 2026-10-24,
  R-4). Neither binary handled SIGTERM, so the runtime died mid-job: no ack,
  claims stuck until the reaper requeued them, and outside a container the
  commands survived in their own process groups and then ran again. Running
  jobs now get `RUNNER_DRAIN_TIMEOUT_SECS` (default 8, inside Docker's 10 s
  stop grace) to finish; the rest are terminated and acked as failed.
- **A lost lease stops the handler** (review 2026-10-24, R-3). The Rust SDK
  read a `404`/`409` on lease renewal as a harmless race and let the handler
  run on, while the server had already handed the execution to another
  runner: two copies of one job, the later ack discarded, the side effect
  done twice. The handler is now aborted (the shell runner terminates the
  command's process group) and acked as failure ("lease lost"). A `403` on
  renewal stops the renew loop instead of logging the same error every 15 s.
- **A failed ack is retried** (review 2026-10-24, K-1, Rust SDK; the other
  SDKs follow separately). On a transport error or a 5xx the ack is sent
  again after 1 s and 2 s; a 4xx is never repeated. Before, a dropped
  connection on the ack of a successful 20-minute job got the job requeued
  by the reaper and run a second time.
- **Shell-runner output lines are capped at 64 KiB, and `\r` ends a line**
  (review 2026-10-24, R-5). A job writing without newlines (`base64 -w0`, a
  curl/pv/rsync progress bar) accumulated its whole output as one line in the
  runner's memory until it ran out, then shipped it as one log event. Invalid
  UTF-8 is replaced instead of ending the stream. Job output mirrored into the
  runner's own log can be switched off with
  `RUST_LOG=info,shell_runner::pipe=off` (R-12).
- **The README tells you to back up `jwt.secret`** (review 2026-10-24, C-4).
  Its environment table gave the default of `CRONIQ_JWT_SECRET` as "random
  per-start". The server actually creates `$CRONIQ_DATA_DIR/jwt.secret` on
  first boot and keeps using it, and that file signs every token and derives
  the key that encrypts stored TOTP secrets. An operator who believed the
  table would not back it up, and losing it signs everyone out and makes
  every enrolled second factor undecryptable. The table now says so and
  lists the variables it was missing (`CRONIQ_DATA_DIR`, `CRONIQ_DB`,
  `CRONIQ_PG_*`, `CRONIQ_OIDC_*`, `CRONIQ_PASSWORD_LOGIN_ENABLED`,
  `CRONIQ_REQUIRE_TOTP`, `CRONIQ_RUNNER_ENV_PASSTHROUGH`, the demo flags).
  `SECURITY.md` replaces a support table stuck at 0.10.x with the rule it
  stated: only the latest minor line gets security fixes (C-11).

### Security

- **Dependency batch of 2026-10-25** (supersedes Dependabot #884, #885, #899,
  #900, #901, #904–#908, #910, #912, #916, #918, #920–#922). happy-dom 21.0.4
  in `ui/` fixes GHSA-834v-8h66-3h79 (host code execution through an
  unsanitised import alias, high), which reached the dashboard's test
  environment only; nothing of it ships. The release image builds with
  `rust:1.98` instead of `rust:1.88`, `node:26` for the dashboard and
  `nginx-unprivileged:1.31` for the `croniq-ui` target. jsonwebtoken 11 still
  reaches `crypto-bigint` 0.5 through `elliptic-curve` 0.13, so the
  RUSTSEC-2026-0387 ignore in `deny.toml` stays. Also: the cargo minor/patch
  group, the `ui/` minor/patch group, `@vueuse/core` 15, `@types/node` 26,
  js-yaml 5 in the TypeScript conformance binding, the .NET SDK's test and
  runtime packages (including TimeProvider.Testing 10 and coverlet 10),
  Spotless 8 in the Java SDK (no reformatting), and the `rust-cache`,
  `setup-python`, `codeql-action` and `pypi-publish` actions.
- **undici 8.12.3 in the dashboard's build tree; RUSTSEC-2026-0387 assessed.**
  `npm audit` flagged three undici advisories (GHSA-4qv8-2p9j-2685,
  GHSA-f72v-6w45-q472, GHSA-xjj6-f33q-929c) in a build-time dependency of
  `ui/`; nothing of it ships in the dashboard bundle. `crypto-bigint` 0.5.5
  (RUSTSEC-2026-0387, non-constant-time arithmetic) has no patched 0.5
  release; Croniq reaches it only through `jsonwebtoken`'s EC verification of
  OIDC ID tokens against the IdP's public key, so no secret value is involved.
  It is ignored in `deny.toml` with that reasoning.

- **The dashboard carries its Content-Security-Policy as a meta tag too**
  (review 2026-10-24, U-7). The policy came only as a response header from
  croniq-server or the `croniq-ui` container, so a `dist/` served by another
  web server ran with no CSP at all. `index.html` now holds the same policy,
  minus `frame-ancestors`, which a meta tag cannot express. Where the header
  is sent it still applies; the two are identical, and a unit test fails when
  they drift.
- **ctutils 0.4.5 and tokio 1.54.1.** ctutils, which the RustCrypto `digest`
  crates use for constant-time comparisons, generated masks and compared
  `u128` values in non-constant time (RUSTSEC-2026-0385); in Croniq it sits
  under the Postgres client's SCRAM authentication (`hmac`, `sha2`, `md-5`).
  tokio's safe `AsyncFd` constructors accepted any raw file descriptor,
  including one that was closed or owned elsewhere (RUSTSEC-2026-0386, an
  unsoundness advisory); Croniq does not construct an `AsyncFd` itself.
  Lockfile only; no manifest change.
- **Deleting a user who had sent an invitation now deletes them** (review
  2026-10-24, S-2). The delete failed on the invitation's reference to its
  sender, and `DELETE /v1/users/{id}` ignored the failure: it answered `204`
  and wrote `user.deleted` to the audit log while the account stayed active
  and could still sign in. The store now removes the user in one transaction
  together with their password credentials, refresh tokens and the
  invitations they sent (a pending invitation from a removed account is no
  longer redeemable); other per-user data already followed. A delete that
  fails is now a `500`.
- **The image runs as the unprivileged `croniq` user (uid 100, gid 101)**
  (review 2026-10-24, R-1). The privilege drop lived only in the entrypoint,
  and both documented shell-runner deployments replace the entrypoint, so the
  shell runner and every `runner shell { … }` command ran as root with the
  host's bind mounts. `USER` now holds for every binary in the image. The
  entrypoint still accepts a root start (`--user 0`, compose `user: "0"`),
  fixes the data dir's ownership and drops to `croniq` as before. **Upgrade
  note:** a bind mount for `/var/lib/croniq` that uid 100 cannot write, or a
  volume from the root-based images of v0.4.0 and earlier, needs a `chown
  100:101` or one root start; the entrypoint stops with that advice instead of
  failing on the database file. `/var/lib/croniq-runner` now exists in the
  image and belongs to `croniq`, so a runner's persisted `runner_id` keeps
  working. The README's Alpine example for the shell runner adds a user, and
  the shell runner warns at startup when it runs as root.
- **A shell-runner `user` directive switches the group too** (review
  2026-10-24, R-2). Only the uid changed, so a root runner started the job with
  gid 0: its files were group-root and everything group-0-readable stayed
  readable. The job now gets the primary group from `/etc/passwd`, gid = uid
  when the uid has no entry, or the group named in `user "1000:2000"`.
- **`install.sh` refuses an archive SHA256SUMS does not list** (review
  2026-10-24, R-10). The checksum line was picked with an unanchored `grep`,
  and a missing entry handed the check empty input, which busybox's
  `sha256sum -c` accepts. The line is now matched by exact filename and must
  exist exactly once. The script also runs inside a `main` function, so a
  download cut off mid-script under `curl | sh` runs nothing.
- **The Rust runner SDK refuses hostile identifiers on ingest** (review
  2026-10-24, R-7 / K-2; issue #441 for the other SDKs). A `job_key` with
  control characters (CRLF, ANSI escapes) is acked as `failure` without
  running, not even by a catch-all handler. An unsafe `execution_id` is
  dropped without an ack. These are conformance cases 13 and 14. Both values
  had reached `tracing`, the ack's error text and, for `execution_id`, the
  path of the authenticated log-events POST unchanged, where `..` steered it
  onto another path of the same origin. The id is now one encoded path
  segment, and dot-segments are refused.
- **Release artefacts carry signed build provenance** (review 2026-10-24,
  C-8). `SHA256SUMS` sits in the same release as the archives it lists, so it
  proved integrity but not origin. Every release archive, `SHA256SUMS` and
  each published image now get a Sigstore-signed GitHub attestation, checked
  with `gh attestation verify <file|oci://image:tag> --repo
  nuetzliches/croniq`; the images additionally embed BuildKit's full SLSA
  provenance and an SPDX SBOM.
- **No unpinned installer in the build pipeline** (review 2026-10-24, C-5,
  C-13). CI and the site deploy installed wasm-pack by piping the upstream
  `init.sh` into a shell, in the deploy job next to the token that publishes
  the site; they now use the same version- and SHA-256-pinned tarball as the
  image build, via `scripts/install-wasm-pack.sh`. The image's dashboard stage
  no longer falls back to an unpinned `npm install` when the lockfile does not
  match; the build fails instead.

- **Calendar rules stored through the API or MCP no longer resolve
  placeholders, and are parsed as a rule list** (review 2026-10-24, F-2,
  F-11). A calendar stored in the database has no Croniqfile around it, yet
  its rules were compiled with full placeholder resolution, so `{env.…}`,
  `{$…}` and `{file.…}` read the server's own environment and files, and an
  invalid result could be echoed in a job's `config_error`. `POST`/`PUT
  /v1/calendars` and the MCP calendar tools now refuse placeholders and
  braces in `rules`, and stored rows that contain them fail to compile
  instead of being resolved. The rules are parsed by a dedicated
  calendar-body entry point instead of being spliced into a synthetic
  `calendar { … }` block. In a Croniqfile, a calendar rule whose placeholder
  resolves to an invalid argument is now reported with the placeholder, not
  its value. The Croniqfile parser also caps block nesting at 64 levels, so
  deeply nested input is an error rather than a stack overflow.

- **`users:admin` no longer reaches the `admin` role** (review 2026-10-24,
  A-1). A caller holding `users:admin` without the `admin` scope could create
  a user with role `admin`, promote an existing user to it, or invite one, and
  so obtain the `admin` wildcard through an account it controlled. Assigning
  the `admin` role — on `POST /v1/users`, `PATCH /v1/users/{id}` and
  `POST /v1/invitations` — now requires the `admin` scope, and so does
  editing, deactivating or deleting a user whose role is `admin`. Callers
  with `admin` are unaffected.

- **A personal access token follows its owner's current role** (review
  2026-10-24, A-2). PAT scopes were checked against the owner's role only
  when the token was minted, so a user demoted from `admin` kept every PAT
  minted before, with its `admin` scope, for as long as the PAT lived. A PAT
  now carries only those of its scopes that the owner's current role grants,
  re-evaluated on every request.

- **TOTP self-service refuses personal access tokens** (review 2026-10-24,
  A-7). Every `/v1/users/me/totp/*` endpoint — setup, confirm, disable and
  recovery-code regeneration — now answers 403 to a PAT caller, as
  `POST /v1/users/me/tokens` already did. A PAT is a long-lived bearer
  credential, not an interactive session, and together with the account
  password it was enough to switch the second factor off.

- **The login throttle works behind a reverse proxy** (review 2026-10-24,
  A-3). The per-address window on `POST /v1/auth/login` and
  `/v1/auth/login/totp` was keyed on the TCP peer and counted every attempt,
  successful or not, so behind a proxy all users shared one budget of 30
  attempts per five minutes and anyone could exhaust it for everyone. The
  window is now keyed per (client address, username), with a separate
  per-address total of 300; only failed attempts count; and the new
  `CRONIQ_TRUSTED_PROXIES` (addresses or CIDR ranges) names the proxies whose
  `X-Forwarded-For` is believed — the header of any other peer is ignored.
  See [Login throttling behind a reverse proxy](docs/operations.md#login-throttling-behind-a-reverse-proxy-croniq_trusted_proxies).

- **Wrong second-factor codes count toward the account lockout** (review
  2026-10-24, A-4). A wrong TOTP or recovery code sent together with the
  correct password cost nothing, because the correct password reset the
  failure counter on every request; the two-step path had a per-token budget
  that a fresh password login renewed. Second-factor failures on either path
  now count like wrong passwords (five lock the account for 15 minutes), the
  counter is reset only once the whole sign-in succeeds, a locked account
  cannot finish a two-step sign-in it started earlier, and each failure is
  audited as `auth.totp_failed`.

- **Password reset and invitation redemption are bounded** (review
  2026-10-24, A-5, A-6). `POST /v1/auth/password-reset/request` now goes
  through the login throttle (429 when exhausted), sends at most one reset
  mail per account every five minutes, and retires the account's older reset
  links when it issues a new one; `…/confirm` retires every open link of the
  account and refuses a deactivated account (410). Redeeming an invitation
  now claims it with a conditional update before the account is created, so
  one invitation yields one account even when it is redeemed twice at once,
  and a failure to store the new account's password is reported instead of
  answering 201.

- **Shell alert channels no longer inherit the server's environment**
  (review 2026-10-24, A-8). The command of a `shell` channel ran with the
  server's full environment, including `CRONIQ_JWT_SECRET` and every other
  credential the server was started with. It now starts from an allowlist
  (`PATH`, `HOME`, locale, the Windows essentials) plus the `CRONIQ_JOB_KEY`,
  `CRONIQ_EVENT`, … variables it is handed. A script that reads another
  variable from the server's environment must have it named in the new
  `CRONIQ_ALERT_ENV_PASSTHROUGH`. See
  [Shell alert channel environment](docs/operations.md#shell-alert-channel-environment-croniq_alert_env_passthrough).

- **A replayed refresh token ends the account's sessions** (review
  2026-10-24, A-9). The server recognised a refresh token that had already
  been rotated or logged out, but only answered 401. When such a token comes
  back more than 60 seconds after its revocation — beyond any race between
  two tabs — every refresh token of the account is now revoked, its live
  access tokens are invalidated through the token generation, and the event
  is audited as `auth.refresh_reuse_detected`. Two new store methods back
  this (`refresh_token_get`, `revoke_refresh_tokens_for_user`); no migration.

- **OIDC sign-in uses PKCE and caches the IdP's keys; API-key revocation is
  bounded** (review 2026-10-24, A-10). The authorization-code flow now sends
  an S256 PKCE challenge, derived per login from its `state` so no stored
  state changes. The IdP's JWKS is cached for ten minutes, refetched for an
  unknown key id, and the cached set is used when a refetch fails, so a JWKS
  outage at the IdP no longer fails every sign-in. `GET /v1/auth/oidc/login`,
  which writes a pending-login row per anonymous request, is throttled per
  client address like the password login. `DELETE /v1/api-keys/{id}` is now
  bounded like minting a key: a caller without `admin` may revoke only keys of
  clients whose scopes it holds itself. `docs/operations.md` now states that
  an access token issued to an API client stays valid until it expires after
  the client is deactivated.

- **Seed credentials no longer outlive `croniq init` in the container**
  (review 2026-10-24, C-3, R-9, R-6). The Docker entrypoint exported the
  values of `CRONIQ_ADMIN_PASSWORD_FILE` and `CRONIQ_INIT_API_KEY_FILE` and
  then started the server with them, so they stayed in the server's
  environment and in that of every process it spawned; it passed the admin
  password and API key to `croniq init` on the command line; and `croniq init`
  wrote a key it had been given to `$DATA_DIR/initial-credentials` whenever
  stdout was not a terminal. Now the entrypoint hands both values to
  `croniq init` through its environment only and removes them — and
  `CRONIQ_ADMIN_PASSWORD` in any case — before starting the server.
  `croniq init` reads `--password` and `--api-key` from `CRONIQ_ADMIN_PASSWORD`
  and `CRONIQ_INIT_API_KEY` as well, prompts for the password without echo,
  and confirms a supplied API key by its prefix instead of copying it
  anywhere; `--print-secrets` on `init` is accepted but has no effect. The
  README's `<VAR>_FILE` paragraph now says which variables the server reads
  from a file itself and which only the entrypoint does.

- **"sslmode" in a Postgres password no longer weakens TLS** (review
  2026-10-24, S-7). Whether the connection string set its own `sslmode` was
  decided by a substring match, so a password, user or database name
  containing "sslmode" counted as an explicit setting: the remote default
  `require` and `CRONIQ_PG_SSLMODE` were ignored and the driver's `prefer`
  applied, which falls back to cleartext against a server without TLS. Only a
  real `sslmode` parameter — a query key in a URL, or a key in a key=value
  string — counts now.

- **A runner can no longer take over another runner's execution lease**
  (review 2026-10-24, P-14). Every poll refreshed the lease of each execution
  id the runner listed as in flight and recorded that runner as the holder,
  without checking that it held the claim. Listing another runner's ids made
  that runner's lease look absent to the stale-claim reaper, which could then
  requeue live work. A poll now refreshes only leases the runner already holds,
  or — after a restart emptied the lease map — those the store shows it has
  claimed.

- **`croniq init` no longer seeds `CRONIQ_API_KEY` as an admin client**
  (review 2026-10-24, follow-up to R-6). `init`'s `--api-key` shared its
  name with the CLI's global `--api-key`, so a `CRONIQ_API_KEY` exported on
  the host — typically a narrow runner or client key — was taken as the key
  to seed and stored as a new `admin`-scoped client. `init` now seeds only
  from its own `--api-key` typed on the command line or from
  `CRONIQ_INIT_API_KEY`. `--scopes` without either is an error instead of
  being ignored.

## [0.49.0] - 2026-10-22

### Added

- **Alert on failures in a row, and on the recovery.** Croniq now counts,
  per job, the runs in a row that failed for good (dead-lettered or dropped;
  a run that succeeds on retry is not one), and keeps the count across
  restarts. `min_consecutive N` on a `job_failed` rule fires from the Nth such
  failure on — a job that talks to a flaky provider pages when it stays
  broken, not on every blip. The new trigger `when job_recovered` fires on the
  success that ends a streak, when the streak was at least its
  `min_consecutive` long, with how many runs failed, since when, and the last
  error; `throttle` limits a flapping job to one recovery per window. A
  recovery closes the incident: the job's `job_failed` throttle windows are
  cleared, so the next failure alerts at once. The dashboard names the
  trigger and shows "In a row" on a rule that sets it; the DSL generator
  offers both. See
  [Failures in a row, and the recovery](docs/operations.md#failures-in-a-row-and-the-recovery).
  - When an acknowledgement ends with a success, its recovery now goes to the
    job's `job_recovered` rules if it has any, and to its `job_failed` rules'
    channels only when it has none — once, not twice.
  - Migration 035 adds `job_failure_streaks`.
- **Acknowledge a failing job instead of snoozing its rule.** A job that
  keeps failing for a reason nobody here can fix — an upstream outage — kept
  alerting while there was nothing to do but wait, and the only way to quiet
  it was a rule snooze: every job the rule matched went quiet, until a time
  someone guessed, or until someone remembered to lift it. An
  acknowledgement quiets that one job and ends by itself: its next
  successful run ends it and sends the channels a **recovery**; if it runs
  out first (72 hours by default, 7 days at most) the watchdog ends it and
  alerts that the job is **still failing**. *Acknowledge failure* on the
  job's overview, next to its last failure; *Renew* or *Resume alerts* while
  it lasts. See [Acknowledging a failing job](docs/operations.md#acknowledging-a-failing-job).
  - Held-back alerts are recorded in the delivery log with the new state
    `acknowledged`, and counted per failed run. A delivery now carries a
    `kind`, `alert` or `recovery`; the Deliveries list marks recoveries.
  - A recovery reaches webhooks as `"event": "job_recovered"` and shell
    channels as `CRONIQ_REASON=job_recovered`; shell channels also get
    `CRONIQ_EVENT` on every alert, with the values a webhook's `event` has.
    A recovery is not throttled and clears the job's throttle windows, so a
    failure after it alerts at once. The ran-out alert is a `job_failed`
    with `"reason": "ack_expired"`, not throttled either.
  - Only a job whose latest finished run failed can be acknowledged
    (`409 job_not_failing` otherwise).
  - New endpoints `GET`/`POST`/`DELETE /v1/jobs/{job_key}/alert-ack` and
    `GET /v1/alerts/acks`, and a new scope `alerts:ack`, granted to the
    `operator` role. New metrics `croniq_job_alert_ack_since_timestamp` and
    `croniq_job_alert_ack_suppressed`; audit events `alerts.ack.set`,
    `alerts.ack.cleared`, `alerts.ack.recovered`, `alerts.ack.expired`.
    Migration 034 adds `job_alert_acks` and `alert_deliveries.kind`.
  - The throttle seed at boot no longer counts a held-back row as a fire,
    nor a fire from before the job's latest recovery.
- **A Notes inbox.** *Notes* in the sidebar, under Runs (`g` then `o`), lists
  every thread that carries a note — a run's notes, or a job's own — newest
  activity first, with quick filters *Mine* (threads you have written in),
  *Unread* and *All*, and a badge counting the threads with something new by
  someone else. A run's thread opens beside the list with the run detail, so
  a colleague's question can be read and answered without leaving the inbox.
  - **Opening the inbox marks it read.** Each user has one marker — the
    newest note their inbox has shown — kept on the server so it follows
    them between browsers; it only moves forward and never past the
    server's clock. What was new on arrival stays highlighted, and listed
    under *Unread*, until the next visit. Any kind of note by someone else
    counts as news, a plain *checked* included; your own never do.
  - New endpoints: `GET /v1/notes/threads` (`executions:read`; any caller)
    and `GET`/`PUT /v1/users/me/notes-seen` (`executions:read`; users only,
    `403` for an API key). Migration 033 adds `user_notes_seen` and an index
    on `job_notes(created_at, author_id, job_key, execution_id)` for the
    unread count.
  - Collapsing the sidebar no longer names a link with a badge by its number
    alone: the Dead Letters entry was announced as just "3".
- **A quoted job key on Runs and Jobs means that one job.**
  `"search:journal-sync"` in the search box asks what
  `?job_key=search:journal-sync` asks — the job with exactly that key —
  instead of every job whose key contains it, so `search:journal-sync-full`
  no longer slips in. Unquoted, the box still searches by substring (on Jobs,
  of the description too); typographic quotes (“…”, „…“) count as well. On
  Runs, a quoted key beside a different pinned *Job* chip matches nothing, as
  both filters apply.

- **`devstack up` runs the dev stack under
  [devstack](https://github.com/nuetzliches/devstack)** (0.7.0 or newer).
  `devstack.toml` describes the same API, demo runner and dashboard as
  `node scripts/dev-stack.mjs`, on the same ports 4230 and 4231 (run one or
  the other). devstack builds each binary in the background and switches to
  a change once it is healthy, and it gives each git worktree a stack of its
  own on ports moved by 100. A new migration waits for `devstack promote api`,
  and `devstack run reset-db` seeds a fresh dev database.

### Changed

- **"Run time by job" shows what the failures cost.** A job with many
  failures could spend most of its run time failing or hardly any, and the
  card only counted them. Each bar now ends with the part of the run time
  its failed and dead runs took, in the error tone, and the header adds
  "… of it failing". The failed badge's tooltip sets a typical failed run
  against a typical succeeded one — "a failed run typically took 0.4 s, a
  succeeded one 38 s" — and, when they differ fourfold and the longer is
  past a second, says which way: failures that end early point at what
  fails on start, failures that outlast the successes at timeouts or hangs.
  `GET /v1/insights/runtime` gains `failed_ms`, `succeeded_median_ms` and
  `failed_median_ms` per job (lower medians, like `wait_median_ms`; null
  without such a run). Cancelled runs count in the total but in neither
  median.

- **Holding the live timeline on hover is off by default, and covers the
  whole card.** The hand beside Pause now starts switched off, so the
  picture keeps moving under the pointer unless asked not to; a choice
  already made in this browser is kept. Switched on, hovering anywhere on
  the card holds it — the lane labels and their countdowns too, not only
  the track — so a label can be clicked without it sliding away.

### Security

- **rustls 0.23.46, rustls-webpki 0.103.16 and webpki-roots 1.0.10
  ([#866](https://github.com/nuetzliches/croniq/pull/866)).** rustls fixes
  four client-side advisories: `Debug` output of client session values that
  included TLS secrets (RUSTSEC-2026-0346), application data sent to the
  outer server after an ECH rejection (RUSTSEC-2026-0347), up to 1 GiB
  allocated by Brotli certificate decompression before authentication
  (RUSTSEC-2026-0348), and an unauthenticated ServerHello that could
  downgrade later connections to classical key exchange (RUSTSEC-2026-0349).
  rustls-webpki could accept distrusted intermediates during certificate
  verification (RUSTSEC-2026-0382), and webpki-roots still trusted the
  distrusted emSign intermediates (RUSTSEC-2026-0381).

  Every TLS client in Croniq runs on rustls: the server's outbound HTTPS and
  SMTP, the Postgres connection, the CLI and the Rust runner SDK. Lockfile
  only; no manifest change.

### Fixed

- **`dead_letter true` on an alert rule fires again, and channels get the
  reason they were promised.** The completion processor handed the alerts the
  retry policy's sentence about why a run gave up ("exhausted after 3
  attempts…") where the contract has one of two words, `dead_letter` or
  `dropped`. A rule with `dead_letter true` compares against that word, so it
  never matched and never fired; shell channels got the sentence as
  `CRONIQ_REASON`, webhooks as `"reason"`. Both now carry `dead_letter` or
  `dropped`, as documented.
- **A deep link to the last rows of a list shows the whole row.** The list
  scrolled to the row as soon as it rendered, but the rows went on growing for
  a frame or two after that, and a scroll aimed at one of the last rows
  stopped where the end of the list had been, leaving the row cut off below
  the fold. For a moment after the scroll, until you scroll yourself, the row
  is now kept in view while the list settles.
- **The dashboard's failure heatmap puts each failure on its own day, in your
  time zone ([#864](https://github.com/nuetzliches/croniq/issues/864)).**
  Three things were wrong with it:
  - **Wrong row.** `GET /v1/insights/failures` counted days back with
    `(today's midnight − fire_at).num_days()`, which truncates toward zero.
    Every failure from yesterday landed in today's row, so today could show
    failures at hours still to come, and every older day slid one row
    towards it. Failures are now bucketed by calendar date.
  - **Wrong label.** The rows were labelled from a fixed Mon–Sun list, so
    today always read "Sun". The response now carries each row's `dates`, and
    the dashboard labels the rows from them, with the date in the tooltip.
  - **Unnamed zone.** Days and hours were UTC, and nothing said so. The
    endpoint takes an IANA `tz` (UTC when absent; an unknown name is a
    `400`) and reports the zone it counted in as `timezone`. The dashboard
    asks for the browser's zone, the one it shows every other time in, and
    names it beside the heading.
- **A note written with an API key is signed with the client's name.** It
  was signed with the client id, which for a client created by `croniq init`
  or the dashboard is a UUID — what the Notes inbox, a run's and a job's notes
  and the note badges then showed as the author. The author name is now the
  API client's name, falling back to the client id only when the client has
  no row or a blank name. `author_id`, which decides *Mine* and who may delete
  a note, is unchanged. The name is still stored when the note is written, so
  notes signed before this keep showing the id.

## [0.48.1] - 2026-10-08

### Fixed

- **A restart restores a triggered run as it was asked for
  ([#855](https://github.com/nuetzliches/croniq/issues/855)).** Queued
  executions were rebuilt from the job's config, so a `POST /v1/trigger`
  with `metadata`, a `timeout` or `require`/`prefer` came back after a
  restart as a plain run without them — a handler branching on its
  metadata silently did the narrower work. And `catch_up` treated it like a
  missed fire: `none` cancelled it, `latest` kept it only if no scheduled
  fire was queued after it. That hit exactly the triggers deploy
  maintenance holds back while a server container is recreated. Restored
  executions, and those the watchdog requeues, are now built from their
  own row (metadata, `__timeout`, `__require`/`__prefer`; the job only
  fills what the row lacks). Triggers and dead-letter replays are marked
  `__requested` and restored whatever `catch_up` says; it still folds or
  cancels the runs the schedule produced. A trigger queued by an earlier
  version has no mark, so on the first restart after the upgrade
  `catch_up` still applies to it, though its metadata is now kept.

## [0.48.0] - 2026-10-08

### Changed

- **`catch_up all` replays the fires missed while the server was down
  ([#851](https://github.com/nuetzliches/croniq/issues/851)).** A restart
  used to run the earliest missed fire once and drop the rest, whatever
  `catch_up` said; the policy only reached executions already queued at
  shutdown. Now, when `catch_up` is written out — in the job or in
  `defaults { }` — `all` replays each missed fire, oldest first and at most
  `max_queue_depth` of them (the most recent), `latest` runs one, and
  `none` skips them and waits for the next fire. Left unset, nothing
  changes: a missed fire runs once. **If your Croniqfile writes
  `catch_up all`, as the README's example does, a restart after downtime
  now runs each fire it missed** — an hourly job down for four hours runs
  four times on startup. Ephemeral jobs keep the single run. See "Fires
  missed while the server was down" in `docs/operations.md`.

- **Hover texts across the dashboard are tooltips.** Every native `title`
  tooltip is replaced by one in the dashboard's own style, which shows
  sooner, wraps long text (a run's whole error, a run's notes one per
  line) and can also be reached from the keyboard. An icon-only button
  keeps its hover text as its accessible name. A lint rule keeps native
  titles from coming back.
- **"Run time by job" reads as a calm table.** The bar is now each row's
  background, measured against one width, instead of a track that shrank
  with the labels beside it. Runs and failures are badges in aligned
  columns, and they link to the job's runs on `/executions` — failures
  to its failed runs — over the window the card is showing.
  `/executions` offers "Last 30 days" to match.
- **"Run time by job" shows waiting apart from running.** Its figures
  were, and still are, handler time as the runner measures it; how long
  a run waited for a runner was nowhere. Each bar now starts with the
  typical wait (in the timeline's wait colour), followed by the run time,
  and the header reads "~8m waiting · 9m running". The wait is each job's
  median wait per run, times its runs, rather than the waits summed: a
  run that came due while the server was down waits for hours, and a sum
  turned every bar into that one run. `GET /v1/insights/runtime` gains
  `wait_median_ms` per job.
- **Priority shows next to the job.** A job with `priority high` or
  `priority low` carries a badge after its key in "Run time by job" and
  in the live timeline's lane labels, as it already did on `/jobs`.
- **"Recent failures" can hide what is already checked.** A "Hide
  checked" switch leaves out failures someone has marked as checked, so
  the five rows are the ones nobody has looked at yet. Off by default and
  remembered per browser.
- **A deep link scrolls its list to the row.** Opening `/jobs/<key>`,
  `/executions/<id>`, `/alerts/rules/<name>`, `/calendars/<id>` or
  `/dead-letters/<id>` scrolls the list so the selected row is
  in view next to its detail, instead of leaving the list at the top.
- The "Success rate (24h)" tile links to the last 24 hours of failed
  runs rather than to all of them.

### Fixed

- **API- and runner-registered jobs resume their schedule after a restart
  ([#850](https://github.com/nuetzliches/croniq/issues/850)).** On boot the
  server restored each trigger's pending fire from `job_states` before it
  had added the jobs registered through the API or an SDK, so those started
  over from the boot instant. An `every` schedule never fired on a server
  restarted more often than its interval, a fire missed while the server
  was down was not caught up as it is for Croniqfile jobs, and the
  dashboard kept the previous process's fire time and showed the job as
  overdue. They are now restored like Croniqfile jobs: a missed fire runs
  once at startup and the schedule continues from there. The boot log no
  longer lists every API job as a state row without a job.
- **Claims left behind by a server restart are released on the runner's
  first poll ([#848](https://github.com/nuetzliches/croniq/issues/848)).**
  A server restarted on its data — a container restarted on its volume —
  while executions were `claimed` kept them claimed until the stale-claim
  reaper's `timeout + grace`, minutes for most jobs and every later fire of
  a `singleton` job held for as long. The faster release for claims a
  runner stops reporting (#817) works from an in-memory lease map, which
  the restart had emptied. Each runner's first poll to the new process now
  also compares the claims it held under the old one with its `inflight`
  list, and requeues those it does not report: same attempt, a `warn` line
  in the execution's log, an `execution.unreported_claim_requeued` audit
  event. Claims the runner still reports, and those of runners that do not
  come back, are left as before.
- **Runner SDKs refill a freed slot at once instead of after the capacity
  back-off ([#845](https://github.com/nuetzliches/croniq/issues/845)).**
  A runner at `max_inflight` polls, gets an immediate answer, and then
  waits the capacity back-off (500 ms by default) before polling again. Every SDK slept that wait out in full,
  even when a handler finished a few milliseconds into it. With short
  handlers the back-off, not the work, set the pace: a wave of jobs
  drained at `max_inflight` per half second, and the priority order that
  0.47.1 restored mostly showed up as `low` waiting longest. The wait now
  ends as soon as an in-flight execution completes. It still keeps a full
  runner from polling in a tight loop, and cancels still arrive within it.
  Go SDK: fixed in `sdks/go`. Rust SDK (`croniq-runner-sdk`): covered by
  `tests/at_capacity_work.rs`, since Rust has no runner-case binding.
  .NET, Java, Python and TypeScript changes are in their changelogs. New
  conformance case 22 sets a 5 s back-off and requires the next execution
  to be acked well inside it.

## [0.47.1] - 2026-10-07

### Fixed

- **`priority high` is honoured for jobs that fire at the same moment.**
  The scheduler queued each fire as soon as it had written its row, and
  woke the waiting runners each time. A runner with free slots therefore
  took the first job of a wave before the next one was queued, and a wave
  went out in the scheduler's internal order, the same in every wave: a
  `high` job could be claimed after `normal` and `low` jobs that fired in
  the same second (issue #841). A tick now writes all of its fires first
  and queues them in one step, so the queue ranks the whole wave by
  priority. Adoption fires after a deploy (`run_on_register`) are queued
  the same way. The first job of a wave now waits until the rest of the
  wave is written, which with a normal store takes milliseconds.

## [0.47.0] - 2026-10-07

### Added

- **The dashboard shows where the run time went.** A "Run time by job"
  card replaces the 24-hour throughput chart. It lists the jobs by how
  much run time their finished runs used, largest first, with a bar
  relative to the busiest job, the run count and failures. A dropdown
  switches between the last 24 hours, 7 days and 30 days, and the choice
  is remembered in this browser. The first ten are shown, the rest behind
  "Show all".
  - New endpoint `GET /v1/insights/runtime?window=24h|7d|30d`
    (`executions:read`). It sums in the store with one grouped query, so
    a month of history is not cut off at a row limit. Runs still going,
    ephemeral runs, and history removed by `execution_retention` or
    `keep_last` are not counted.

- **Hovering the live timeline no longer has to stop it.** A hand button
  beside Pause switches off the hold on hover, so the picture keeps moving
  under the pointer. It is on by default, as before, and the choice is
  remembered in this browser.

### Changed

- **The dashboard's "Queue depth" and "Running" move with the live
  timeline.** They used to come from `/health`, polled every 5 s: the
  in-memory dispatch queue, and what the runners last reported in flight.
  Now they count the queued and claimed runs in the timeline's own stream,
  over the same connection, so the cards and the timeline agree.
  - Ephemeral runs no longer count towards "Running". They have no row,
    so they never had a bar on the timeline or a place in the run list the
    card links to.
  - Without the stream (no `executions:read`, reconnecting, or more than
    500 runs active at once), the cards fall back to `/health`.

### Fixed

- **The overview under the live timeline no longer jumps.** Its bars,
  runs started per five seconds, were cut from the current instant, so
  every tick moved every boundary and runs a few seconds apart were grouped
  one way and then the other. With one shared scale, the whole strip
  changed height. Bars now sit on a fixed five-second grid and only change
  when a run arrives or a bar leaves the window.
  - `GET /v1/dashboard/forecast` (and the `dashboard_forecast` MCP tool)
    puts its buckets on the same kind of grid, whole multiples of the bucket
    size since the epoch. The first bucket starts up to one bucket before
    now and counts only fires still ahead, and there is one bucket more than
    the window holds. This also steadies the dashboard's "Next hour"
    histogram.
  - The bars also glide now, like the timeline above them. They used to
    stand still for a second and then step left.

- **Hovering the live timeline holds all of it, not just the motion.**
  Lanes kept greying and sliding to their new place, countdowns kept
  counting and new runs kept appearing under the pointer. Now the hover
  holds the picture the way Pause does, until the pointer leaves.

## [0.46.0] - 2026-10-07

### Added

- **The detail beside a table can be resized.** On the Runs, Dead
  Letters, Jobs, Calendars and Alerts screens, drag the edge between the
  table and the detail to make it wider or narrower.
  - With the edge focused, ←/→ move it by 16 px (64 px with Shift) and
    Home/End jump to the narrowest and widest; a double-click puts it back
    to the default: 416 px for a run or a dead letter, 480 px for a job, a
    calendar or an alert rule.
  - The table keeps at least 360 px, and the detail at least 320 px.
  - The width is remembered per browser, separately for each screen. A
    window too narrow for it shows less for now and keeps the saved width
    for the next wide one.

- **Tables can show times as the time of day.** A toggle in a time column's
  heading (or `t`, anywhere outside a text field) switches between "3 min
  ago" and the time itself, to find the run from 14:00 without doing
  arithmetic.
  - It covers every table with a time column: Runs ("Fired"), Jobs ("Next
    fire", "Last fire"), Dead Letters ("Died", "Expires"), alert deliveries
    ("Fired"), the audit log ("When") and Runners ("Last poll").
  - Today's times show `14:02:11`; other days add the date (`06.10.
    14:02:11`), and another year adds the year.
  - Times are in the browser's zone, which the heading names once, as the
    log panel does beside "Logs". "Today" is today in that zone.
  - The tooltip shows the other form, with the zone's abbreviation.
  - One choice for all tables, remembered per browser and not part of the
    URL.

- **Favorite jobs.** A user can star the jobs they keep an eye on, in the
  job detail or on the Jobs list.
  - The live timeline puts starred jobs first (a star button beside the lane
    order switches it off) and marks their lanes with a ★.
  - The Runs screen has "Favorites only", carried in the URL as
    `?favorites=1`; the Jobs list has the same filter.
  - Favorites are per user and stored on the server, so they follow the
    operator to another browser. An API key has none.
  - New endpoints `GET /v1/users/me/favorites` and
    `PUT`/`DELETE /v1/users/me/favorites/{job_key}` (`jobs:read`), and a
    `favorites=1` filter on `GET /v1/executions`, which answers `400` for a
    credential with no user rather than every run.
  - A star is the operator's view state, not part of the job, so the
    Croniqfile does not own it (ADR-0006): it is keyed by job key, survives
    adopting the job and a reload, and goes when the user is deleted.
  - Migration 032 adds the `user_favorite_jobs` table.

- **The dashboard shows a job's dispatch priority.**
  - The Jobs list puts a `high` or `low` badge beside the key.
  - The job detail has a "Priority" row saying what it does.
  - A `normal` job shows neither.
  - `GET /v1/jobs` and `GET /v1/jobs/{job_key}` carry it as a typed
    `priority` field (`"low"` / `"high"`, absent for `normal`), so clients
    need not read the reserved `__priority` metadata.
  - API-created and SDK-registered jobs are always `normal` (#826).

- **`node scripts/dev-stack.mjs --busy` starts a busy dashboard.**
  `Croniqfile.busy` has 49 jobs firing every 10 seconds to every few
  minutes, with `priority`, `singleton` + `coalesce schedule` and one
  `disabled` job, so the live views have more lanes than fit and something to
  show. It keeps its own data directory, and the demo runner gets 8 slots.

- **Operator notes on failed runs and jobs.** An operator can now mark a run
  as *checked*, or leave a *question*, an *idea* or a plain *note* on it or on
  its job, so colleagues see that a failure has been looked at and what was
  found. "Recent failures" on the dashboard and the Runs list show who checked
  a run and how many questions are open; the dashboard row has a one-click
  "checked", the run detail has the full thread, and the job detail gains a
  *Notes* tab with every note on the job. Notes are plain text and survive
  execution retention: the run a note names may be pruned, the note is not.
  New endpoints `GET`/`POST /v1/notes` and `DELETE /v1/notes/{id}`; writing
  needs the new `notes:write` scope, which operators get by default (viewers
  read only), and a note can be deleted by its author or an admin. Both writes
  are audit-logged as `note.created` / `note.deleted`. Migration 031 adds the
  `job_notes` table.

### Changed

- **The live timeline keeps every lane and orders them by job key.** It used
  to show ten lanes, chosen by urgency and listed by next fire. A job that had
  just fired dropped down the list, often out of the ten, at the moment its
  run crossed "now", and `+39 more` led nowhere. Now:
  - Past ten lanes the card scrolls, and Expand shows every lane.
  - Lanes are listed by job key by default, so a lane stays put while its job
    fires. A toggle switches to next-fire order.
  - Both choices are remembered per browser (#828).
  - In next-fire order, a lane whose job has just fired no longer drops away
    at "now":
    - It is held in place, greyed, for at least 5 s and while its run is
      still waiting or running, up to 20 s.
    - Then it slides to its new place, and the other lanes slide with it.
    - The schedule is re-read right after a fire rather than on its 15 s
      poll, so the hold starts with the run.

- **The live timeline's span is chosen on a full-width range selector, and
  the picture can be paused.** The `5 s … 5 min` select is replaced by an
  overview strip of the last five minutes and the next one, with "now" a
  marked line at five sixths. Left of the line are runs started per slice,
  failures in red; right of it the forecast, the schedule's fires in outline.
  The selection on the strip is exactly what the track shows, and the track
  draws its "now" line where now falls in it:
  - Its left edge reaches back up to five minutes.
  - Its right edge reaches up to a minute into the forecast.
  - Pulling the right edge before "now" looks back, which pauses the view on
    that moment.
  - Its body moves both edges, and the arrow keys move or resize it.
  - The range is remembered per browser; a look back is not.

  The Pause button freezes the picture, keeping a snapshot of runs and
  schedule so it stays readable while the stream moves on, and "Live" returns
  to now. Hovering the track holds the motion, so tooltips can be read and
  short runs clicked (#829).

  For the forecast, `GET /v1/dashboard/forecast` takes an optional
  `bucket_seconds` (at least 5) for sub-minute buckets, and its response
  carries `bucket_seconds`.

- **A run waiting for a runner is visible while it waits.** Its wait used to
  show only afterwards: a second or two at the "now" line is a few pixels,
  under the line's own pulse. While a run waits:
  - its wait bar is solid and full height;
  - a yellow marker sits on the line;
  - the lane label reads `queued`.

  The "Next hour" histogram no longer shifts sideways when the header's
  status or counts change width.

- **The live timeline no longer stutters when many jobs pass "now".** In a
  burst the stream sends a frame every quarter second, and each one used to
  re-render every bar of every lane, each bar a `RouterLink` component. The
  motion also ran as a `requestAnimationFrame` loop that re-layered the page
  sixty times a second. Now:
  - The motion is a Web Animation the compositor plays off the main thread.
  - Bars and lane labels are plain links behind one click handler.
  - Each lane re-renders only when its runs change.
  - The markers on the "now" line share one animation.

  Measured at 4× CPU throttling during a burst: long tasks went from 7
  (392 ms) to 3 (158 ms), and frame p95 from 67 to 50 ms, with almost twice
  the runs in the window. Native rendering time halved.

### Fixed

- **Runs and jobs show times in the viewer's zone, and say which.** A run's
  log panel (and "Copy the logs") sliced the UTC timestamp, so the same event
  read one hour on `/console` and another in the run; it now uses the
  browser's zone, named beside "Logs". A job's "Next fire" put the trigger's
  zone in brackets after a time shown in the browser's zone — a Berlin
  browser read "14:00:00 (UTC)" for a 12:00 UTC fire. The trigger's zone is
  now its own "Schedule zone" fact. Every absolute time in the dashboard
  ("Created", "Updated", "Last fire", "Fired", the tooltips behind "3 min
  ago") now carries its zone abbreviation, so it can be told apart from UTC.

- **A job is no longer "overdue" for the second before it fires.** The
  `overdue` flag of `GET /v1/jobs/states` (the dashboard's red "overdue")
  and `croniq_job_overdue` were set the moment a next fire was past due. The
  scheduler takes a fire on its one-second tick, so every job was briefly
  past due right before it fired. The dashboard, which now re-reads the
  schedule right after a fire, showed nearly every job as overdue just
  before "now", and a Prometheus scrape in that instant could trip a
  `croniq_job_overdue == 1` alert. Both now need the fire to be more than
  30 seconds past due.

- **A held lane counts from the fire it is holding at.** In next-fire order a
  lane whose job has just fired is held in place, greyed. Its label showed the
  time to the next fire it would move to ("in 8 s"); it now says "fired 6 s
  ago".

## [0.45.0] - 2026-10-06

### Added

- **`coalesce schedule` folds scheduled fires into a queued run.** For a
  level-triggered poller (`every 1 minute`, `singleton`, the handler drains
  whatever is open), every fire that piled up behind a stuck run used to run
  afterwards, one after the other, and all but the first found nothing to do.
  With `coalesce schedule` a scheduled fire that falls due while an
  execution of the job is queued and not yet claimed folds into it: no
  execution row, no work item, the schedule advances, and the scheduler logs
  `scheduled fire coalesced into a queued execution`. The rule is the
  trigger fold's (#759): never into a claimed run, never into one a
  parameterised trigger created. It includes the bare `coalesce` trigger
  fold. `validate` rejects any other argument to `coalesce`, and the DSL
  generator offers it as "Fold scheduled fires too" (#818).

- **`priority` orders dispatch when a backlog drains.** A job now declares
  `priority low|normal|high` (default `normal`, also settable in
  `defaults { }`). When a runner polls, it is handed the waiting execution
  with the highest effective priority, FIFO among equals — so after a runner
  restart or stall the latency-sensitive jobs leave the backlog first and an
  hourly safety-net schedule last, instead of everything going out in fire
  order. Aging bounds starvation: every five minutes an execution has waited
  since its `fire_at` counts as one level up, so a `low` run that has waited
  ten minutes competes as a fresh `high` one. Nothing in flight is
  pre-empted, and `singleton` / `max_concurrent` / `concurrency_group` still
  hold a high-priority run back; it keeps its queue position without blocking
  the work behind it. The level travels in the reserved `__priority` metadata
  key, so scheduled fires, triggers, retries, watchdog requeues and
  dead-letter replays are ranked alike, and a caller cannot set it. An unknown
  value is a validation error. `metadata { priority high }` stays a plain
  label; jobs created through the API or registered by an SDK are `normal`
  for now. Without the directive, the one visible change is aging itself: an
  execution that has waited more than five minutes longer than the ones
  queued ahead of it — typically one the watchdog requeued to the back of the
  queue — now goes first. The DSL generator offers the directive in the job
  form and the `defaults` tab (#819).

- **The live console keeps the startup log.** Everything the server logs
  before it starts serving — `loading Croniqfile`, `configuration loaded`,
  the alert evaluator line, boot diagnostics — is pinned in its own buffer,
  which the 1000-event ring cannot push out, and replayed on every console
  connection. The console shows it as a collapsible "Startup" section above
  the tail, not counted against the 2000-event buffer. A console that stays
  open across a restart replaces it with the new process's. On the wire,
  `GET /v1/events/stream` sends these events first, marked
  `"startup": true`, also when `snapshot=0`. `failure-alert evaluator armed`
  now names the rules it loaded, and a server with no rules says so
  (`failure-alert evaluator idle`). Before this, the startup summary had
  usually dropped out of the 200-event backfill within minutes of a
  restart (#810).

- **The Runs screen jumps to the next failure.** With no state filter set and
  at least one failed or dead run loaded, a "Next failure" button in the
  filter bar shows how many there are and scrolls to the next one below the
  cursor, wrapping back to the top after the last. It moves the j/k cursor,
  so Enter opens the run it landed on. It counts only the rows on screen; a
  failure further back needs "Load older" first.

### Changed

- **Docker layer caches live in GHCR, not in the Actions cache.** The
  `mode=max` buildx caches of `ci.yml` and `release.yml` had grown to
  6.6 GB of the repository's 10 GB Actions cache, so GitHub evicted the
  Rust caches and the v0.44.0 release built its Windows binary cold. They
  are now registry caches, stored as `buildcache-<platform>` and
  `buildcache-release-<platform>` tags in `ghcr.io/nuetzliches/croniq`.
  Those tags are build cache, not images: they cannot be run (#809).

- **The conformance schema check runs once, and only when a case changed.**
  Each of the five SDK workflows carried its own copy of the
  `Conformance YAML schema` job, and all five ran on every PR, including
  PRs that touched no SDK. It now lives only in `dotnet-sdk-ci.yml`, whose
  aggregator is a required check, and runs when `sdks/conformance/**`
  changes. The required-check names are unchanged (#805).

- **The e2e smoke job runs on the runner's Chrome.** CI no longer installs
  Playwright's Chromium; the suite uses the Google Chrome that ships with
  the ubuntu-latest image (`channel: 'chrome'`, CI only). The browser
  itself was cached, but its apt dependencies were installed on every run,
  and that step alone took anywhere from a few seconds to over six minutes.
  Local runs still use Playwright's bundled Chromium (#808).

- **The Runs screen shows a job or runner deep link as a chip.** A
  `?job_key=` or `?runner_id=` filter used to appear as a second, unlabelled
  read-only input next to the search box, cut off at its width and removable
  only with every other filter. It is now a labelled chip ("Job",
  "Runner") that sizes to the key, shows the full value on hover, and has its
  own ✕ that drops just that filter. The filters themselves are unchanged:
  `job_key` stays an exact match, the box stays a search.

### Fixed

- **A claim the runner never received no longer blocks a `singleton` job
  for `timeout + grace`.** When a poll response carrying work did not reach
  the runner (client-side poll timeout, dropped connection) or the runner
  discarded it, the execution stayed `claimed` until the stale-claim reaper's
  `timeout + grace` — seven minutes for a `timeout 5 minutes` job — and every
  later fire of a `singleton` job queued behind it. Nothing logged the loss
  on either side. The runner's own polls already said it did not hold the
  execution: every poll lists what the runner has in flight. The poll handler
  now requeues a claim its runner has not listed for 60 seconds, keeping the
  attempt number, with a `requeued claimed execution its runner no longer
  reports in flight` warning and an `execution.unreported_claim_requeued`
  audit event. Both this path and the stale-claim reaper now write a `warn`
  line into the execution's own log naming the runner and time of the lost
  claim, which the second claim used to overwrite without a trace. The
  requeues count towards
  `croniq_watchdog_requeued_total{reason="stale_claim"}` (#817).

- **Runner SDKs run work delivered on an at-capacity poll instead of
  dropping it ([#817](https://github.com/nuetzliches/croniq/issues/817)).**
  A runner at `max_inflight` still polls so cancels can reach it (#176), and
  every SDK skipped `response.work` on such a poll, assuming it was empty.
  The .NET, Go and Java SDKs made that assumption false themselves: they
  decided "at capacity" from the in-flight count but sent a separately read
  in-flight id list, so a handler finishing in between made the request
  report a free slot. The server then claimed an execution, the runner threw
  it away without a log line, and the execution stayed `claimed` until its
  timeout plus grace — for a `singleton` job, blocking every later run. All
  six SDKs now take one in-flight snapshot for both the request and the
  capacity decision, and dispatch every assignment the server returns before
  applying the capacity back-off. Go SDK: fixed in `sdks/go`. Rust SDK
  (`croniq-runner-sdk`): it already used one snapshot, but dropped work the
  same way; covered by a new integration test, since Rust has no runner-case
  binding. .NET, Java, Python and TypeScript changes are in their
  changelogs. New conformance case 21 delivers work on an at-capacity poll
  and requires it to be acked.

- **Six log and validation messages no longer contain a run of spaces.** A
  string continuation had lost its backslash, so `concurrency_group` without
  a name, the `runner_identity_binding is off` warning, the shell runner's
  unparseable-timeout warning and three more messages carried the next
  line's indentation in the middle of the text.

## [0.44.0] - 2026-10-01

### Added

- **A run's logs can be copied.** The Logs panel in the run detail has a copy
  button that puts every event on the clipboard, one `HH:MM:SS LEVEL message`
  line each: the same clock time (UTC) the panel shows, so what is pasted
  reads as what was on screen.
- **A live timeline on the dashboard.** One lane per job, runs sliding right
  to left past a fixed "now" line: the wait from fire to claim as a thin bar,
  the run as a thick one, coloured by outcome, each a link to the run. The
  window is 5 s, 10 s, 30 s, 1 min or 5 min, remembered per browser; the
  strip right of "now" shows next fires approaching. Lanes are ordered by next
  fire, soonest first, and a job filter narrows them. Reduced motion steps
  once a second instead of sliding.
- **`GET /v1/executions/stream`** (scope `executions:read`), a server-sent
  events feed of the runs in the last five and a half minutes plus everything
  queued or running. Each `executions` frame is the whole window with the
  server's `now`, sent only when it changed (checked every 250 ms) and at
  least every 5 s.

### Changed

- **The dashboard's "Next hour" rail is folded into the live timeline.** Each
  job's next fire is on its lane label, an overdue job shows there in red,
  and the hour's forecast histogram sits in the card's header. The timeline
  spans the full width.

- **CodeQL analyses only the languages a change touches.** GitHub's default
  setup ran all seven languages on every PR and again on every push to main,
  which is about 8 minutes and 7 runner slots each time. Nearly all of that
  was the Rust job, and so far every finding has come from Rust. The new
  `codeql.yml` checks which paths changed and builds its matrix from that. A
  docs-only PR runs no analysis, and a Python SDK PR analyses only Python.
  The weekly scheduled run, a manual dispatch, or an edit to the workflow
  itself analyses everything. Analysis categories stay `/language:<id>`, so
  existing alerts and dismissals carry over.

## [0.43.0] - 2026-10-01

### Added

- **The Runs screen can filter on several states at once.** The state menu is
  now multi-select, and `GET /v1/executions` accepts a comma-separated list
  (`?state=queued,claimed`). Every entry is validated, so one unknown state
  still answers 400 (#789); case and blank entries are forgiven. A single
  value behaves as before, so existing links keep working.
  `ExecutionFilter.state` became `ExecutionFilter.states`.
- **Conformance case 20: a hung ack is given up and leaves the in-flight set
  ([#795](https://github.com/nuetzliches/croniq/issues/795)).** The first ack
  is held for 5 s against a 300 ms runner request timeout, and the case
  requires a later poll that reports an empty `inflight`. Two additions make
  that expressible:
  - `runner_config.request_timeout_ms`, mapped by every runner binding.
  - `body_filter` on an HTTP expectation: a subset match that selects which
    requests the count bounds apply to.

  Mock delays now abort when the client hangs up (Go, TypeScript). The .NET
  mock records a held request before its response is written. The Go SDK
  gains `WithRequestTimeout`. It replaces its hard-coded 10 s ack/event and
  5 s renew bounds, and the default is now 30 s, as in every other SDK. Java
  and Python changes are in their changelogs. Rust has no runner-case binding,
  so case 20 does not run there; the Rust SDK has been bounded since #792.
- **`when job_blocked` alerts on a fire that waits too long
  ([#796](https://github.com/nuetzliches/croniq/issues/796)).** A `singleton`
  (or `max_concurrent` / `concurrency_group`) job whose slot is held by a run
  that does not finish queued every later fire silently: the scheduler did
  enqueue them, so `job_missed_fire` stayed quiet, and in #792 five daily fires
  piled up for 5.4 days without a word. The new trigger fires once the job's
  oldest queued fire has waited longer than `expected_within` (measured from
  when it became due, so a retry in backoff does not count), once per stuck
  execution and again every `throttle` while it stays stuck. The message names
  the claim holding the slot and how many fires are queued, or says that no
  execution of the job is running (no eligible runner, or a shared group slot).
  `CRONIQ_REASON=job_blocked`; counted in
  `croniq_watchdog_blocked_alerts_total`. Stands down during maintenance like
  the other liveness triggers. Offered in the dashboard and the site generator.

### Fixed

- **A filter on Runs can be cleared on its own.** Once a state or time
  window was chosen on `/executions`, the only way back was "Clear", which
  also dropped every other filter. Both menus now have a clear button.
- **The console shows log times in your time zone.** `/console` printed the
  server's UTC timestamp sliced to `HH:mm:ss.SSS`, so it was the one screen
  not in the browser's zone and carried no zone label. Times now render in
  the browser's zone, the toolbar names that zone, and the hover title keeps
  the original UTC instant. Copy and NDJSON download still carry the raw UTC
  timestamp.
- **Rust runner SDK: an ack can no longer hang forever and keep its execution
  in flight ([#792](https://github.com/nuetzliches/croniq/issues/792)).**
  `croniq-runner-sdk` sent ack, renew, log events and job registration with no
  timeout. An ack stuck on a half-open connection kept the execution in the
  runner's in-flight set, so every poll renewed its lease. They are now bounded
  by `RunnerBuilder::request_timeout` / `CroniqClient::with_request_timeout`
  (default 30 s). The .NET and TypeScript SDKs had the same gap and get the same
  fix (see their changelogs). Go (10 s), Java (15 s) and Python (40 s read
  timeout) were already bounded.
- **An open dashboard tab picks up a server upgrade.** Restarting
  `croniq-server` on a new release reloaded nothing in a tab that was already
  open: navigation is client-side, so the operator kept working in the
  previous release's dashboard — with the previous version in the header —
  across any number of page changes and actions, until a manual reload.
  `/version` was fetched once per page load and never again. It is now polled
  every minute and on returning to the tab; when the answer differs from the
  one the page was loaded against (version, or build sha when both are
  stamped), the shell shows a "Croniq has been updated" banner with a reload
  button, and the next page change becomes a full load of its target. A route
  chunk the old bundle can no longer fetch reloads the same way instead of
  leaving the click without effect. Automatic reloads are refused within ten
  seconds of the last one, so a broken deploy cannot loop. The version-skew
  warning stays silent in this case — it is for pairs pinned apart by hand,
  not for a page that is merely old.
- **`timeout 4 hours` meant four seconds
  ([#792](https://github.com/nuetzliches/croniq/issues/792)).** Duration
  directives read only their first word, so the verbose form the schedule
  grammar invites (`every 15 minutes`) compiled `timeout 4 hours` to `"4"` —
  bare seconds. The runner's deadline, the retries and the stale-claim
  reaper's threshold (`threshold_secs=124` = 4 s + 120 s grace) all inherited
  it. The verbose form (`<n> milliseconds|seconds|minutes|hours|days`,
  singular or plural) now compiles to the compact one (`4h`) for `timeout`,
  `queue_ttl`, `retry` delays, alert `throttle` / `expected_within`,
  `dead_letter` `retention` / `replay_max_age`, `lease_ttl`,
  `trigger_dedup_window` and `execution_retention`.
  **Behaviour change:** a job or `defaults` `timeout` / `queue_ttl` that does
  not read as a duration (`timeout 5min`, `timeout 4 hours please`) is now a
  validation error, so the server refuses to boot or reload with it instead
  of running the job under a timeout nobody wrote. `croniq validate` shows
  the offending line.
- **A runner that keeps reporting a claim in flight no longer shields it
  forever ([#792](https://github.com/nuetzliches/croniq/issues/792)).** Every
  poll that lists an execution in `inflight` renews its lease, and a fresh
  lease exempted the claim from the stale-claim reaper with no upper bound. A
  runner whose ack hung on a half-open connection kept the id in its inflight
  set, so a `singleton` job stalled for days and was released only when a
  restart emptied the in-memory lease map. A renewal now buys at most one
  more `timeout + grace`: past `2 × (timeout + grace)` the claim is reaped
  with a `runner still reports the execution in flight` warning.

## [0.42.1] - 2026-10-01

### Fixed

- **`GET /v1/executions` rejects an unknown `state` instead of ignoring it
  ([#789](https://github.com/nuetzliches/croniq/issues/789)).** A value
  outside `queued|claimed|completed|failed|dead|cancelled` used to drop the
  filter, so `?state=running` (the dashboard's word for `claimed`) or a typo
  answered with every execution — a plausible-looking list of the opposite of
  what was asked. It is now a `400` with `"error": "invalid_state"` and a
  message naming the accepted values, matching `GET /v1/alerts/deliveries`.
  Matching is case-insensitive (`CLAIMED` works) and an empty `state=` is no
  filter. The MCP `list_executions` tool returns an invalid-params error the
  same way. `since`/`until`/`until_id`/`limit` keep their leniency.

## [0.42.0] - 2026-09-28

### Added

- **Maintenance mode is visible to health checks and alerting
  ([#786](https://github.com/nuetzliches/croniq/issues/786)).** A deploy that
  fails closed leaves maintenance on, and until now nothing said so except a
  side effect. Now:
  - `GET /health` carries `"maintenance": { "active", "since" }` next to
    `status`, which stays `ok` — an image healthcheck must not restart a server
    for being frozen on purpose. The operator note is not exposed there.
    `croniq status` prints it.
  - A new alert trigger, `when maintenance_active` with `expected_within`,
    fires once maintenance has been on longer than that; with `throttle` it
    repeats every window while it lasts. Webhooks get
    `"event": "maintenance_active"`, shell channels
    `CRONIQ_REASON=maintenance_active`.
  - `GET /v1/maintenance` returns `active_since`. A `PUT` that keeps
    maintenance on carries it over, so rewording the note does not restart
    the clock. Stored in migration `030_maintenance_active_since`.
  - Scheduled fires skipped during maintenance are logged once per tick at
    `INFO` and counted in `croniq_maintenance_skipped_fires_total{job_key}`.

### Changed

- **`job_missed_fire` and `job_sla_missed` stand down while maintenance is
  active ([#786](https://github.com/nuetzliches/croniq/issues/786)).** A
  window longer than a rule's `expected_within` used to report a missed fire
  for every active job. SLA breaches are deferred, not dropped: a run still
  past its SLA alerts once maintenance clears. If you relied on those false
  alarms to notice maintenance left on, add a `maintenance_active` rule.

### Fixed

- **A fire skipped for maintenance is now persisted
  ([#786](https://github.com/nuetzliches/croniq/issues/786)).** Only the
  in-memory schedule advanced; the stored `next_fire_at` kept the skipped
  fire. That made it look overdue to the watchdog and the
  `croniq_job_overdue` gauge, and a restart during maintenance rebuilt the
  trigger from it and caught up a fire the running process had already
  skipped. A skipped fire also no longer counts toward `fire_count` or sets
  `last_fired_at`.
- **The Croniqfile generator's alert rules are complete.** It offered
  `job_sla_missed` and `job_missed_fire` but no field for `expected_within`,
  which both require, so the rules it wrote were dropped at compile. It now
  asks for the duration, and offers `maintenance_active`.
- The alert-delivery list no longer renders an empty job link for a delivery
  without a job.

## [0.41.0] - 2026-09-23

### Added

- **The dashboard shows how much work is running.** A *Running* tile sits next
  to *Queue depth*, reads against the slots the online runners offer ("3 of 8
  slots"), and links to the claimed-filtered run list. The number comes from a
  new `running` field on `GET /health` — also printed by `croniq status` and
  exported as the `croniq_executions_inflight` gauge. It is the in-flight
  count runners report on each poll, not a store query, so `/health` stays
  cheap for liveness probes; it can lag a poll interval and includes
  ephemeral runs, which have no execution row.

### Changed

- **The dashboard shows an executing run as `running`, not `claimed`.** A
  runner claims a run and starts it in the same step — the claim sets
  `started_at` — so `claimed` was never a stage before running, only the
  store's name for it. The pill and the state filter on Runs now say
  `running`. The API, the `?state=claimed` filter value and existing links are
  unchanged.

## [0.40.0] - 2026-09-18

### Security

- **rmcp updated past the cross-origin header leak
  ([#758](https://github.com/nuetzliches/croniq/pull/758),
  [#773](https://github.com/nuetzliches/croniq/pull/773)).** rmcp forwarded
  custom HTTP headers to the target of a cross-origin redirect, so a redirect
  to a host the caller never addressed could be handed the `Authorization`
  header meant for the original one. `crates/croniq-mcp` enables
  `transport-streamable-http-server`, so this was not theoretical for this
  build.

  1.5.0 to 2.1.0, in two steps. The bump Dependabot raised stopped at 2.0.0
  because 2.1.0 did not exist yet when it opened, and the `~2.0` requirement
  would have pinned below the fix in any case — a tilde on a minor allows
  patch releases only. 2.0.0 also carries fixes for an OAuth resource-spoofing
  path and a streamable-HTTP session leak.

  The 2.0 major realigns rmcp's model types with the MCP 2025-11-25 spec.
  Croniq only uses the stable tool and handler API, so nothing in the server
  changed; protocol negotiation still answers older clients with the version
  they ask for.

- **OpenTelemetry Go SDK updated past the endpoint-URL leak
  ([#770](https://github.com/nuetzliches/croniq/pull/770)).** Exporter config
  logging could write endpoint URLs, credentials included, into info-level
  logs. 1.43.0 to 1.45.0, affecting the optional `sdks/go/otel` tracing module
  only — the core Go SDK is stdlib-only and pulls in nothing.

### Fixed

- **The MCP `job_trigger` tool honours `coalesce`**
  ([#769](https://github.com/nuetzliches/croniq/issues/769)). It has its own
  enqueue path, so the fold that landed with
  [#759](https://github.com/nuetzliches/croniq/issues/759) passed it by: an
  agent firing a job in a loop still queued one run per call, on a job whose
  configuration says otherwise.

  Worse than merely missing the feature. The tool stamped the job's compiled
  metadata onto every item it created, `__coalesce` included, so its
  executions *were* fold targets for HTTP triggers while it never folded into
  anything itself. The two paths disagreed about the same directive, and a
  parameterised MCP fire could absorb an unrelated signal.

  Both now share the predicates that decide a fold
  (`job_declares_coalesce`, `metadata_is_foldable`, `is_bare_trigger_signal`
  in `croniq-config`), rather than carrying two copies of a rule that has to
  match. The payload invariant comes along: a `job_trigger` call carrying
  `metadata` — or overriding `require`, `prefer` or `timeout` — neither folds
  nor leaves a foldable item behind. The tool's prose answer says when a fold
  happened and names the execution that absorbed it.

### Added

- **The six runner SDKs surface the trigger `coalesced` flag**
  ([#762](https://github.com/nuetzliches/croniq/issues/762),
  [#763](https://github.com/nuetzliches/croniq/issues/763),
  [#764](https://github.com/nuetzliches/croniq/issues/764),
  [#765](https://github.com/nuetzliches/croniq/issues/765),
  [#766](https://github.com/nuetzliches/croniq/issues/766),
  [#767](https://github.com/nuetzliches/croniq/issues/767)). `coalesce`
  ([#759](https://github.com/nuetzliches/croniq/issues/759)) added the field to
  the `POST /v1/trigger` response; until now every client dropped it, so a
  producer could not tell a fold from an ordinary enqueue.

  Rust, TypeScript, Python, Go, Java and .NET now parse it next to
  `deduplicated`, with the same absent-means-false handling — a server
  predating the directive omits the key, and that must read as `false` rather
  than fail the parse.

  The shared trigger conformance suite gains the contract
  ([#768](https://github.com/nuetzliches/croniq/issues/768)): `coalesced` in
  the case schema, all six bindings assert it, and two new cases pin both
  shapes. The absent-field case is the one that matters — it is what a client
  shipped ahead of its server sees, and
  [#553](https://github.com/nuetzliches/croniq/issues/553) and
  [#554](https://github.com/nuetzliches/croniq/issues/554) both came out of a
  missing absent-field case.

- **`coalesce`: a burst of triggers on one job collapses into one run**
  ([#759](https://github.com/nuetzliches/croniq/issues/759)). A job on a
  schedule that consumers also fire out of band gets one queued execution per
  event, because `POST /v1/trigger` enqueues unconditionally and the
  concurrency guard only holds the items back at dispatch. Twenty producers
  signalling "there is work in the list" therefore queued twenty runs of a job
  whose second run has nothing left to do, and the eleventh was answered `429`.

  None of the existing knobs expressed the intent. `max_queue_depth 1`
  collapses by *rejecting*, keeps the oldest rather than the newest, and races.
  A coarse `idempotency_key` folds *backwards* — it matches executions created
  before the event, which therefore cannot contain it. `ephemeral` has real
  replace-latest semantics but only for scheduled fires, and forbids
  `singleton`.

  The new bare job directive folds a trigger into an execution of the same job
  that is already queued and not yet claimed. With one execution in flight, the
  first trigger enqueues one follow-up and the rest of the burst folds into
  that, so N events during a run yield exactly one more run. The fold is
  forward-only by construction rather than by rule: only queued items are
  candidates, and an item leaves the queue and has its claim persisted under
  the same lock the fold decides under.

  **A trigger carrying caller `metadata` is never folded**, even on a job that
  declares `coalesce`, and the execution it creates never absorbs a later
  signal either. A parameterised trigger names the item it is about, and
  folding two of them drops work that nothing afterwards can show. That is a
  property of the call, not something an operator can get wrong by setting a
  flag. Croniq holds `require`, `prefer` and `timeout` to the same rule: each
  says something specific about the run being asked for, and a fold would drop
  it silently.

  `coalesce` composes with `singleton` / `max_concurrent` and
  `concurrency_group` — it decides whether an item is *created*, they decide
  when it is *dispatched* — and does not exempt a job from `max_queue_depth`.
  Rejected on an `ephemeral` job for the reason
  [#302](https://github.com/nuetzliches/croniq/issues/302) gives for the
  concurrency guard. Scheduled fires keep today's behaviour, and a job that
  does not declare the directive is unchanged.

  `POST /v1/trigger` gains a `coalesced` flag in its response, kept distinct
  from `deduplicated`: both mean "no new execution", but only `deduplicated`
  can hand back a run that started before the event. Runner SDK parity for the
  field is tracked as a follow-up issue per language; a client that does not
  know it yet still sees the absorbing `execution_id` and a `200`.

- **The job-key box on Runs searches instead of demanding the exact key**
  ([#753](https://github.com/nuetzliches/croniq/issues/753)). It passed what
  was typed to `GET /v1/executions?job_key=`, which compares with `=`, so
  typing `storage` returned nothing and only `storage:copy` — spelled in full
  and in the right case — returned anything. On the one screen where the key is
  all there is to search by, you had to know the key already.

  `GET /v1/executions` takes a new `job_key_contains`: a case-insensitive
  substring of the job key, with wildcards in the needle escaped so `%` and `_`
  match themselves. `job_key` is unchanged and still exact, because
  `/executions?job_key=mail:send` is what a job's detail links to for "its
  runs" and a substring there would answer with `mail:send-retry`'s runs as
  well. The Runs screen types into the first (it travels as `?q=`, so a search
  still pastes into a ticket) and renders a deep-linked `job_key` as a
  read-only filter, the way it already renders `runner_id`.

  The MCP `list_executions` tool takes the same parameter
  ([#756](https://github.com/nuetzliches/croniq/issues/756)), so an agent asked
  about "the storage jobs" no longer has to know every key up front. No runner
  SDK is affected — none of the six exposes the execution list; it is a
  control-plane read, not part of the work protocol.

### Changed

- **`docs/operations.md` now covers event triggers next to a periodic job.**
  `singleton` reads like "do not fire again" and is in fact a dispatch gate:
  the scheduler keeps firing and keeps writing `queued` rows, and a trigger
  that arrives mid-run keeps its queue position and starts a round-trip after
  the run ends rather than being cancelled. The new section says so, gives the
  wait as a formula, and names the four ways the event run disappears anyway —
  a per-entity `idempotency_key` that folds into a run which started before
  the event, `max_queue_depth`, `ephemeral`, and a `queue_ttl` shorter than
  the backlog.

  It also answers the burst case — many producers, one work list — where
  `max_queue_depth 1`, a coarse `idempotency_key` and a consumer-side debounce
  each collapse the wrong thing, and triggering on the work list's `0 → 1`
  transition inside the event's own transaction is what survives distribution.
  Server-side collapsing is proposed in
  [#759](https://github.com/nuetzliches/croniq/issues/759). Nothing about how
  Croniq behaves changes.

### Fixed

- **A job the Croniqfile disables was reported as active and permanently
  overdue** ([#752](https://github.com/nuetzliches/croniq/issues/752)). The
  `job_states` row is written when a job *fires*, so a job that ran on a real
  schedule and was then changed to `disabled` kept the row its last fire wrote:
  status `active`, `next_fire_at` at the fire that never came. That instant
  only ever recedes further into the past, which is exactly what a stalled
  scheduler looks like — so the dashboard badged the job `overdue` under a
  green `active` pill, `/metrics` reported `croniq_job_overdue 1` for it
  forever, and a `job_missed_fire` rule paged about a job that was switched off
  on purpose.

  A `disabled` schedule has no fires, so it can have no missed ones:
  `Trigger::carry_over_pending_fire` now drops the pending fire it inherited
  instead of adopting it, boot writes the corrected row back (`disabled`, no
  next fire) — the only chance a job that never fires again gets to correct
  itself — and the four readers of those rows (`GET /v1/jobs/states`,
  `/metrics`, the watchdog's missed-fire sweep and the MCP `list_jobs` tool)
  project the running configuration over the stored row, so a hot reload takes
  effect without waiting for a restart. The row now reads `disabled` / `—`.
  `croniq_job_last_fire_timestamp` still reports: that fire did happen.

## [0.39.1] - 2026-09-15

### Changed

- **Four standing constraints are now ADRs
  ([`docs/adr/`](docs/adr/README.md)).** Each was documented only as behaviour
  — in `operations.md` as the state of things, or in the README as a feature
  description — with the alternatives that lost left out, which is what an ADR
  is for. Nothing about how Croniq behaves changes.

  [0006](docs/adr/0006-croniqfile-owns-what-it-declares.md): the Croniqfile
  owns what it declares, and the API adopts rather than edits.
  [0007](docs/adr/0007-calendars-carry-their-own-timezone.md): every timezone
  is declared, never inherited from the host or from the job consulting a
  calendar.
  [0008](docs/adr/0008-runner-identity-binds-first-writer-wins.md): a
  `runner_id` belongs to the credential that first used it.
  [0009](docs/adr/0009-one-wire-level-conformance-suite-for-every-sdk.md): one
  wire-level conformance suite defines runner SDK behaviour for all six
  languages.

### Fixed

- **`docs/operations.md` described the opposite symptom for a fenced-out
  runner.** It said runner SDKs treat a `403` from a work endpoint as transient
  and keep retrying, so such a runner "shows up as one that never receives work
  rather than one that exits" — the behaviour before
  [#437](https://github.com/nuetzliches/croniq/issues/437), and precisely the
  diagnostic trap that issue closed. A `403` has been fatal on the first
  occurrence since, pinned for every SDK by conformance case
  `15-poll-403-ownership-fatal`. An operator following the old paragraph would
  have gone looking for an idle runner that had in fact already exited.

- **Four things the dashboard showed but would not let you read or follow
  ([#747](https://github.com/nuetzliches/croniq/issues/747)).** Found together
  in one pass over the job and run screens, and fixed together because they are
  the same mistake in four places — a detail pane that shows a value without
  letting you use it.

  *Long fields are cut off.* Description, Tags and the dead-letter Operator
  hint were truncated to one line in a job's detail, with the rest behind a
  hover tooltip — invisible until hovered, unreachable on a touch screen, and
  worst on the one field written to be read under pressure: an operator hint
  cut at "Sampler defekt (nicht: schlechter Messwert). Pruefen: …" is
  withholding the instruction it exists to give. Those three now wrap. Dates,
  durations and counts still truncate, because there is nothing there to cut.

  *A healthy runner looked disabled.* `StatusPill` maps a state to a colour,
  and the runner states — `online`, `stale` — were missing from the mapping. A
  state it does not name falls through to neutral, so the fleet list rendered
  `online` in the same grey as a disabled job while the dashboard tile two
  clicks away called the same runner green. `online` is green and `stale` is
  amber; `dead` already landed on the error colouring and still does.

  *Names that look like links now are links.* The "what fires next" rail on the
  dashboard drew each job key in the accent colour and did nothing when
  clicked; it links to the job.

  *The run detail links its job and its runner.* Both were dead text you had to
  select and retype into a filter. The job goes to its detail page; the runner
  goes to `/executions?runner_id=…`, which is where a runner name links from
  everywhere else in the dashboard — there is no runner detail page, and the
  fleet row uses the same target.

- **The dashboard fetched its icons from a third-party CDN
  ([#745](https://github.com/nuetzliches/croniq/issues/745)).** Nuxt UI renders
  icons through Iconify, whose default resolution path is a runtime HTTP
  request to `api.iconify.design` for any icon not bundled at build time. Nuxt
  UI bundles the icons named in its own app config; the ~70 `i-lucide-*` names
  the dashboard writes itself were not among them — the sidebar's above all,
  which live in a `.ts` file the icon scanner does not read by default.

  On a deployment served by `croniq-server` the server's own
  `connect-src 'self'` blocked every one of those requests, so the icons did
  not render and the console filled with CSP violations. The hardening was
  right; the dashboard was wrong. Where that header does not apply — a proxy
  that strips it, a `--ui-dir` served by someone else's web server — the
  requests succeeded instead, and each page view told a third party that the
  deployment exists and when it is used. On an air-gapped host they did
  neither: they hung on DNS.

  Icons are now resolved at build time and shipped in the bundle, and
  `@iconify/vue` is aliased to its `offline` build, which contains no API
  client at all — so this is not a setting that can be lost again. The standing
  constraint behind it is recorded as
  [ADR-0005](docs/adr/0005-no-third-party-runtime-sources.md): the dashboard
  loads nothing from a third-party origin.

  Two checks keep it that way. `npm run check:sources` greps the built output
  for absolute URLs and for icons the source names but the bundle lacks, and
  runs in CI; the e2e suite walks the signed-in dashboard and fails on any
  request that leaves the origin — which is what catches a URL assembled at
  runtime, the shape this bug actually had.

  Adding a new icon now means adding a name the build can see. One written as
  `` `i-lucide-${kind}` `` resolves to nothing, and `check:sources` says so.

## [0.39.0] - 2026-09-15

### Added

- **The dashboard warns when it and the server were not released together
  ([#604](https://github.com/nuetzliches/croniq/issues/604)).** The combined
  image cannot have version skew — one digest, both halves. The split images
  from [#587](https://github.com/nuetzliches/croniq/issues/587) /
  [#598](https://github.com/nuetzliches/croniq/issues/598) can: pinning
  `croniq-ui:0.39.0` against `croniq-server:0.38.0` gives a dashboard calling
  endpoints its server may not have, and the symptom is a scattering of 404s
  on individual screens rather than anything naming the cause. The tag rule was
  documented but unenforced.

  Each released bundle is now stamped with its version at build time and
  compares that against `GET /version` on load. A mismatch raises a dismissible
  banner naming both versions, plus a line on the sign-in page — in case the
  mismatch is what is stopping you signing in.

  A warning, not a refusal: a mismatched pair is usually still mostly
  functional, and locking an operator out of their own dashboard over a version
  string is worse than the skew. Dismissal is remembered for *that pair only*,
  so changing either half into a different mismatch brings it back.

  It stays quiet when either side is unknown — a dashboard built from source,
  or a server too old to serve `/version` — because a warning that fires on
  every development reload is a warning nobody reads on the day it is real. And
  it compares exactly rather than by major or minor: the three images ship
  under one tag from one run, so any difference means they were pinned apart by
  hand.

- **Two more images: `croniq-server` and `croniq-ui`
  ([#587](https://github.com/nuetzliches/croniq/issues/587),
  [#598](https://github.com/nuetzliches/croniq/issues/598)).** The same
  `Dockerfile` now has three targets, all published under the same tags by the
  same workflow run:

  | Image | Contains |
  |---|---|
  | `ghcr.io/nuetzliches/croniq` | server binaries **and** the dashboard — unchanged |
  | `ghcr.io/nuetzliches/croniq-server` | server binaries only, built with no Node stage at all |
  | `ghcr.io/nuetzliches/croniq-ui` | the dashboard behind nginx-unprivileged |

  This is additive. The combined image keeps its name, its contents and its
  `CMD`, and stays the supported default for quickstart, demo and single-host
  deployments; `--ui-dir` is untouched. The split is for deployments that
  already terminate at a reverse proxy.

  It is worth saying what this is *not* for, because both obvious motivations
  turn out to be wrong when measured. Not size: the dashboard is 0.37 MB of the
  published image's 55.92 MB, where the base image and its `apt` layer are
  31.2 MB. Not build time: the buildx cache keeps the `rust-builder` stage
  across runs, so a UI-only change already costs 72–99 s against 433 s for a
  change under `crates/`. What it *is* for is supply chain — `croniq-server` is
  built without the ui-builder and wasm-builder stages, so no npm tree and
  nothing from `ui/` appears in its provenance. ADR-0002 carried the build-time
  claim as a consequence and has been corrected with the measurements.

  The combined image is defined as `FROM server-runtime`, so it extends the
  server image rather than repeating it and the two cannot drift.

  **A reverse proxy is mandatory when running the split**, and not as a
  preference: the refresh token is a `SameSite=Strict` cookie that a browser
  will not send to a different origin, so a dashboard on its own hostname falls
  back to `localStorage` — the exposure removed in
  [#454](https://github.com/nuetzliches/croniq/issues/454). `croniq-ui`
  therefore proxies nothing itself; routing is the front proxy's job. See
  *Running the dashboard in its own container* in `docs/operations.md` for a
  worked Caddy + compose example.

  The dashboard container sends the same headers croniq-server does — identical
  CSP, `nosniff`, `DENY`, `no-referrer`, a year of `immutable` on `/assets/*`,
  `no-cache` on the document. A unit test asserts the CSP in
  `docker/ui/nginx.conf` has not drifted from
  `croniq_server::api::hardening::CONTENT_SECURITY_POLICY`, and a second one
  asserts the container never gains a `proxy_pass`.

  Deploy the three under one tag. There is no runtime guard against a mismatch
  yet; until there is, the tag is the contract, and the combined image — one
  digest for both halves — is the variant that cannot have the problem.

- **A time window on the run list, and paging past the 200-row cap
  ([#636](https://github.com/nuetzliches/croniq/issues/636)).**
  `GET /v1/executions` accepts `since` and `until` as RFC3339 instants.
  `ExecutionFilter` had carried both since it was written and the SQL applied
  them; the HTTP handler simply never read the query parameters, so the one
  entry point to the execution history could not express a time window at all.
  An unparseable value is ignored rather than rejected, the way this endpoint
  has always treated `state` and `limit`.

  `until` doubles as the paging cursor. The list is ordered by `created_at`
  descending and `until` bounds that same field inclusively, so keyset paging
  needs no store change: ask again with `until` set to the oldest row's
  `created_at`. The inclusive bound returns the cursor row again, which the
  client drops by id.

  Pass back the `created_at` the server gave you, verbatim. `created_at` is an
  RFC3339 *string* in SQLite compared lexicographically, so a cursor truncated
  to milliseconds — exactly what `Date.toISOString()` produces — sorts *below* a
  row inside that millisecond and drops it silently. The rule is stated in the
  handler, the client type and the OpenAPI description.

  The dashboard's Runs screen carries the window in the URL as a length rather
  than two instants (`window=1h`), so a shared link means "the last hour"
  whenever it is opened rather than freezing a window around when it was copied.

- **A command palette whose shortcuts are real
  ([#633](https://github.com/nuetzliches/croniq/issues/633)).** Jump to any job,
  runner, calendar or alert rule from one search field, opened from the header
  or by keyboard. The React dashboard printed chords beside every entry — `G D`,
  `G J`, `G E` — and implemented none of them; pressing `g` then `d` did nothing
  on any screen. Here the chords work, which is why the palette prints them.

  A two-key chord needs three things, each checked: it never takes a key from a
  field someone is typing in, it expires after 1.2 s so a forgotten `g` cannot
  turn an unrelated keystroke into a navigation minutes later, and its armed
  state is visible — otherwise it is invisible state and you cannot tell a dead
  feature from a missed keypress. The palette is mounted once in the shell, so
  two instances can no longer be open with different search terms.

- **Discard dead letters in bulk
  ([#639](https://github.com/nuetzliches/croniq/issues/639)).** The dashboard
  now uses `POST /v1/dead-letters/bulk-delete`, which the server has had all
  along: an explicit `ids` list, or `all: true` optionally scoped to one
  `job_key`.

  Two paths, because they are different intents: tick rows and discard the
  selection, or sweep the queue. The destructive control only appears once
  something is picked — a delete button parked permanently beside a work queue
  is one people stop reading. The selection is held by id rather than index, so
  rows that disappear in the meantime (replayed elsewhere, swept by retention)
  drop out of it and a later bulk action cannot name ids the server no longer
  has. What gets reported is the count the server returns, because a bulk delete
  that says "done" is indistinguishable from one that matched nothing.

### Changed

- **Typing in a filter no longer scans 200 rows per keystroke
  ([#730](https://github.com/nuetzliches/croniq/issues/730)).** The text
  filters on Runs, Audit and Alert deliveries fed straight into their query
  keys, so every character was a new cache entry and a new `limit=200`
  request. An eight-character job key was eight requests, seven of them
  answered and discarded, each one a 200-row scan on the server.

  The query now trails the box by 250ms. The input stays immediate and the URL
  is still written on every keystroke — filter state lives in the URL here, a
  pasted link is the point, and `router.replace` does not grow the back button.

  Clearing takes effect at once, with no wait: emptying the box is deliberate
  and its result is obvious, so a quarter second of the narrower list still on
  screen would read as a control that did not work. A filter that arrives in
  the URL is likewise applied to the first request rather than a beat later.

  Menus and links are unaffected — state, time window, target type and the
  runner and entity filters that arrive from a link are a single decisive
  change each, not a sequence of prefixes.

- **One schedule edit no longer compiles every calendar twice
  ([#731](https://github.com/nuetzliches/croniq/issues/731)).** Both
  `POST` and `PUT /v1/schedules` compiled the effective calendar set to
  validate the request's reference, and then the scheduler sync compiled it
  again to rebuild the trigger. Compiling lists every stored calendar and
  parses every rule in it, so on an installation with a few dozen calendars
  that was two full passes where one would do.

  The bigger one was calendars: editing a calendar rebuilds every API-managed
  trigger that references it, and each rebuild compiled the whole set again. A
  calendar referenced by twenty jobs meant twenty full compilations. It is now
  compiled once per propagation, and lazily, so a calendar nothing references
  still costs nothing.

  A caller that already holds a compiled set passes it in. Opt-in per call
  site rather than a cache, because a passed set is a snapshot and is only
  correct where the calendars cannot have changed in between.

- **One reading of a refusal, instead of fourteen
  ([#729](https://github.com/nuetzliches/croniq/issues/729)).** Nine dashboard
  components each carried their own copy of the block that decides what an
  operator is told when the server says no. `useActionError` was extracted for
  four screens that had no such handling at all, and deliberately left the
  existing copies alone so that fix would not arrive as a fifteen-file diff.
  This is that follow-up.

  Every copy chained `??`, which does not fall through an empty string — so a
  refusal whose body carried a blank `message` rendered an *empty* alert rather
  than falling back to the status line or to "The server refused that." Visibly
  broken rather than merely unhelpful, in fourteen places, and fixed in one.

  Components that only run a mutation now use the composable directly. The ones
  that also produce a value — a minted token, an issued invitation, a closed
  dialog — keep their own `try` and share just the reading, via a new
  `describeRefusal(caught, fallback?)`.

  Four sites keep their own handling on purpose: the invitation and
  password-reset screens map HTTP statuses to their own wording, because an
  unauthenticated caller gets terse codes and the bespoke text is the point;
  the reload control reads a typed `ReloadFailure` with a line and column; and
  the dead-letter replay reads the `stale_replay` marker that turns a refusal
  into a force button.

- **The runtime image is Alpine with statically linked binaries, and half the
  size ([#599](https://github.com/nuetzliches/croniq/issues/599)).** The
  published combined image goes from **57.83 MB to 29.40 MB compressed** — a
  49% cut, on top of the `ca-certificates` change below.

  The base was the weight: `debian:bookworm-slim` is 28.26 MB compressed
  against Alpine's 3.64 MB. The binaries are now built for
  `*-unknown-linux-musl` and are statically linked (static-pie, asserted at
  build time), which is what a base with no glibc requires — and nothing more:
  the musl binaries are 0.5% *larger* than the glibc ones, so the linker change
  buys nothing by itself.

  **The trust store is unchanged.** Alpine ships 119 roots to Debian's 150;
  37 certificates are in Debian and not Alpine, including DigiCert Global Root
  CA, Baltimore CyberTrust Root, GlobalSign Root CA and GTS Root R2 — most of
  what a managed Postgres chains to. Changing the base image is one decision
  and changing who the product trusts is another, so the Debian bundle is
  carried across and CI still asserts its hash.

  What an operator may notice:

  - **`/bin/sh` in the container is BusyBox ash, not dash**, and there is no
    bash. `croniq-shell-runner` has always invoked `sh` rather than bash, so
    job execution is unaffected; an interactive `docker exec` session is
    BusyBox.
  - **`gosu` is now `su-exec`** — same argv, 10 KB of C rather than 2 MB of Go.
    Only `docker-entrypoint.sh` calls it.
  - **The compose healthcheck changed** from `bash` + `/dev/tcp` (a bash
    builtin, absent on Alpine) to BusyBox `wget` against `127.0.0.1`. Pinning
    the address matters: the container maps both `127.0.0.1` and `::1` to
    `localhost`, wget tries `::1` first, and the server binds IPv4 — so the
    obvious spelling reported a healthy server as unreachable.

  Not taken: `scratch` and distroless reach ~19 MB but cannot run this image.
  A distroless container fails as UID 65532 against a volume it does not own —
  `Permission denied` on the JWT secret — because the entrypoint's root →
  chown → drop sequence is what makes an arbitrarily-owned mount work at all.
  That is a redesign of first-run initialisation, not a size tweak, and it
  would cost the shell that makes a self-hosted scheduler debuggable.

- **The image no longer installs `ca-certificates`, and is 3.04 MB smaller
  ([#599](https://github.com/nuetzliches/croniq/issues/599)).** Nothing in the
  image links OpenSSL — every TLS path is rustls — but `ca-certificates`
  Depends on `openssl`, which Depends on `libssl3`: 8.3 MB installed to deliver
  0.39 MB of PEM. The bundle now comes from a stage of its own instead, and the
  published image drops from 57.83 MB to 54.79 MB compressed.

  The trust store itself is unchanged, and that is asserted rather than assumed:
  the shipped file is byte-identical (same SHA-256) to a freshly apt-installed
  Debian bookworm bundle, and CI checks it on every push to main before
  anything is published. The obvious shortcut — copying the bundle out of the
  Rust builder stage, which already has one — would have swapped 150 roots for
  142, losing 21 and gaining 13, because that image carries whatever was
  current when it was built.

  What is gone is `update-ca-certificates`. To trust a private CA, use
  `CRONIQ_PG_ROOT_CERT` (the supported route, and the only consumer of the
  platform store is the Postgres TLS path), `SSL_CERT_FILE`, or mount your own
  bundle over `/etc/ssl/certs/ca-certificates.crt`. See *PostgreSQL TLS* in
  `docs/operations.md`. Outbound HTTPS for OIDC and SMTP carries the Mozilla
  roots compiled in and is unaffected.

- **The dashboard is the Vue one; the React tree is gone
  ([ADR-0004](docs/adr/0004-vue-rebuild-for-the-dashboard.md)).** The rebuild
  started in [#589](https://github.com/nuetzliches/croniq/issues/589) has taken
  over. The React tree is deleted — 118 files — and the rebuild, which grew up
  beside it in `ui-vue/`, has moved into `ui/`. There is one dashboard and the
  directory holding it no longer names a framework.

  Nothing about the deployment changes. `croniq-server --ui-dir` serves a
  static bundle and never knew what built it; the combined image, the
  `croniq-ui` image and the nginx config are all unchanged apart from the path
  they build from. Upgrading is a normal upgrade.

  What an operator may notice:

  - The **cross-origin dashboard build is gone with the tree that had it.**
    `VITE_API_URL` and its `VITE_ALLOW_LOCALSTORAGE_REFRESH` acknowledgement do
    not exist in the new one: it is same-origin only, which is the topology
    [ADR-0001](docs/adr/0001-same-origin-dashboard.md) has required since
    [#454](https://github.com/nuetzliches/croniq/issues/454). That ADR now
    holds by construction rather than by a build-time check. If you were
    building a cross-origin bundle with the acknowledgement flag, serve the
    dashboard from `croniq-server` or put the `croniq-ui` container behind the
    same hostname as the API instead.
  - **Every form control has an accessible name**, which was
    [#595](https://github.com/nuetzliches/croniq/issues/595): the old dashboard
    had 51 of 54 inputs with none at all, and its `UserMenu` was a `role="menu"`
    with no `menuitem` children. Fixing that in a tree due for deletion would
    have been discarded markup, so it became an acceptance criterion for the
    rebuild instead. `ui/scripts/accessible-names.mjs` checks it against
    Chromium's own accessibility tree rather than against the markup.
  - **Screens were re-cut, not ported.** Executions, the run detail and the log
    viewer are one *Runs* screen; the job detail went from six tabs to two;
    calendars, alerts and settings are screens rather than dialogs. The URL
    contracts are unchanged and asserted — `/executions` keeps its route and
    its query parameters, so bookmarks survive.

  For contributors: `npm` commands, the Playwright suite, the e2e stack and the
  tooling scripts all live under `ui/`, and `node scripts/dev-stack.mjs` starts
  one dev server instead of two. Port 4231 is free; the dashboard stays on
  4232. The `UI (build + typecheck)` CI job kept its name and swapped its
  contents, because renaming a required check blocks merges until branch
  protection catches up.

  One trap worth naming: `ui/` is the same path it always was, holding
  something else. Anything written before this release that points into `ui/`
  — an issue, a review, `docs/ui-architecture-decision.md` — means the React
  tree. Those documents were deliberately left alone; they are records of when
  that was true.

- **The dashboard is now served with cache headers and compression
  ([#582](https://github.com/nuetzliches/croniq/issues/582)).** `--ui-dir` was
  handed to a bare `ServeDir`, which sets no `Cache-Control` and compresses
  nothing. `ServeDir` does emit a `Last-Modified`, so browsers revalidated
  rather than re-downloaded — but that is still one conditional request per
  asset per page load, on a bundle that code-splits into a dozen chunks, and
  every one of them travelled uncompressed.

  Vite's output makes the split unambiguous. Everything under `assets/` carries
  a content hash in its filename, so a name cannot change meaning and now
  arrives with `public, max-age=31536000, immutable`. Everything else —
  `index.html` above all — is served `no-cache`, because a cached `index.html`
  names asset files from an older build and shows a blank page after an
  upgrade. That is why the two halves are separate stacks rather than one with
  an exception: a blanket `max-age` would trade a solved problem for a worse
  one.

  Compression is negotiated per request (gzip, brotli) and applied to the
  static services only. The API router is deliberately left out — compressing
  an SSE stream buffers it, and both the runners page and the console are SSE.

  No configuration: an existing `--ui-dir` deployment gets this on upgrade.
  Behind a reverse proxy the headers pass through unless the proxy is
  configured to set its own, in which case its values continue to apply.

### Fixed

- **Editing a schedule ran a different schedule
  ([#713](https://github.com/nuetzliches/croniq/issues/713)).** A job may hold
  more than one trigger — `trigger_definitions` has no `UNIQUE(job_key)` and
  `POST /v1/schedules` never refuses a second row — and the scheduler sync's
  fallback looks a job's triggers up by key and takes the oldest enabled one.
  So editing the newer of two schedules pushed the *older* one's expression:
  the API answered with the new schedule while the scheduler ran the old one,
  and the next edit flipped it back.

  This was fixed across the other writers in
  [#733](https://github.com/nuetzliches/croniq/pull/733), which converted the
  paths that write a specific row to name it. `PUT /v1/schedules/{id}` — the
  one endpoint whose example it was — was left calling the lookup. It now names
  the row it just wrote, with a test that fails without it.

- **A long-poll could be held open indefinitely, and runners logged a failure
  for it ([#648](https://github.com/nuetzliches/croniq/issues/648)).**
  `GET /v1/work/poll` waits up to 30 seconds for work. It woke on
  `work_notify`, which is a *broadcast* — every enqueue wakes every waiting
  poll, including the runners that will find nothing for them — and each of
  those wake-ups restarted the thirty seconds rather than resuming them.

  With two or more runners and a job firing regularly, a single poll could
  therefore be held well past the SDK's 35-second request timeout. The runner
  logged `poll failed — retrying`, waited five seconds and polled again.
  Nothing was ever lost, which is why it went unnoticed; what it cost was a
  warning that appears every minute or so and means nothing, on a server
  behaving perfectly.

  The wait now has one deadline for the whole call, so `LONG_POLL_TIMEOUT` is
  the maximum hold time it always read as.

- **Runner errors now name their cause.** `poll failed — retrying` reported
  only reqwest's top line — "error sending request for url (…)" — and dropped
  the source chain, so a connection refused, a reset, a closed connection and a
  timeout all looked identical. They were the difference between a network
  problem and the bug above, and the log could not tell them apart. The SDK
  renders the whole chain now (`croniq_runner_sdk::error_chain`).


- **`install.sh` no longer aborts at checksum verification on Alpine.** The
  verification step invoked `sha256sum --check`, and busybox's `sha256sum` — the
  one Alpine ships — rejects the GNU long option outright ("unrecognized
  option: check"). Under `set -e` that failed the install after the archive had
  already downloaded, so nothing was installed and the output was busybox's
  usage text rather than an explanation.

  Latent until now: before the musl artefacts arrived in
  [#577](https://github.com/nuetzliches/croniq/issues/577) the installer handed
  every Linux host the glibc archive, which cannot start on Alpine anyway, so
  no one got as far as the checksum. The short `-c` form is understood by
  busybox, GNU coreutils and `shasum -a 256` alike.

  `install.sh` is served from `main`, not from a release tag, so this fixes
  v0.38.0 installs as well.

- **A deleted job kept firing until the next reload
  ([#635](https://github.com/nuetzliches/croniq/issues/635),
  [#634](https://github.com/nuetzliches/croniq/issues/634)).**
  `DELETE /v1/jobs/{key}` cleared the definition, the trigger rows and the
  `job_states` row from the store, and left the job in the scheduler's in-memory
  trigger map. The scheduler went on firing it — every fire queuing an execution
  the watchdog then cancelled as stranded, a WARN pair per tick, for as long as
  the process lived. Measured before the fix: a job deleted at roughly 14:5x was
  queued again at 15:09:28, 15:14:29 and 15:19:30.

  The same map is the snapshot `state.triggers` exposes, so the drift reached
  the dashboard twice over. `GET /v1/dashboard/forecast` computes from it
  directly and counted the deleted job's fires; `GET /v1/jobs/states` *filters*
  against it to drop rows whose job the configuration no longer defines, so the
  filter dutifully kept reporting a deleted job as live.

  The mechanism already existed and was already used: `handle_unadopt` two
  functions below sends `SchedulerCommand::RemoveJob`, and so does every trigger
  mutation in `schedules.rs`. Deletion was the one path that did not. Measured
  after: the forecast reads 79 for the five demo jobs, 139 after adding a job
  that fires every minute, and 79 again the moment it is deleted.

- **A cold load no longer spends a guaranteed-useless refresh
  ([#630](https://github.com/nuetzliches/croniq/issues/630),
  [#621](https://github.com/nuetzliches/croniq/issues/621)).**
  `POST /v1/auth/refresh` answered 401 both when no credential was presented and
  when the one presented was stale, and a client has to treat those differently:
  a stale token may have been rotated away by a parallel tab, which is worth
  exactly one retry, while a missing one can never become present by asking
  again. The refresh cookie is `HttpOnly`, so the page cannot look for itself.
  Every first-ever visitor, and everyone whose seven-day refresh token had
  expired, paid a second round trip on the path they take exactly once.

  The status stays 401 — promoting the no-credential case to 400 would make a
  normal first page load read as a malformed request in every access log. What
  changes is that the body says which case it is: `{"error": "no_session"}` when
  nothing was presented, nothing when a credential was presented and rejected.
  Additive: a client that ignores the body sees the same 401 it always saw.

  The dashboard skips its retry on that marker only, and is deliberately
  tolerant — an older server answers with no body, a proxy may replace it, and
  anything unreadable is treated as "a credential was presented" so the retry
  survives. The cost of guessing wrong that way is one request; the other way it
  is a session that fails to come back.

- **Job edits reach the running scheduler, not just the store
  ([#653](https://github.com/nuetzliches/croniq/issues/653)).**
  [#635](https://github.com/nuetzliches/croniq/issues/635) fixed
  `DELETE /v1/jobs/{key}` by pushing one `RemoveJob` at the scheduler. Every
  other path that mutates a job had the same gap and kept it:

  | Path | Wrote | Scheduler heard |
  |---|---|---|
  | `PUT /v1/jobs/{key}` | `timeout`, `max_retries` | nothing |
  | `POST /v1/jobs/{key}/activate` \| `/deactivate` | `is_active` | nothing |
  | MCP `delete_job` | the deletion | nothing |
  | MCP `create_job`, `update_job`, `activate_job`, `deactivate_job` | the row | nothing |
  | MCP `create_schedule`, `update_schedule`, `delete_schedule` | the trigger | nothing |

  So a job deleted over `/mcp` reproduced #634 exactly — row gone, job still
  firing — and a timeout changed through the API went on running at the old
  one. `is_active` was worse than stale: nothing in the scheduler has ever read
  it, so `deactivate` returned `is_active: false` on a job that kept firing,
  and a restart did not help because the boot restore never loaded the job's
  own row.

  The command now comes from one place. `api::job_sync::sync_job` reads the
  job's rows back out of the store and derives the command from them, so a
  caller says "this job changed" rather than guessing which command its edit
  implies. Taking the job out of the scheduler *is* how `is_active: false` is
  implemented.

  The MCP tools reach it through a `JobSync` trait: `croniq-mcp` cannot name
  `SchedulerCommand` — it does not depend on `croniq-server` — so it reports
  what happened and the embedder decides what that means. The stdio binary
  passes no hook and behaves as before.

  Two things fixed on the way. The boot restore built every API-registered
  job's config with no `JobDefinition` at all, so `timeout`, `max_retries` and
  the dead-letter settings silently reverted to the system defaults on every
  restart; it now loads the row and skips jobs marked inactive. And the three
  MCP schedule tools no longer carry their "call `reload-config` to stop
  firing" caveat, because they no longer need it.

- **Execution paging can get past a tie group
  ([#654](https://github.com/nuetzliches/croniq/issues/654)).**
  `GET /v1/executions` takes a second cursor parameter, `until_id`, and orders
  by `(created_at, id)` rather than `created_at` alone.

  The scheduler stamps every execution queued in one tick with the same
  `created_at` — one `now` per tick — so rows sharing a timestamp are the
  normal case, not an edge. `until` on its own has to be an *inclusive* bound,
  because a strict one would drop the rest of a tie group straddling a page
  boundary. And an inclusive bound cannot get past a tie group larger than
  `limit`: page N+1 comes back identical to page N, the cursor never advances,
  and a client paging through history loops. 200 jobs due in the same tick was
  enough to reach it at the dashboard's page size.

  Send both halves and the bound is strict — everything below the last row
  seen, ties broken by `id` in the same direction as the sort. The ordering now
  has a tiebreaker too, so two calls can no longer disagree about which row is
  oldest.

  Additive: `until` alone keeps the inclusive window behaviour from
  [#636](https://github.com/nuetzliches/croniq/issues/636), so a client written
  before this parameter existed is unaffected. The dashboard's "Load older"
  sends both.

- **A missing asset is no longer cached for a year
  ([#655](https://github.com/nuetzliches/croniq/issues/655)).** Both asset
  servers attached `public, max-age=31536000, immutable` to every response of
  the hashed half, including the 404 for a file that is not there —
  `SetResponseHeaderLayer` cannot see a status, and nginx's `add_header …
  always` deliberately extends to error responses.

  A 404 carrying explicit freshness is cacheable (RFC 9111 §3). During a
  rolling upgrade a browser holding the new `index.html` can ask an old replica
  for a new chunk, and cache that miss for a year — a dashboard broken until
  the user clears site data. The split images from
  [#587](https://github.com/nuetzliches/croniq/issues/587) /
  [#598](https://github.com/nuetzliches/croniq/issues/598) are what make mixed
  versions reachable: `croniq-ui` and `croniq-server` roll independently.

  A served file still gets the year — 2xx, and 304, where the stored response
  is being confirmed. Anything else gets `no-store`, in both the Rust server
  and the nginx image, and a test asserts the two have not drifted the way the
  CSP one already does.

- **A dead refresh cookie no longer costs two round trips on every load
  ([#656](https://github.com/nuetzliches/croniq/issues/656)).**
  [#630](https://github.com/nuetzliches/croniq/issues/630) let a client skip
  its retry when no credential was presented at all. A credential that *was*
  presented and rejected still got a bare 401 — and a browser whose cookie died
  server-side (database reseeded, restored from a backup, sessions revoked)
  presents one on every visit, so it paid the rejected refresh plus the retry
  every time until someone logged in again.

  The two rejected cases are not the same thing, and the store can tell them
  apart because revoking a refresh token sets `revoked_at` and leaves the row:

  | Situation | `no_session` | Why |
  |---|---|---|
  | nothing presented | yes | there is no credential to retry with |
  | presented, no such row | yes | never issued here, or the database is gone |
  | presented, expired | yes | the deadline passed; asking again changes nothing |
  | presented, revoked | no | almost always a rotation, and the retry is what picks up the new cookie |

  So the client now retries exactly when a retry can succeed. The cross-tab
  race [#630](https://github.com/nuetzliches/croniq/issues/630) protects is
  untouched: a tab that lost a rotation still sees an unmarked 401.

  Clearing the cookie on rejection would have been the obvious fix and is the
  wrong one — a tab that lost a rotation race would receive the clear and wipe
  its sibling's fresh cookie.

- **A schedule's window can be edited, and its timezone and calendar can be
  cleared ([#657](https://github.com/nuetzliches/croniq/issues/657)).** Three
  layers had the same hole, which is why nobody noticed the first two:

  | Layer | What was wrong |
  |---|---|
  | `UpdateTriggerRequest` | no `window` field — serde dropped it silently |
  | `update_trigger` (both backends) | the `UPDATE` never named the `window` column |
  | the dashboard | sent `null` for an emptied field |

  A window could be set when a schedule was created and never changed again,
  and emptying the timezone or calendar box reported success while the old
  value stayed. `null` deserialises to `None`, which this API reads as "leave
  it alone"; an empty string is how it spells "clear it". The editor now sends
  the empty string, and `SchedulePatch` no longer admits `null` at all, so the
  next person cannot reintroduce it without changing the type.

  The `PUT /v1/schedules/{id}` schema in `openapi.yaml` listed three of its
  five fields and no clearing convention. It lists all five now, with the
  omitted / empty / `null` distinction spelled out.

  Editing a schedule also reset the job's `timeout` and `max_retries` to the
  system defaults in the running scheduler, the same
  `job_config_from_definition(…, None)` defect
  [#653](https://github.com/nuetzliches/croniq/issues/653) fixed elsewhere.
  This path now goes through `job_sync` with the rest.

- **The expiry boxes for tokens and invitations do something
  ([#658](https://github.com/nuetzliches/croniq/issues/658)).** The dashboard
  has always sent `expires_in_hours` when issuing a personal access token or an
  invitation, and the server has never had the field. serde dropped it without
  complaint, so:

  - every PAT minted from the "Expires in (hours)" box was created with
    `expires_at: None` — a **permanent credential** where the operator asked
    for a temporary one;
  - every invitation expired after exactly seven days, whatever "Valid for
    (hours)" said.

  Both endpoints accept `expires_in_hours` now. On `POST /v1/users/me/tokens`
  it sits beside the existing `expires_at`, and sending both is a 400 rather
  than a guess. On `POST /v1/invitations` it replaces the fixed seven-day
  constant, which stays the default when the field is omitted.

  Invitations get a 30-day ceiling, refused rather than clamped. An invitation
  token creates an account, so an unbounded lifetime is a live link sitting in
  an inbox forever — and clamping would report success for a deadline the
  server did not honour, which is the shape of the bug being fixed.

  Nothing changes for a caller that sends neither: a PAT still never expires
  and an invitation still lasts seven days. The dashboard needed no change at
  all beyond making its own hint text concrete — it was already sending the
  right field.

- **A mistyped password costs one lockout attempt again, not two
  ([#659](https://github.com/nuetzliches/croniq/issues/659)).** The React
  client exempted `/v1/auth/*` from its refresh-and-retry path, because a 401
  there is an *answer* rather than an expired access token. The Vue port lost
  the exemption, so a 401 from `POST /v1/auth/login` fired a refresh and then
  replayed the login.

  For an anonymous visitor that is one dead refresh per failed attempt. For a
  signed-in operator it is worse: they hold a valid refresh cookie, so the
  refresh succeeds and the replay lands, and the server counts the wrong
  password twice — lockout after three attempts instead of five. Reaching that
  state takes only a bookmark, since `/login` is a public route.

  The exemption is back, and `/login` now sends an already-authenticated
  visitor to the dashboard instead of showing them a form that has nothing to
  offer.

  `ui/app/api/client.test.ts` is the first unit test outside `app/lib/`. Three
  of its five cases fail with the exemption removed.

- **"Replay anyway" is back
  ([#660](https://github.com/nuetzliches/croniq/issues/660)).** The server
  refuses a replay whose logical fire time is older than the job's
  `dead_letter { replay_max_age … }`, and its 409 ends with "Pass force:true to
  replay anyway". The rebuilt dashboard sent no body at all, so the flag the
  message names was unreachable from the screen that showed the message — the
  only route past a refusal was curl. The React tree had offered the override;
  the port dropped it.

  A refusal carrying `stale_replay` now shows a second button that resends with
  `force: true`. Any other refusal is still just reported, because any other
  refusal is not a decision to override.

- **The dead-letter view counts the queue, not the page
  ([#661](https://github.com/nuetzliches/croniq/issues/661)).**
  `GET /v1/dead-letters` is paged — 50 by default — and the dashboard read the
  length of that page as the size of the queue. So a queue of 300 read as
  "50 pending", the sidebar badge saturated at 100, and the bulk-discard dialog
  said "All 50 of them go" while the request it was confirming cleared every
  row there was.

  `GET /v1/dead-letters/count` answers the actual number, optionally scoped to
  one `job_key`. The header now reads "300 pending, 50 shown" when those differ,
  and the discard-all dialog names the real figure and says plainly that it
  means the whole queue rather than what is on screen.

  `limit` was also missing from the list endpoint's OpenAPI parameters, which
  is part of why the paging was easy to miss.

- **The Runs window moves, and paging no longer stops the list
  ([#662](https://github.com/nuetzliches/croniq/issues/662)).** Two defects in
  the same screen, both of which made a live view quietly stop being one.

  "Last hour" was computed once. A Vue `computed` tracks its reactive
  dependencies, and the clock is not one of them — so the lower bound froze at
  the moment the tab was opened, every 5-second refetch re-sent it, and a
  dashboard left on a wall showed a window that grew all day. The filter now
  carries the window as a *length* and the request builder resolves it against
  the clock on each fetch.

  "Load older" moved the polled query's cursor backwards, so after one click no
  new run ever appeared again and a row sitting at `queued` never advanced to
  `succeeded`. The polled query now stays on the newest page; each click
  fetches one older page, once, and appends it. Older runs are overwhelmingly
  finished, so not polling them costs nothing — and anything still moving is in
  the live page, which overlaps and wins the de-duplication.

- **The job detail's DSL tab cannot show another job's text
  ([#663](https://github.com/nuetzliches/croniq/issues/663)).** The render is
  asynchronous — the formatter is the real one from `croniq-config`, compiled
  to wasm — and it awaited a different number of times depending on the job. A
  job with no trigger answers without reaching the formatter; a scheduled one
  awaits the schedule parse and the block format. So switching from a scheduled
  job to a trigger-less one let the second render finish first and the first
  overwrite it.

  The tab would then show job A's DSL under job B's header, which is text an
  operator copies into a Croniqfile. `CalendarRuleBuilder` had the right
  pattern all along; `JobDetail` now uses it, and the detail pane is also keyed
  by job so a different selection remounts rather than re-rendering in place.

- **Four destructive controls no longer fail in silence
  ([#664](https://github.com/nuetzliches/croniq/issues/664)).** Maintenance
  mode, removing a runner, discarding one dead letter and cancelling a run all
  called their mutation bare. There is no global error handling for mutations —
  no `MutationCache` `onError`, no `app.config.errorHandler` — so a rejection
  reached Vue's default handler and went to the console. To the person who
  pressed the button, a 403, a 409 or a 5xx looked exactly like
  success-but-slow: the popover stayed open with the old value, the row stayed
  put, nothing said why.

  Maintenance mode was the worst of them. Its popover closed either way, so an
  operator could believe they had stopped dispatch when they had not.

  All four now report what the server said, using the pattern the other fifteen
  screens already had — extracted into `useActionError` rather than copied a
  sixteenth time. The maintenance popover closes on success and stays open on
  failure, because closing it would throw away the message that just appeared.

  Writing a test for the extracted version turned up a defect all the existing
  copies share: `??` does not fall through an empty string, so a refusal
  carrying a blank message rendered an empty alert. The composable checks for
  blank rather than for nullish.

- **An invitation link no longer loses its token on a cold load
  ([#665](https://github.com/nuetzliches/croniq/issues/665)).** The reactive
  auth watch decides where it is by reading `router.currentRoute`, and until
  the first navigation finalises that is `START_LOCATION` — path `/`, no name,
  `meta` an empty object. So during a cold load it could not see that the page
  being navigated *to* was public.

  A bootstrap refresh answering `no_session` in that window redirected to
  `/login` and superseded the pending navigation. For
  `/invitations/accept?token=…` and `/password-reset/confirm?token=…` that
  takes the token with it: the invitee lands on a sign-in form with nothing to
  sign in with. The visitor has no session by definition in exactly those two
  cases, and the window opens whenever the refresh round trip beats the lazy
  chunk — so it is intermittent, which makes it a support ticket rather than a
  bug report.

  The watch is now installed after `router.isReady()`, and ignores a
  `START_LOCATION` it should no longer see. `beforeEach` always handled this
  window correctly, because it is handed the target route rather than having to
  ask for it.

- **Display preferences carried over from the React dashboard are read, not
  misread ([#666](https://github.com/nuetzliches/croniq/issues/666)).** Both
  dashboards were served from the same origin and so share a `localStorage`
  namespace, and the new store deliberately kept the old keys so that an
  operator's choices would survive the cutover. Keeping the keys was only half
  of it — the *values* have two shapes:

  | Preference | React tree wrote | This tree expected |
  |---|---|---|
  | theme | `auto` | `system` |
  | sidebar | `{"state":{"collapsed":true}}` (zustand) | `collapsed` |

  So a stored `auto` fell through an unchecked cast and reached the DOM as
  `data-theme="auto"`, which matches no stylesheet: every operator who had
  asked to follow their OS got a **light dashboard** on the morning of the
  upgrade. And a collapsed sidebar sprang open, which is the exact thing the
  code comment said the keys were being kept for.

  Both shapes are read now, anything unrecognised falls back to the default
  rather than reaching the DOM, and the recognised value is written back in the
  current format so a browser stops carrying the old one.

- **Four destructive controls now ask first
  ([#667](https://github.com/nuetzliches/croniq/issues/667)).** Removing a
  user, deleting an API client, removing a runner and deleting a schedule all
  fired straight from a click. Deleting an API client revokes every token
  minted under it; removing a runner leaves its in-flight work claimed until
  the lease expires. Both happened on one mis-click, with no undo and nothing
  asked. The React dashboard confirmed the runner case and the port dropped it.

  Each dialog names the consequence in concrete terms — which person, which
  client, what happens to work already running — rather than asking a generic
  "are you sure". A confirmation that says "this user" is one people click
  through without reading.

  The modal itself is now a component. Three screens had it copy-pasted, and
  going from three copies to seven was not the direction to take it. ADR-0004
  lists the React "hook returns JSX" confirm pattern among the things worth
  leaving behind; this is the replacement that implies.

  A test reads the templates and fails if a destructive mutation is ever wired
  to a click again, or if a screen holding a delete hook has no confirmation
  in it. Cruder than a component test, and it catches the thing that actually
  went wrong — including in components nobody has written yet.

- **One job's change history is reachable again
  ([#668](https://github.com/nuetzliches/croniq/issues/668)).** The screen
  inventory dropped the per-job Audit tab in favour of "a link into the audit
  list, filtered by entity". Neither half was built: the audit screen read
  three filters out of the URL and `target_id` was not among them, and nothing
  linked to it.

  So "who changed this job's timeout, and when" was one click in the React
  dashboard and unreachable in this one — even though `GET /v1/audit` has taken
  the parameter since it was written, and the OpenAPI spec documents it.

  Job detail and calendar detail each carry a **History** button now, and the
  audit screen reads the entity from the URL. Because that filter arrives by
  link rather than from a control on screen, it shows as a removable chip: an
  invisible filter and an empty log look identical otherwise.

- **Bookmarks from the React dashboard still work
  ([#669](https://github.com/nuetzliches/croniq/issues/669)).**
  `/runners/:runnerId` and `/dead-letters/:id` were real pages until v0.38.0,
  and the app emitted links to them from its entity links and its dashboard —
  so they are in bookmarks, in alert bodies and in chat history. They landed on
  the not-found page, which reads as "that runner is gone" rather than "that
  page moved".

  The dead-letter one keeps the row: it redirects to the queue with
  `?selected=`, which the view now reads, so the link still opens the thing it
  named. The runner one drops its id, because runner detail was deliberately
  folded into the list and there is nothing left to select — arriving at the
  fleet beats arriving at a 404.

- **The scaffold verification page is gone
  ([#672](https://github.com/nuetzliches/croniq/issues/672)).** It was routed
  at `/scaffold` inside the authenticated shell, in production builds, and its
  own doc comment said it would be deleted when the shell landed. The shell
  landed several releases ago.

- **Three screens stop asking for things nobody is looking at
  ([#670](https://github.com/nuetzliches/croniq/issues/670)).**

  The **command palette** is mounted in the shell for the whole session and
  opened rarely. Its own comment claimed the four lists behind it were fetched
  only once it had been opened; they were fetched on load, and `/v1/runners`
  was re-polled every ten seconds, for an operator who might never press the
  key. The lists are now gated on the palette having been opened — latched, so
  closing it does not throw them away and re-fetch on the next press.

  **Execution logs** were polled every five seconds regardless of the run's
  state. Nothing more is written to the log of a completed, failed, dead or
  cancelled run, and the detail rail sits open on exactly those while someone
  reads the output. The interval now stops for a finished run, and keeps going
  when the state is unknown — the safe direction to be wrong in.

  **Job detail** fetched this job's triggers from the server although the list
  beside it had already fetched every trigger and grouped them. It takes them
  as a prop now, and falls back to its own query when a caller does not have
  them.

- **The console stops re-rendering itself on every log line
  ([#671](https://github.com/nuetzliches/croniq/issues/671)).** Three things
  made a live tail cost far more than it needed to, all of them worst on
  exactly the busy server you would open it for:

  - rows were keyed by array index, so once the 2000-event buffer was full
    every arrival shifted every key and Vue re-patched all 2000 rows to show
    one new line;
  - each arrival copied the whole buffer and re-assigned it, so the render rate
    followed the server's traffic rather than the screen's refresh rate;
  - the template called the field serialiser twice per row — once to decide
    whether to render the span, once to fill it.

  Events now carry a sequence number assigned on arrival, which is what keys
  the rows; the events themselves carry nothing unique, and rightly so.
  Arrivals are batched per animation frame. And the field text is computed once
  per row alongside the filter.

  The exported NDJSON is unchanged: the sequence number is ours and does not go
  in it.

- **The dev and e2e stacks share their machinery, and the dev ports are
  spelled once** ([#673](https://github.com/nuetzliches/croniq/issues/673),
  [#676](https://github.com/nuetzliches/croniq/issues/676)). The two scripts
  bring up the same three processes for different reasons and had drifted into
  two copies of the same ninety lines — binary resolution, `croniq init`
  seeding, prefixed spawning, shutdown.

  The copies were not merely wasteful, they were asymmetric: `killTree` and
  `assertPortFree` were written for the dev stack after two specific failures
  and the e2e stack never got either, so a port clash that produces one clear
  line locally produced a Playwright timeout in CI with no cause attached.
  Both now use `scripts/lib/stack.mjs`; what stays in each script is what makes
  it that stack.

  The 4230-4233 block was written out in nine files, so moving one port meant
  finding all nine — and `playwright.config.ts` repeated the e2e stack's own
  expression rather than importing it, which could silently disagree. One
  `PORTS` export now, environment overrides applied with it.

- **`AlertDeliveries` uses the shared pill and duration formatter
  ([#674](https://github.com/nuetzliches/croniq/issues/674)).** It carried its
  own copy of `StatusPill`'s tone mapping and markup, and its own duration
  formatting that agreed with `formatDuration` below a second and disagreed
  above ten — one table showing `12.3 s` beside another showing `12 s` for the
  same measurement. `StatusPill` gains the `delivered` state and an optional
  title, and the copies are gone.

- **A silently merged interface, two dead hooks, and one auth guard instead of
  nineteen ([#675](https://github.com/nuetzliches/croniq/issues/675)).**
  `ReplayResponse` was declared twice in `api/types.ts` with different fields.
  TypeScript *merges* same-named interfaces rather than rejecting them, so the
  type in force was the union of both and neither author's — a thing only ever
  noticed by accident. It is declared once now, and the replay mutation
  actually uses it.

  `useJob` and `useRevokeApiKey` had no callers and are gone. The dead-letter
  view's 409 check is typed against the server's `StaleReplayError` rather than
  a shape written inline.

  Nineteen query hooks repeated `const auth = useAuthStore()` alongside
  `enabled: computed(() => auth.isAuthenticated)`. They go through one
  `authedAnd` helper, which is also what lets a caller add a second condition —
  the mechanism [#670](https://github.com/nuetzliches/croniq/issues/670)
  needed for the command palette.

- **The CA-bundle assertion cannot go red on a stale cache
  ([#678](https://github.com/nuetzliches/croniq/issues/678)).** CI compares the
  bundle in the published image against a fresh `apt-get install`, to catch the
  runtime stage silently copying `rust:1.88-bookworm`'s trust store instead of
  a current one. But the `ca-provider` layer was cached: keyed on the base
  digest plus the instruction text, so it kept yesterday's `ca-certificates`
  until `debian:bookworm-slim` itself re-digested.

  Any Debian update to that package therefore failed the check on a correct
  image, for a reason the error did not mention, and blocked publishing every
  variant until someone busted the cache by hand. `ca-provider` is now excluded
  from the cache on both legs. It costs one `apt-get install` of one package,
  and it is what makes the assertion mean what it says: the bundle shipped is
  the bundle apt would install today.

- **The images declare their own health check
  ([#679](https://github.com/nuetzliches/croniq/issues/679)).**
  `docker-compose.yml` has probed the server since
  [#599](https://github.com/nuetzliches/croniq/issues/599); nothing else that
  runs these images did, so `docker run` and every orchestrator reading the
  image's own metadata got no health signal. Both runtimes now carry a
  `HEALTHCHECK`, and a compose file that wants different timings still
  overrides it.

  The `croniq-ui` image had the stranger gap: it serves `/healthz` and
  documents it "for container health checks", and nothing shipped used it.

  Its `/healthz` also answered with **two** `Content-Type` headers. nginx's
  `return` sets one from `default_type` and `add_header` adds rather than
  replaces, so the endpoint sent `application/octet-stream` and `text/plain`
  both. `default_type text/plain` in the location is the one-line form that
  does what the old line meant.

- **The esbuild override is scoped to the package that needs it
  ([#681](https://github.com/nuetzliches/croniq/issues/681)).** A bare
  `"overrides": { "esbuild": … }` applies to every edge in the tree, vite's
  included — and an override *replaces* a spec rather than intersecting with
  it, with no ERESOLVE to say so. When vite moves to esbuild 0.29 that would
  quietly hand it 0.28, and the breakage would point at vite rather than at
  the override.

  Only `fontless` pins the vulnerable line, so only `fontless` is overridden.
  `npm ls esbuild --all` shows the same resolution as before — everything still
  dedupes onto 0.28.2 — and `npm audit` stays at zero.

- **The write paths have a test, and the walker that checked them can fail
  ([#677](https://github.com/nuetzliches/croniq/issues/677)).** The Playwright
  suite covered reading — auth, navigation, URL state, the live streams — and
  nothing that changes anything. The only coverage of a write was
  `ui/scripts/write-paths.mjs`, which logs `FAIL` and exited 0, so a run that
  broke every mutation still looked like a pass to anything but a person
  reading the output. It is not in CI either.

  Four of the defects fixed in this release — a schedule window silently
  dropped, missing confirmations, mutations that failed in silence, a
  force-replay with no route to it — were in code no test exercised.

  `ui/e2e/mutations.spec.ts` covers create, edit and delete of a job, that the
  delete asks first and that cancelling means cancelled, and that a refusal is
  visible with the server's own wording. And `write-paths.mjs` sets a non-zero
  exit code when a step fails or a request comes back 4xx.

- **CI caches the Playwright browser
  ([#680](https://github.com/nuetzliches/croniq/issues/680)).** The e2e job
  downloaded a ~130 MB browser on every run: 20 seconds of its 113, spent
  fetching a file that had not changed. It is keyed on the resolved Playwright
  version rather than the lockfile hash, because almost no dependency bump
  changes the browser. `install-deps` still runs on a hit — those are system
  libraries outside the cached directory, and apt work rather than a download.

- **Enforced 2FA: a first sign-in can be completed again
  ([#710](https://github.com/nuetzliches/croniq/issues/710)).** On a server with
  `totp.required`, a user without a confirmed secret is walked through inline
  enrolment. The last step posted only `{ code }`, while
  `EnrollTotpConfirmRequest` requires `enroll_token` — a plain `String`, so
  axum's extractor answered 422 before the handler ran. The token arrived with
  the login response, was used once for `/begin`, and was never kept.

  Nobody could sign in for the first time on such a server. The dashboard now
  holds the token for the confirm step and asks for the refresh cookie there
  too; without that the operator would enrol successfully and be signed out on
  the next page load.

  The server side of this contract was already well covered. The gap was
  between the two, so `ui/app/pages/login-contract.test.ts` sits between them:
  it reads the Rust request structs, works out which fields are required, and
  fails if the sign-in screen stops sending one.

- **Three more paths reach the scheduler correctly
  ([#711](https://github.com/nuetzliches/croniq/issues/711),
  [#712](https://github.com/nuetzliches/croniq/issues/712),
  [#713](https://github.com/nuetzliches/croniq/issues/713)).**
  [#683](https://github.com/nuetzliches/croniq/pull/683) routed job mutations
  through one function so `is_active` finally meant something. Three writers
  were not converted and each kept the old shape, so the fix was real but
  incomplete.

  **A reload undid a deactivation.** `build_plan`, `POST /v1/schedules` and the
  calendar-change propagation all rebuilt jobs from the trigger row alone —
  never reading `is_active`, and passing `None` where the job's own definition
  belongs. So deactivating a job stopped it until the next config reload, a
  calendar edit, or a new schedule for that key put it back; and every
  API-registered job's `timeout` and `max_retries` reverted to the 5m/3 defaults
  in the running scheduler. `POST /v1/jobs` told the scheduler nothing at all.

  **Editing a job reset its phase.** `sync_job` rebuilds the trigger from now,
  and `AddJob` replaced it outright. An hourly job last fired at 10:00 and due
  at 11:00 became due at 11:55 when its *description* was edited at 10:55 — the
  11:00 run simply did not happen, and repeated edits starved the job. `reload`
  has always carried `fire_count`, `last_fired_at` and the pending fire across a
  rebuild; that is now shared, so `AddJob` does too. A schedule that genuinely
  changed still takes effect, including a shortened one
  ([#535](https://github.com/nuetzliches/croniq/issues/535)).

  **The wrong schedule was pushed.** With two triggers on one job, `sync_job`
  applied the oldest rather than the one just edited — the API answered with the
  new expression while the scheduler ran the old one. Callers that write a
  specific row now name it.

- **A huge `expires_in_hours` is refused rather than fatal
  ([#714](https://github.com/nuetzliches/croniq/issues/714)).**
  `POST /v1/auth/tokens` computed the deadline with `Utc::now() +
  Duration::hours(..)`, which panics rather than saturating once the result
  leaves chrono's year range. `expires_in_hours` is a `u32` the caller picks, so
  a value near its maximum took the connection down instead of answering — there
  is no catch-panic layer. It is a checked add now, and out of range is a 400.
  No ceiling beyond representability: a long-lived token is a legitimate thing
  to ask for.

- **The runner containers are no longer permanently unhealthy
  ([#715](https://github.com/nuetzliches/croniq/issues/715)).** The
  `HEALTHCHECK` added in the previous entry describes the image's default
  command, which is the server. These images ship several binaries, and
  `docker-compose.yml`'s runner services override the entrypoint to run one of
  the others — so they inherited a probe against a port they never listen on and
  reported unhealthy forever, which also made `docker compose up --wait` exit
  non-zero on a working stack.

  The runner services opt out with `healthcheck: disable: true`, the README's
  shell-runner example does the same, and the Dockerfile says what the probe
  assumes. That a `HEALTHCHECK` belongs to the default command is Docker's own
  convention, but it is cheap to miss and expensive to diagnose.

- **Revoking a token or an invitation asks first
  ([#717](https://github.com/nuetzliches/croniq/issues/717)).** Both fired
  straight from the click, and the React dashboard had asked in both cases. A
  mis-click revoked the token a pipeline authenticates with, irreversibly — a
  replacement is a new secret that has to be distributed again. The guard test
  from [#698](https://github.com/nuetzliches/croniq/pull/698) missed them
  because its pattern said delete, remove and discard; revoking a credential is
  deleting it, and the pattern says so now.

- **A schedule's calendar gate can be removed
  ([#718](https://github.com/nuetzliches/croniq/issues/718)).** Clearing has
  worked on the wire since [#689](https://github.com/nuetzliches/croniq/pull/689)
  — an empty string is how this API spells it — but the menu listed only
  existing calendars, so a gate could be swapped and never removed. Un-gating a
  job meant deleting the schedule and making a new one. There is a "No calendar"
  option now.

- **Pre-#454 refresh tokens are purged from `localStorage`
  ([#719](https://github.com/nuetzliches/croniq/issues/719)).**
  [#454](https://github.com/nuetzliches/croniq/issues/454) moved the refresh
  credential into an `HttpOnly` cookie so a script on this origin could not read
  it. The React tree removed the old keys on sight; this one never mentioned
  them, so a browser that used the old dashboard kept a readable refresh token
  indefinitely after the upgrade. It is very likely expired — they lasted seven
  days — but that is not the property #454 was after. Cleared on boot, by exact
  key: the theme and sidebar preferences share the prefix and are deliberately
  kept.

- **A signed-out deep link reaches the sign-in page
  ([#720](https://github.com/nuetzliches/croniq/issues/720)).** The catch-all
  route was marked public, so the guard returned early for it: an
  unauthenticated visitor opening a renamed screen, a typo or an old bookmark
  got the not-found page, which sits outside the shell and has no navigation.
  Their only way forward was the back button. It now redirects to sign-in with
  a `next`; signed in, an unknown URL is still a 404, which is the honest
  answer.

- **"Load older" cannot append a page from the previous filters
  ([#721](https://github.com/nuetzliches/croniq/issues/721)).** The request read
  the filters when it was built, and the watcher that clears the loaded pages on
  a filter change runs separately — so changing a filter while a page was in
  flight appended rows the new filter excludes, unmarked, beneath rows that
  match it. A generation counter drops a response that belongs to a superseded
  question.

- **The dashboard's dead-letter tile counts the queue
  ([#722](https://github.com/nuetzliches/croniq/issues/722)).**
  [#692](https://github.com/nuetzliches/croniq/pull/692) moved the dead-letter
  screen and the sidebar badge onto `GET /v1/dead-letters/count`; this tile was
  missed and still counted a page, which the server caps at 50. A queue of any
  size above that read as "50" on the screen an operator looks at first.

- **The console's NDJSON export writes log events again
  ([#723](https://github.com/nuetzliches/croniq/issues/723)).**
  [#702](https://github.com/nuetzliches/croniq/pull/702) changed the filtered
  list from events to row objects so the template could stop recomputing per
  patch, and the export was not unwrapped with it — so every record carried
  `gutter`, a CSS class name, and a pre-sliced timestamp. NDJSON exists for
  whatever reads the log next, and that reader was being handed styling.

- **The TOTP panel shows the QR code it tells you to scan
  ([#724](https://github.com/nuetzliches/croniq/issues/724)).** The copy said to
  scan a code the rebuilt panel did not render, leaving a base32 secret to type
  by hand against instructions describing something else. The QR is drawn
  client-side from the `otpauth://` URL the server already returns — handing
  that URL to an image service would be handing away the second factor. The
  secret stays visible beside it: scanning is the easy path, not the only one.

- **Redeeming an invitation no longer triggers a pointless refresh
  ([#725](https://github.com/nuetzliches/croniq/issues/725)).**
  [#691](https://github.com/nuetzliches/croniq/pull/691) exempted the sign-in
  surface from refresh-and-replay, matching on the `/v1/auth/` prefix. Accepting
  an invitation and confirming a password reset are the same kind of endpoint —
  the caller has no session by definition — and the prefix missed both. The
  exemption is a list of unauthenticated endpoints now rather than one prefix.

- **The release build asserts its CA bundle, and labels the images correctly
  ([#716](https://github.com/nuetzliches/croniq/issues/716)).** The assertion
  that the shipped trust store is a current one ran on the main-branch build
  only — so a tagged release, the one path that actually publishes, was the
  case it did not cover. `operations.md` and the Dockerfile both said it ran
  "before anything is published". It does now, with the same cache guard
  [#706](https://github.com/nuetzliches/croniq/pull/706) added to CI: without
  it, a release weeks after the last one would ship the bundle apt served on
  the earlier build's day while `:latest` off main is current.

  The release build also hard-coded `org.opencontainers.image.title=croniq` for
  all three variants, although it computes the right title two steps earlier —
  so `croniq-server` and `croniq-ui` published under the combined image's name.

- **MCP job notifications apply in order
  ([#726](https://github.com/nuetzliches/croniq/issues/726)).** Each one spawns
  a task that re-reads the store, and two for the same job — `deactivate_job`
  then `activate_job` in quick succession — had no ordering between them, so
  whichever finished last won. The store stayed correct, which is what made it
  silent. They now take a per-job lock; unrelated jobs still sync in parallel.

- **The calendar form cannot seed the builder from the wrong calendar
  ([#727](https://github.com/nuetzliches/croniq/issues/727)).** Its rule parse
  crosses into wasm, so reopening the dialog on a different calendar while an
  earlier parse was in flight let the earlier result land last. The same
  generation guard the DSL tab and the rule builder already use.

### Security

- **rustls updated past RUSTSEC-2026-0285
  ([#684](https://github.com/nuetzliches/croniq/pull/684)).** Rustls accepted
  TLS 1.3 handshake messages sent at the wrong encryption level when they
  followed a key-changing message in the same record — a plaintext
  `EncryptedExtensions` packed into the same record as the `ServerHello`, for
  example. RFC 8446 §5.1 requires terminating the connection with
  `unexpected_message` instead.

  The transcript stays authenticated, so this is not a handshake-forgery path.
  The effect is that a peer can send in plaintext what should have been
  encrypted. Croniq reaches rustls through reqwest, lettre,
  tokio-postgres-rustls and hyper-rustls — outbound TLS in every case.

  0.23.37 → 0.23.45, carrying rustls-webpki 0.103.13 → 0.103.15. Lockfile
  only; no manifest change.

## [0.38.0] - 2026-09-08

### Added

- **Statically linked musl release artefacts
  ([#577](https://github.com/nuetzliches/croniq/issues/577)).** The release
  matrix gains `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, so
  `croniq-*-unknown-linux-musl.tar.gz` now ships alongside the glibc archives.

  This exists for `croniq-shell-runner`. That binary is the one that has to be
  deployed *into someone else's* image — it runs the operator's tooling, and the
  tooling is in the operator's image — and a large share of tool images are
  Alpine-based. Every published Linux binary was dynamically linked against
  glibc, and `gcompat` does not close the gap: with `gcompat` alone the loader
  cannot find `libgcc_s.so.1` and eleven `_Unwind_*` relocations fail; adding
  `libgcc` gets past that and the binary still refuses to start on
  `gnu_get_libc_version` and `__res_init`, which are glibc's own version and
  resolver entry points and are not implemented there. So the shim route was a
  dead end, and the alternatives were rebasing the tool image on a glibc distro,
  building the runner from source downstream, or keeping the bespoke runner the
  shell runner exists to retire.

  The musl legs build on a native runner per architecture rather than
  cross-compiling: the closure has C in it (`ring`, plus the bundled SQLite
  behind `croniq-server`), `musl-tools` provides a native `musl-gcc` on both
  arches, and there is no apt-installable aarch64-musl cross toolchain. Only
  `CC_<target>` is pointed at `musl-gcc` — overriding the *linker* as well
  produces a binary carrying `/lib/ld-musl-*.so.1` as its ELF interpreter,
  which would need musl installed in the receiving image and defeat the point.
  Left alone, rustc links its own self-contained musl and emits a `static-pie`
  binary that needs nothing at all. A release-blocking check asserts the absence
  of a `PT_INTERP` segment for all five binaries, because `ldd` reports
  "statically linked" for both shapes and cannot tell them apart.

  `install.sh` now detects the host's libc and downloads the matching archive,
  rather than assuming glibc on every Linux — on Alpine it previously installed
  a binary that could not start. `CRONIQ_TARGET` overrides the detection, and a
  failed download says what happened instead of leaving `curl`'s exit code to
  speak for itself.

### Fixed

- **A cancelled or timed-out shell job no longer leaves its command running
  ([#576](https://github.com/nuetzliches/croniq/issues/576)).**
  `croniq-shell-runner` spawned the subprocess without `kill_on_drop`, and
  nothing enforced the execution `timeout`. A server-issued cancel aborts the
  handler *future* (the documented behaviour since
  [#176](https://github.com/nuetzliches/croniq/issues/176)) — correct for a
  handler that only awaits network I/O, but the shell runner is the one handler
  that owns an OS resource, and tokio detaches a dropped `Child` into its orphan
  queue instead of killing it. So cancel marked the execution `cancelled`,
  released the slot, and left the command running to completion. Cosmetic for a
  read-only command; the opposite of what the button promises for one that
  mutates state or holds a lock.

  The `timeout` contract had no owner at all: the SDK passed it into the
  context as a string and the runner ignored it. The server's stale-claim reaper
  documents itself as a safety net for a *lost* runner ("a live, connected
  runner enforces `timeout` itself") — but a shell runner blocked in
  `child.wait()` is alive and renewing its lease, so the reaper requeued the
  attempt while the original subprocess was still running. That is a second
  concurrent copy of the command, and neither `singleton` nor
  `concurrency_group` prevents it: both count `claimed` rows, and the reap is
  precisely what stopped the first row from being one.

  The subprocess is now bound to the execution that owns it. Jobs spawn with
  `kill_on_drop(true)` and, on unix, into their own process group — the group is
  what makes termination reach the command inside `sh -c`, where the direct
  child is the shell and the command is a grandchild. Cancel and timeout both
  terminate with `SIGTERM` → 5 s grace → `SIGKILL`, so a command that releases a
  lock or removes a partial artefact still gets the chance to. A timed-out
  execution now fails with `timed out — the command was terminated` rather than
  reporting the signal it died from, which said nothing about why. The pipe
  readers are aborted with the handler instead of draining a surviving child's
  pipes into an already-acked execution, and they are no longer waited on
  indefinitely when a backgrounded process inherits the pipes.

  On Windows only the spawned process is terminated — there is no
  process-group equivalent wired up, so anything it spawned in turn survives.
  Documented in `docs/operations.md` and the runner's module docs, since "what
  happens to my command when I press cancel" was previously unanswerable from
  the documentation.

- **`PUT /v1/jobs/{job_key}` no longer treats a wrong-typed value as `null`
  ([#569](https://github.com/nuetzliches/croniq/issues/569)).** The endpoint
  uses patch semantics -- a missing key leaves the field alone, an explicit
  `null` clears it -- and it read the raw JSON to tell those apart. But it
  decided "clear it" from the *accessor* returning `None`, and a value of the
  wrong **type** returns `None` just as `null` does. So `{"timeout": 42}` was
  indistinguishable from `{"timeout": null}` and silently cleared the stored
  timeout. Every field in the block had the shape: `{"max_retries": "3"}`,
  `{"dead_letter_enabled": "true"}`, `{"tags": "ops"}` -- the last wiping
  *all* tags. `{"tags": ["ops", 42, "billing"]}` was a second variant: the
  non-string item was dropped, storing two tags where the caller sent three.

  Silently clearing is the worst available outcome, because absence is not
  neutral: since [#551](https://github.com/nuetzliches/croniq/issues/551) a
  cleared `timeout` means "inherit" and a cleared `dead_letter_replay_max_age`
  means "replays are always allowed", so a type error quietly *widened*
  behaviour. The realistic trigger is a weakly-typed client -- a shell or
  templating layer emitting `{"max_retries": "3"}` because everything is a
  string to it.

  The patch block now matches on `Value::Null` explicitly rather than on an
  accessor's `Option`, so `null` keeps clearing and everything else is a `400`
  with `{"error": "invalid_type", "field", "expected", "message"}`. A
  non-string *item* inside `tags` is rejected too, for the same reason. An
  out-of-range `max_retries` (above `u32::MAX`) is refused rather than wrapped
  through an `as` cast. Well-typed input is still normalised as before: tags
  are trimmed, blanks dropped, duplicates collapsed. Sibling of
  [#559](https://github.com/nuetzliches/croniq/issues/559), which closed the
  same class of defect -- caller error absorbed instead of reported -- for a
  `timeout` that is a string but does not parse. HTTP-only: the MCP
  `update_job` tool is typed, so serde rejected these before the handler saw
  them.

## [0.37.0] - 2026-09-02

### Added

- **The DSL generator's config tab covers every top-level block and directive
  the DSL has.** Same drift as the job form (#555 follow-up), one level up: the
  config tab is a hand-maintained mirror of `croniq-config`'s
  known-directive tables and nothing connected the two. Now offered:

  - `server { execution_retention }`, `pull_api { runner_identity_binding }`,
    `policy { strict_calendars }`
  - `defaults { dead_letter { enabled } }` — the on/off switch, next to the
    retention knobs that were already there
  - **`auth { password { enabled } / totp { required } }`** — the block was
    absent from the picker entirely
  - **`concurrency_group <name> { max_concurrent N }`**
    ([#546](https://github.com/nuetzliches/croniq/issues/546)) — the first
    *named* top-level block the generator can emit. `formatTopLevelBlock` grew
    an optional block name for it, and refuses a named block without its name
    (which would parse as something else) as well as a name on a block that
    takes none.
  - **the `linear` retry strategy and its `step`**, in both the config tab and
    the job form. `croniq-execution` has implemented linear backoff
    (base/step/cap) all along, but no form offered the strategy, so `step` was
    unreachable — and the wasm bridge's `RetryPayload` had no `step` field at
    all. `step` is emitted only for `linear`, where it is the one strategy that
    reads it; on an exponential schedule it would be an inert key that reads as
    if it did something.

- **The DSL generator can produce every job directive the bridge supports
  ([#555](https://github.com/nuetzliches/croniq/issues/555) follow-up).** The
  public Croniqfile generator's job form had fallen behind the DSL. It now
  offers:

  - `run_on_register` — a checkbox, the directive added in #555
  - `keep_last N` — the per-job run-history cap from
    [#344](https://github.com/nuetzliches/croniq/issues/344), also added to the
    `defaults { }` block alongside its `queue_ttl` / `max_queue_depth` siblings
  - job-level `timezone` from
    [#426](https://github.com/nuetzliches/croniq/issues/426) — previously only
    the *schedule-option* spelling was reachable, which the parser rejects on
    `once` / `disabled`, so a one-shot job's wall-clock time could not be given
    a zone at all and silently meant UTC
  - per-job `dead_letter { enabled / retention / replay_max_age /
    operator_hint }` — the wasm bridge has emitted this since the block was
    added and it was covered by tests, but no form ever set it, so it was
    unreachable for anyone using the generator. `enabled` is deliberately
    tri-state: *inherit* omits the key so `defaults { dead_letter … }` keeps
    applying, which is not the same as writing `enabled true`.
  - `concurrency_group` from
    [#546](https://github.com/nuetzliches/croniq/issues/546) — reached the
    bridge but not the form, and was caught by the new parity guard below
    rather than by anyone noticing

- **`run_on_register`: fire a job once when croniq adopts its definition
  ([#555](https://github.com/nuetzliches/croniq/issues/555)).** A job that
  reconciles state which changes *at deploy time* — pushing a rotated
  credential to an external component, warming a cache from new config — had a
  blind window between the deploy and its next scheduled fire, and croniq
  offered nothing to close it. In the incident that prompted this, a
  credential-sync job moved out of its consuming app's start-up (which covered
  the deploy moment but never expiry) into `every day at 04:20` (which covers
  expiry but not the deploy): a 10:00 deploy left 18 hours of rejected inbound
  webhooks until someone triggered the job by hand.

  `catch_up` cannot cover it — it replays *missed* fires of an
  already-registered trigger, and a newly registered job has none.

  ```
  job integration:credential-sync {
    every day at 04:20
    run_on_register
    singleton
    runner { require credentials }
  }
  ```

  A bare job directive. It fires when the job key is first seen, and again
  whenever the job's **compiled definition** changes — explicitly *not* on
  every reload or restart, which would storm every such job on a restart and
  on every `--watch` save. The server persists a hash of the definition it
  last fired for, per job key (new `job_register_fires` table, migration 028
  on both backends), and compares.

  "Changed" means any behavioural field: schedule, timezone, runner placement
  or shell command, timeout, retry, dead-letter, metadata, execution mode,
  catch-up, the queue and concurrency knobs. Prose and labels are excluded by
  design — rewording a `description` or editing `tags` fires nothing, because
  a surprise credential rotation from a doc edit is how a directive like this
  loses an operator's trust. So are reformatting, moved `import`s and
  re-ordered directives: the hash is over the compiled job, not the source.

  The adoption fire takes the same path a manual `POST /v1/trigger` does — an
  execution row, then a work item — so `singleton` / `max_concurrent`,
  `runner { require … }`, `timeout`, retry and dead-letter all apply exactly
  as for a scheduled fire, and it appears in run history like any other
  execution. It does **not** consume the trigger's `next_fire_at`: a deploy
  must not delay the next real run.

  A `calendar`, `window` or `not_before` **defers** the fire to the first
  instant that gate permits rather than suppressing it, matching what
  [#391](https://github.com/nuetzliches/croniq/issues/391) established for
  scheduled fires. `not_after` is the exception — past it there is no later
  instant, so the fire is skipped with a warning. A job paused by an
  unresolved calendar reference
  ([#361](https://github.com/nuetzliches/croniq/issues/361)) does not fire
  until the reload that fixes the fault, and a global maintenance freeze
  *holds* the fire instead of advancing past it (there is no schedule to fall
  behind, and dropping it would lose the reconcile).

  Adoption is at-least-once: the record is written only after the fire is
  dispatched, so a crash in between leaves the job un-reconciled and the next
  boot fires again. For a job whose purpose is to reconcile external state,
  that is the safe direction to fail in. Removing the directive makes croniq
  forget the record, so adding it back later counts as a fresh adoption;
  dropping the job from the Croniqfile does not (this pass cannot tell
  "deleted" from "commented out for a week", the same judgement
  `restore_trigger_states` makes about orphan `job_states`).

  Upgrading needs no action: an existing deployment has no records, so every
  job that gains the directive fires once on the first boot after it is added.

- **`concurrency_group`: a concurrency budget shared by a set of jobs
  ([#546](https://github.com/nuetzliches/croniq/issues/546)).** `singleton` /
  `max_concurrent` are per job and do not compose, so they cannot express
  "these N jobs share one budget" — the shape you get whenever several jobs
  call the same third-party API under one account-wide rate limit, where any
  two of them running at once blows the quota regardless of which two.

  ```hcl
  concurrency_group api-x { max_concurrent 1 }

  job sync:tickets { every day at 03:00; concurrency_group api-x }
  job push:status  { every 15 minutes;   concurrency_group api-x }
  ```

  The cap applies to the set, is enforced at claim time on the same path as the
  per-job guard, and therefore covers scheduled fires, `POST /v1/trigger` and
  retries alike — the group travels in the job's compiled metadata the way
  `__max_concurrent` already does, so no fire path needed its own handling.
  Both guards compose: a job may cap itself *and* draw on a shared budget.

  This replaces the runner-topology workaround documented in
  [#547](https://github.com/nuetzliches/croniq/issues/547) (pin the set to a
  capability that exactly one runner with `max_inflight 1` advertises), which
  stays valid — and remains the only option for `ephemeral` jobs — but expresses
  an upstream limit in the deployment, where a second replica silently doubles
  it. `docs/operations.md` now carries both.

  Two behaviours worth knowing, both documented and tested:

  - **The group guard fails closed.** If the store cannot be read at claim
    time, a grouped item is not dispatched; it keeps its queue position and a
    later poll retries it. The per-job guard's fail-*open* behaviour is
    unchanged — for one job a rare self-overlap is the lesser evil, while a
    group protects an external quota where one run too many buys a `429` with
    an escalating `Retry-After`. The claim-persist path fails closed for
    grouped items too, since an item handed out without a `claimed` row would
    not be counted by the next poll.
  - **Ordering is FIFO among equally eligible members**, not a general
    guarantee: members with different `require` sets, a member held by its own
    `singleton`, a watchdog requeue or a server restart can all release a group
    out of enqueue order. `docs/operations.md` spells out the conditions.

  Enforcement is entirely server-side; no SDK changes. Storage adds a nullable
  `executions.concurrency_group` column (migration 028), derived inside the
  store's insert helpers from the execution's own metadata, so the row that is
  blocked by a group is always the row that counts toward it.

### Changed

- **.NET: trigger `metadata` values widen from `string` to `object?`
  ([#554](https://github.com/nuetzliches/croniq/issues/554)).** The server
  forwards trigger metadata to the handler verbatim and explicitly does not
  flatten or stringify it, and every other SDK types the value openly — Go
  `map[string]any`, Python `dict[str, Any]`, TypeScript
  `Record<string, unknown>`, Java `Map<String, Object>`. .NET was the outlier
  and could not send the nested or non-string values the wire contract allows.

  **Source-breaking** for callers passing a `Dictionary<string, string>`: change
  it to `Dictionary<string, object?>`. Values already being strings continue to
  serialise identically, so no wire behaviour changes for existing payloads.

### Fixed

- **A malformed `timeout` on a write path is now rejected with a `400`
  instead of being silently substituted
  ([#559](https://github.com/nuetzliches/croniq/issues/559)).** A non-blank
  but unparseable value (`"5min"`, `"abc"`, `"10 minutes"`) was accepted and
  then degraded to a default at each consumer. Since
  [#551](https://github.com/nuetzliches/croniq/issues/551) made an *absent*
  `timeout` mean "inherit the job's", that substitution became actively
  misleading: `"5min"` on a job declaring `timeout 2h` no longer yielded five
  minutes, it yielded **two hours** — a typo making the execution run 24x
  longer than intended, reported by nothing. The reverse was just as bad, a
  bad value on a job with no `timeout` yielding `5m` where the caller asked
  for hours.

  Validation now runs at ingress on every path that accepts a duration:
  `POST /v1/trigger`, the MCP `job_trigger` and `enqueue_job` fire tools, and
  `POST /v1/jobs` / `PUT /v1/jobs/{job_key}` plus the MCP `create_job` /
  `update_job` equivalents. The stored-job paths matter most — a bad timeout
  persisted on a job silently mis-bounds *every future fire* of it, and the
  DSL has always validated at compile time, so this closes the gap between
  DSL-managed and API-managed jobs.

  A blank value still counts as absent and inherits
  ([#553](https://github.com/nuetzliches/croniq/issues/553)); only a
  present-but-malformed one is refused. Rejection happens before any side
  effect, so a refused trigger enqueues nothing and a refused update leaves
  the stored value untouched. The job endpoints return the parser's own
  message in the body (`{"error", "field", "message"}`);
  the trigger endpoint keeps its established status-only error shape and logs
  the reason. Both rules live in one shared
  `croniq_execution::retry::validate_optional_duration`, so the server and
  the MCP surface cannot drift apart.

- **The stale-claim reaper no longer reaps live work when a fire carried its own
  `timeout` ([#558](https://github.com/nuetzliches/croniq/issues/558)).** The
  reaper computed its threshold from the *job config's* timeout, but
  `POST /v1/trigger` and the MCP fire tools both accept a per-fire override, and
  `Execution` has no timeout field to record what was actually in force. So a
  trigger asking for `4h` on a job declaring `timeout 30s` was declared stale
  30s + grace after being claimed — while its runner was legitimately still
  working — requeued, and picked up by a second runner. The original's
  completion was then discarded as late by the
  [#374](https://github.com/nuetzliches/croniq/issues/374) guard: the work ran
  twice and the first result was thrown away, with nothing logging a mismatch
  because from the reaper's view the claim had simply aged out.

  The mirror case was slower recovery rather than duplication: a `30s` override
  on a `timeout 2h` job waited 2h + grace to be recovered. A quieter variant
  needed no override at all — reloading the Croniqfile to a different `timeout`
  re-judged executions already in flight.

  The effective timeout is now stamped onto the execution row as `__timeout` at
  fire time, and the reaper prefers it, falling back to the job config so rows
  written before the stamp keep their previous behaviour. Precedence is
  `__timeout` → job config → `5m`, with a blank or unparseable value falling
  through rather than being honoured — otherwise a malformed stamp would shadow
  a good job config and re-create the bug in the other direction. The key sits
  in the reserved `__` namespace, so a caller cannot grant itself an arbitrary
  grace period against the reaper.

  Stamping happens in the shared `job_execution_metadata` helper introduced by
  [#560](https://github.com/nuetzliches/croniq/issues/560), so the scheduler and
  register-fire paths are covered by construction; the trigger handler and the
  MCP fire tools stamp their own resolved value. Every path that rebuilds a work
  item from a persisted execution — the retry, the watchdog requeue and the
  dead-letter replay — now reads the same precedence, so the reaper and the
  runner cannot disagree about how long an execution is allowed to take.

  A `timeout` column on `executions` was considered and rejected for now: better
  typed, but it costs a migration plus both store backends, the trait,
  `pg_actor` forwarding and contract tests, for a value only the reaper reads.

- **The DSL generator's config tab can no longer drift from the directive
  tables.** Two `cargo test` guards now read the shipped `site/generator.js`
  and `site/generator.html` and check, in both directions, that every block in
  `CONFIG_SCHEMA` matches the `croniq-config` table it mirrors — a key the form
  offers that no table has (the generator would emit config the server rejects
  as an unknown directive), and a table key the form never offers (a knob
  nobody can reach). A third asserts the block picker offers exactly the
  configured blocks, since a `CONFIG_SCHEMA` entry with no `<option>` is
  unreachable however complete its field list is.

  They live next to the tables they compare against, the way the job-form
  guards live next to the payload structs, and both directions were verified to
  fire on injected drift. Together the two crates' guards close the loop on all
  five gaps that had accumulated in the generator.

  The job-form guards also grew to cover the *nested* payloads (`retry`,
  `dead_letter`, `runner exec`), not just the top-level job options — which is
  what surfaced the missing `step` above — and now read a local's object-literal
  initialiser as well as its property assignments, since to the struct on the
  other side of the boundary those are the same thing.

- **A job option the DSL generator misspells is no longer silently dropped
  ([#555](https://github.com/nuetzliches/croniq/issues/555) follow-up).** The
  generator builds the wasm payloads as plain JS object literals that cross the
  boundary as an untyped `JsValue`. Serde ignores unknown fields, so a
  misspelled key — or one the form sets that the bridge never grew — produced a
  job block quietly missing that directive: no error in the generator, no
  failure in CI. There are no TypeScript types for those shapes (`JobOptions`
  is not in the generated `.d.ts`), the site has no test harness, and nothing
  in CI read that file.

  Two `cargo test` guards now read the shipped `site/generator.js` and check
  both directions against the payload structs — a key the form sets that the
  bridge does not have, and a directive the bridge accepts that the form never
  sets. The valid key set is derived from the structs themselves, so it cannot
  fall behind them. It caught the last of the gaps above on its first run
  against `main` — `concurrency_group`, added hours earlier — and would have
  caught every one of them at the commit that introduced it; it follows the
  existing
  `example_croniqfile_has_no_unknown_directives` pattern of validating a
  shipped non-Rust file from a Rust test.

  The generator's cache-busting version is bumped in the same change, so no
  visitor gets a cached JS half of the pair against a freshly built wasm.

- **The .NET SDK now runs the shared trigger conformance corpus
  ([#554](https://github.com/nuetzliches/croniq/issues/554)).** It was the only
  SDK that ran none of it: the project copied and enumerated
  `conformance/cases/` — the runner corpus — and had no trigger case type, no
  trigger runner, and no `body_absent` support anywhere.

  `body_absent` is the assertion that pins "a producer must not fabricate
  defaults on the wire" — the contract
  [#551](https://github.com/nuetzliches/croniq/issues/551) depended on and
  [#553](https://github.com/nuetzliches/croniq/issues/553) extended to
  explicitly empty values. On .NET it rested on a single unit test instead. Not
  a hypothetical gap: the conformance README records that every binding once
  *parsed* `body_absent` without asserting it (fixed in #460, with Go
  live-affected), and a binding that does not run the corpus at all is the same
  hole one step further back.

  Wiring it in immediately surfaced a latent bug in the **shared** case loader:
  `CoerceScalar` coerced numeric strings but left `"true"` a string, so a
  scripted `deduplicated: true` was re-serialised as the JSON *string* `"true"`
  and the SDK refused it with *"Cannot get the value of a token type 'String'
  as a boolean"*. The runner corpus carries no booleans in its scripted response
  bodies, so nothing had ever exercised that path — two trigger cases failed on
  it before the fix.

  The new loader is strict (no `IgnoreUnmatchedProperties`) like its runner
  counterpart, so a schema-legal key this binding has not implemented fails at
  load rather than going silently unasserted, and the
  unset-vs-explicitly-empty distinction is pinned in both directions so #553's
  case cannot decay into asserting omission of something never supplied. The
  theory also guards its own discovery — an empty case list would make it
  vacuously green, which is precisely the shape of the gap being closed.

- **Every SDK now omits an explicitly *empty* trigger optional instead of
  sending it, and a blank `timeout` no longer reaches the runner unparseable
  ([#553](https://github.com/nuetzliches/croniq/issues/553)).** The five SDKs
  agreed on how to send an *unset* optional — all omit it, pinned by
  `cases-trigger/01-trigger-minimal.yaml`. They disagreed on an *empty* one: Go
  dropped `require: []` and `timeout: ""` via `omitempty`, while Rust, Python,
  TypeScript, Java and .NET sent them verbatim.

  For the capability lists this was redundant rather than wrong — the server has
  read an empty `require` as "inherit the job's `runner { require … }`" since
  [#549](https://github.com/nuetzliches/croniq/issues/549), so `"require": []`
  was only a second wire spelling of a message that already had one. `timeout`
  was the case with teeth: since
  [#551](https://github.com/nuetzliches/croniq/issues/551) an absent `timeout`
  means "inherit the job's", so a present one is an explicit override — and
  `""` is not a parseable duration. Five of six clients could hand the runner a
  broken timeout where Go's would have inherited `timeout 2h`.

  Resolved as **empty means absent**, normalized off the wire, which makes Go's
  behaviour the reference rather than the outlier. The alternative — optional
  collection types so Go *could* send `[]` — buys a distinction the server has
  no meaning for, breaks Go's public API, and leaves the `timeout: ""` hazard
  standing. No SDK's public signatures change; the normalization is internal
  (Rust in the builder setters, Java in the record's compact constructor so
  direct construction is covered too, .NET in a `TriggerRequest.Normalized`
  factory, Python and TypeScript at the body-build step).

  The server hardens to match: `POST /v1/trigger` and the two MCP fire tools
  treat a blank `timeout` — whitespace included — as absent, so a hand-rolled
  request or a non-conforming client inherits the job's timeout rather than
  producing a work item nothing can parse. This is the rule `idempotency_key`
  already applied ("an empty string is treated as absent"), now consistent
  across its neighbours.

  Pinned by a new `cases-trigger/12-trigger-empty-optionals.yaml`, which failed
  on five of six bindings before this change. It needed no schema change — the
  existing `body_absent` assertion already expressed it.

- **A manually fired execution now inherits its job's configured `timeout`
  instead of always getting 5 minutes
  ([#551](https://github.com/nuetzliches/croniq/issues/551)).** `timeout` on
  `TriggerRequest` carried a serde default of `"5m"`, so by the time the
  handler saw it an omitted field and a caller who deliberately sent `5m` were
  the same value — there was no "unset" to fall back from. A job declaring
  `timeout 2h` ran for two hours when the scheduler fired it and was killed
  after five minutes when someone triggered it by hand: exactly the on-demand
  backfill or replay of a long job where it hurts, and it reads as a runner
  problem rather than a routing default.

  This is the half deliberately left out of
  [#549](https://github.com/nuetzliches/croniq/issues/549), because unlike
  `require` it could not lean on "empty means unset" — an empty capability list
  has no caller intent, `"5m"` does. `TriggerRequest::timeout` and the two MCP
  fire-tool params are now `Option<String>`, resolved as
  request → job config → `5m`, the precedence the dead-letter replay path
  already used.

  **Wire-compatible**: an absent field deserialises to `None`, a present one to
  `Some`, and a caller who genuinely wants 5 m for a 2 h job can still say so.
  A **Rust API break** for anyone constructing `TriggerRequest` literally. All
  five language SDKs already omit `timeout` when the caller gives none — the
  conformance suite has pinned that from the start
  (`cases-trigger/01-trigger-minimal.yaml`, and `05-trigger-timeout.yaml` spells
  out that a client "must OMIT timeout … not fabricate the server default") — so
  the wire contract already assumed the server would honour the omission. It
  just could not.

  `croniq trigger --timeout` loses its `"5m"` default for the same reason: the
  CLI was the one first-party client that fabricated one, which would have
  defeated the fix for every command-line fire. Omitting the flag now inherits
  the job's timeout.

- **`POST /v1/trigger` now inherits a job's `runner { require … }` — a manually
  triggered job could be claimed by any runner
  ([#549](https://github.com/nuetzliches/croniq/issues/549)).** `handle_trigger`
  built the work item with the caller's `require` field verbatim and no
  fallback. That field is `#[serde(default)]`, so a trigger that simply names a
  job key produced an *empty* `require` — and an empty `require` matches every
  runner in `Queue::dequeue_for_where`. A job pinned to `require api-x` ran on a
  runner that had no `api-x`: wrong host, missing credentials, missing binary,
  and nothing logged, because from the queue's perspective there was no
  requirement to violate.

  Capabilities could not ride in on the metadata inheritance that already makes
  `__runner_exec` ([#89](https://github.com/nuetzliches/croniq/issues/89)) and
  `__max_concurrent` work on this path: the compiler never stamps them into
  `job.metadata` — the scheduler adds `__require` / `__prefer` only as it
  persists the execution row — so there was nothing there to inherit.

  The trigger path was the only work-item producer without the fallback. The
  scheduler fire, the retry, the watchdog requeue and the dead-letter replay all
  read `job.runner.require`; the watchdog is the clearest evidence that
  inheritance was the intent, since an abandoned triggered execution came back
  with the *correct* `require` after a requeue — the same execution routing
  differently before and after the watchdog touched it.

  An omitted `require` / `prefer` now falls back to the job's runner config; an
  explicit value in the request still overrides, as before. The effective
  capabilities are also stamped into the persisted row's metadata the way the
  scheduler does, so the in-memory queue and the store-side claim filter agree
  and a later dead-letter replay can read them off the row instead of depending
  on the job still existing. Caller metadata in the reserved `__` namespace is
  dropped as it already was, so the stamp is purely additive.

  The MCP `job_trigger` and `enqueue_job` tools had the same gap, and one more
  besides: they enqueued without the job's compiled metadata, so an MCP-fired
  shell job reached the runner with no `__runner_exec` — no command to run —
  and persisted an execution row with no metadata at all. Both now inherit the
  job config the way `dlq_retry` in the same file always has: metadata as the
  base with caller metadata overlaid, capabilities as the fallback, and the
  effective set stamped onto the persisted row.

  `timeout` keeps its existing behaviour on both paths: it defaults to `"5m"`,
  so a triggered execution still ignores the job's configured timeout and the
  server cannot distinguish an omitted field from a literal `5m`. Closing that
  needs an `Option<String>` on the public `TriggerRequest` and is tracked
  separately.

### Security

- **OIDC discovery now requires TLS on every endpoint it is handed.** The
  discovery document at `<issuer>/.well-known/openid-configuration` is fetched
  over the network and then trusted for four URLs this server calls:
  `authorization_endpoint`, `token_endpoint`, `jwks_uri` and
  `userinfo_endpoint`. The issuer-match check that already ran proves the
  document belongs to the configured issuer; it said nothing about the scheme
  of the endpoints inside it.

  That gap mattered most at `jwks_uri`, which decides whose signature counts
  as a valid ID token: a plaintext fetch lets anyone on the path serve their
  own key set and mint logins for any account. `token_endpoint` carries the
  `client_secret` as Basic auth. Both, plus the configured issuer itself, must
  now be `https://`; discovery fails with a message naming the offending
  endpoint.

  Endpoints are deliberately **not** required to share the issuer's host —
  real providers split them (Google's issuer is `accounts.google.com` while
  its JWKS lives on `www.googleapis.com`), so host pinning would reject valid
  deployments without closing anything https does not already close.
  Loopback issuers stay exempt, so a local `http://localhost:8080` Keycloak or
  Authentik still works for development.

  The token exchange and the userinfo call additionally refuse to follow HTTP
  redirects, so neither the `client_secret` nor the access token can be
  bounced to another host. Discovery and JWKS keep the default redirect
  policy — they carry no credential.

  Raised by CodeQL as `rust/request-forgery` (alerts 40, 41).

## [0.36.0] - 2026-08-31

### Added

- **The scheduler heartbeat now reports what became of each ephemeral fire,
  not just how many there were
  ([#541](https://github.com/nuetzliches/croniq/issues/541)).** The dispatch
  bug in [#539](https://github.com/nuetzliches/croniq/issues/539) went
  unnoticed for six minor releases because nothing could see it: an ephemeral
  job keeps no execution history by design, so one that fires and never
  reaches a runner looks exactly like one running perfectly — on the
  dashboard, in `GET /v1/executions`, and in the job list alike. The v0.29.0
  heartbeat counted fires, which is the scheduler's own side of the hop, and
  fires were never the half that was broken.

  Both ends are now counted — the scheduler when it enqueues, the poll path
  when it hands work out — and folded into the same `INFO` heartbeat
  (~5 min), so the format of its `ephemeral=` field changes from
  `[<key>:N, …]` to one `; `-separated entry per job:

  ```text
  scheduler heartbeat — alive ephemeral=[beat:tick fired=300 dispatched=299 superseded=1]
  ```

  `fired` and `dispatched` are always shown so the two can be compared at a
  glance; `dropped` and `superseded` appear only when non-zero. **`fired=N
  dispatched=0` is the signature of #539.** `superseded` counts fires
  replaced by a newer one before any runner claimed them (the "keep only the
  latest" rule from
  [#263](https://github.com/nuetzliches/croniq/issues/263)) — expected
  whenever runners poll slower than a job fires, and the honest explanation
  for a `fired` that exceeds `dispatched` on a healthy server, so the numbers
  add up instead of crying wolf. A `dropped` fire additionally logs a `WARN`
  naming the job key, since after #539 there is no benign reason for one.

## [0.35.2] - 2026-08-31

### Fixed

- **`ephemeral` jobs are dispatched again — since v0.29.0 the poll path
  silently dropped every one of them
  ([#539](https://github.com/nuetzliches/croniq/issues/539)).** The scheduler
  fired them and queued the work item as designed, but dispatch then validated
  each item against a store row and dropped it when the store answered
  `NotFound` — which is the *expected* answer for an ephemeral execution:
  `ExecutionMode::Ephemeral` skips the insert by definition and tracks the id
  in `ephemeral_inflight` instead. So every ephemeral fire ended in
  `work item dropped — execution is no longer queued in the store`, one WARN
  per fire, and no runner ever saw the work.

  The mode is documented as skipping *persistence*, not dispatch, and the
  failure was invisible from the outside: ephemeral jobs have no execution
  history by design, so a job that never ran once looks exactly like one
  running perfectly. An `ephemeral every 1 minute` job on a green server could
  do nothing for months.

  Work items now carry `is_ephemeral`, set from the job's execution mode where
  the item is built, and dispatch skips the store claim for those instead of
  interpreting its answer — there is no row to claim, and never will be. This
  also stops the `ephemeral_inflight` entries leaking: a dropped item never
  reported a completion, so its tracking entry lingered until the max-age
  sweep. The refused-claim guard from
  [#374](https://github.com/nuetzliches/croniq/issues/374) is unchanged for
  persisted executions — a `Conflict`, or a missing row for a queued
  execution, still drops the item. Every other producer of a work item
  (retry, requeue, replay, `POST /v1/trigger`, MCP enqueue) writes its
  execution row first and is unaffected.

## [0.35.1] - 2026-08-27

### Fixed

- **Shortening a job's interval now takes effect on the next reload instead of
  after the old, longer fire elapses
  ([#535](https://github.com/nuetzliches/croniq/issues/535)).** A running job
  carries a pending fire time, and a reload (or a restart, which reads it back
  from `job_states`) kept it so the job neither skips nor double-fires while
  the config changes underneath it. It was kept unconditionally, though — so an
  interval edited *downwards* stayed on the old cadence for one more round:
  `every 1 hour` → `every 1 minute` bought up to an hour of silence, `every 1
  day` → `every 1 hour` up to a day.

  What made it expensive is that nothing said so. The Croniqfile, the
  `configuration loaded` line, `GET /v1/schedules` and `is_active` on
  `GET /v1/jobs` all report the new schedule as active for the whole window,
  restarting the container does not clear it (the instant is persisted, not
  in-memory), and the failure is indistinguishable from a job that is simply
  broken.

  A carried-over instant is now adopted only while it can still belong to the
  schedule just loaded — that is, while it is no later than that schedule's own
  next fire. `compute_next_fire` is monotone in its argument, so a later
  instant provably came from a schedule (or a calendar/window gate) that no
  longer applies, and is recomputed from now with an `INFO` naming the job. The
  check only ever moves a pending fire *earlier*, so nothing due can be lost by
  it: an already-overdue fire is a missed fire and still goes to
  `misfire_policy`, and lengthening an interval still runs the sooner fire the
  old schedule promised before picking up the new cadence. Both load paths are
  covered — hot-reload (`--watch`, `SIGHUP`, `POST /v1/admin/reload-config`)
  and the restart-time restore from `job_states`, where the recomputed instant
  is persisted immediately so `GET /v1/jobs` and the missed-fire watchdog stop
  reporting the stale one.

## [0.35.0] - 2026-08-23

### Added

- **Rotating `CRONIQ_JWT_SECRET` no longer costs every enrolled user their
  second factor ([#531](https://github.com/nuetzliches/croniq/issues/531)).**
  The at-rest key for stored TOTP seeds is HKDF-derived from the signing
  secret, so rotating the secret rotated the wrap key with it. The coupling is
  deliberate — anyone who can read the signing secret can already mint admin
  tokens — but there was no path that re-wrapped the seeds, so the only
  documented procedure was: relax `auth { totp { required false } }`, rotate,
  have every user re-enrol, re-enable. That lowers the security posture during
  exactly the window where it should be highest, and it scales with the number
  of users rather than the number of operators.

  Name the outgoing value in **`CRONIQ_JWT_SECRET_PREVIOUS`** (or its `_FILE`
  sibling) and the server re-wraps every stored seed under the new key at boot,
  before it accepts traffic:

  ```
  INFO re-wrapped stored TOTP secrets under the current JWT secret
       rewrapped=7 already_current=0 write_failed=0 undecryptable=0
  INFO CRONIQ_JWT_SECRET_PREVIOUS can now be removed.
  ```

  A rotation becomes: set both → restart → drop the old value. Enforced 2FA
  stays on throughout and nobody re-enrols. The variable is used to *unwrap*
  only — it never signs a token, never validates one, and never wraps a new
  secret, so anything enrolled after the rotation is under the current key by
  construction.

  The sweep is idempotent and never fails the boot: a row the store refuses to
  write is logged and skipped, because a failed convenience migration should
  not become an outage. Those rows still authenticate — the login path falls
  back to the previous key, warns with the user id, and re-wraps the row on the
  way through. A `CRONIQ_JWT_SECRET_PREVIOUS` that is *not* the value the rows
  were stored with still fails closed.

  This is also the cheap way out of the #408 upgrade path: a deployment that
  fell through to a freshly generated `$DATA_DIR/jwt.secret` can name the old
  `pull_api { auth … }` value and recover every enrolment.

- **`doctor` reports stored TOTP secrets as a positive, and separates
  "pending a re-wrap" from "lost".** `totp.secrets_undecryptable` used to be
  the only thing said about stored seeds, and only when something was wrong.
  Two findings join it: `totp.secrets_under_previous_key` (Warning — these
  authenticate through the fallback, but the rotation is unfinished and
  `CRONIQ_JWT_SECRET_PREVIOUS` cannot be dropped yet) and
  `totp.secrets_decryptable` (Info — *N stored TOTP secret(s), all decryptable
  under the current key*), so a completed rotation is visible rather than
  merely un-complained-about. The remedy on `totp.secrets_undecryptable` now
  leads with the re-wrap instead of a re-enrolment campaign.

### Fixed

- **The Docker entrypoint now says when `CRONIQ_ADMIN_PASSWORD` is being
  ignored ([#530](https://github.com/nuetzliches/croniq/issues/530)).**
  `CRONIQ_ADMIN_PASSWORD` and `CRONIQ_INIT_API_KEY` are seed credentials:
  `croniq init` reads them when the entrypoint creates the database and nothing
  reads them again. That part is right — re-applying a bootstrap credential on
  every start would be worse — but it happened in silence, and the value goes
  on living in a compose `.env`, a CI secret, or a secret-manager entry. From
  there, "matches the password in force", "was rotated in the UI months ago"
  and "was never right, and the database was seeded with the generated
  fallback" look identical, and all three appear to work, because nothing reads
  the value any more.

  Every start where the database already exists and either variable is set
  (directly or through its `_FILE` sibling) now prints a `NOTE` on stderr
  naming the variable and pointing at the rotation path that does work —
  Settings in the UI or `POST /v1/users/me/change-password` for the password,
  Settings → API Keys or `croniq api-keys` for the key. `README.md` and
  `docs/operations.md` mark both variables seed-only where they were previously
  listed alongside the live SMTP settings.

- **An SDK release no longer takes over the repository's "Latest", which broke
  `install.sh`.** Publishing the v0.34.0 cut put five SDK releases out after
  the server one, so `croniq-runner v0.4.0` ended up as the latest release and
  `/releases/latest` redirected to `…/tag/python-sdk-v0.4.0`. The installer
  derives the server version from exactly that redirect by cutting at the last
  `/v` — a tag with no `/v` in it leaves nothing to cut, so `CRONIQ_VERSION`
  became the whole URL and the download 404'd on a nonsensical path. Anyone
  running the documented `curl … | sh` one-liner in that window hit it.

  The Python and Go release workflows now pass `make_latest: false` (the other
  three SDKs publish to their registries and create no GitHub Release), and
  `install.sh` checks that what it resolved looks like a version before using
  it, so a redirect that lands somewhere unexpected fails with a message that
  says so. The v0.34.0 release was flipped back to "Latest" by hand.

- **The Python SDK's PyPI upload works again.** `pypa/gh-action-pypi-publish`
  was pinned to a pre-v1.14.2 commit, whose image carries Twine 6 — and Twine 6
  rejects the `Metadata-Version: 2.5` that current hatchling writes
  (`'2.5' is not a valid metadata version`). It surfaced on the
  `python-sdk-v0.4.0` tag: build and `twine check` passed, because that check
  installs the latest Twine from PyPI, and only the upload failed. Pinned to
  v1.14.2, the first release whose image ships Twine 7. Nothing was published,
  so the tag was re-run rather than re-cut.

## [0.34.0] - 2026-08-21

### Added

- **Runner SDKs budget consecutive authentication failures
  ([#473](https://github.com/nuetzliches/croniq/issues/473)).** All six SDKs —
  Rust, Go, Python, TypeScript, Java, .NET — gained a
  `max_consecutive_auth_failures` knob (default `3`) and a dedicated fatal
  error for a run of `401 Unauthorized` responses on `POST /v1/work/poll`.

  **Behaviour change.** A `401` was classified as transient, so a runner whose
  key was revoked retried it every poll interval forever. The credential is
  read once, at construction, and never re-read, so retrying could not clear
  it: the process stayed up, looked healthy, did nothing, and never exited
  non-zero — which meant no supervisor ever restarted it, and restarting is
  exactly what would have picked up the new key. That is the gap the rotation
  grace window of [#472](https://github.com/nuetzliches/croniq/pull/472)
  papered over rather than closed: the window buys propagation time, but at
  its end the same endless loop began.

  Unlike the `403` of #437, the first `401` is not fatal. Rotation hands over
  by installing the new key and giving the old one an expiry (#471), so dying
  on a single rejection would turn a narrow race around that handover into an
  outage. A streak of them is a credential that is simply gone.

  New conformance case `17-poll-401-auth-ceiling.yaml`, green in all five
  runner bindings, plus `max_consecutive_auth_failures` in the case schema.

- **The CLI can authenticate, and manage credentials
  ([#475](https://github.com/nuetzliches/croniq/issues/475)).** `--api-key`
  (env `CRONIQ_API_KEY`) and `--url` (env `CRONIQ_URL`) are global arguments,
  sent as `Authorization: ApiKey <key>`.

  `status`, `list-runners` and `trigger` previously issued naked requests and
  called `.json()` on whatever came back, so against a server with auth
  enabled `croniq trigger` — the documented way to fire a job by hand — failed
  with a serde decode error rather than saying the request was unauthorised.
  Non-2xx responses now map to a message: a 401 without a credential names the
  flag to use, a 401 with one points at revocation and the rotation grace
  window, and a server-supplied `message` (the 409 `env_managed` refusal among
  them) is surfaced verbatim.

  New subcommands, over HTTP so they work against Postgres and remote servers
  the way `croniq init` cannot:

  ```
  croniq api-clients list|create|update|delete
  croniq api-keys   list|create|revoke
  ```

  `croniq api-keys list` marks a key replaced by a rotation as `retiring` and
  shows when it dies; `croniq api-keys revoke` is the break-glass path for a
  leaked credential. `--json` on the listing and create commands makes them
  scriptable.

- **Scoped API clients declared in the environment
  ([#471](https://github.com/nuetzliches/croniq/issues/471)).** A deployment
  can now pin least-privilege machine credentials from configuration alone:

  ```
  CRONIQ_API_CLIENT_RUNNER_KEY=croniq_…
  CRONIQ_API_CLIENT_RUNNER_SCOPES=work:poll,work:ack,work:renew
  CRONIQ_API_CLIENT_PRODUCER_KEY=croniq_…
  CRONIQ_API_CLIENT_PRODUCER_SCOPES=jobs:trigger
  ```

  Boot the stack and both clients exist with those scopes. Previously the only
  credential a deployment could pin by value was the single `admin`-scoped
  `CRONIQ_INIT_API_KEY`, and anything narrower had to be created through the
  API after boot — which inverts the usual ordering (env is rendered first),
  is neither declarative nor idempotent, and requires copying a
  server-generated key back into the deployment. So deployments reused the
  admin key everywhere, which is the opposite of the scoping the API supports.

  `<NAME>` is `[A-Z0-9_]`, lowercased with `_` → `-`, so
  `CRONIQ_API_CLIENT_RUNNER_POLL_KEY` declares `runner-poll`. Every key
  variable takes the `_FILE` form. `CRONIQ_API_KEY` (+ `_SCOPES`) is the short
  form for the `default` client; `CRONIQ_INIT_API_KEY` and
  `CRONIQ_INIT_API_KEY_RECONCILE` keep working as deprecated aliases.

  Scopes are **required** for a named client — omitting them is a boot error,
  not an implicit `admin` — and an unknown scope fails the boot rather than
  producing a credential that authorises nothing and fails at first use.

  Named clients live under `CRONIQ_API_CLIENT_` rather than extending
  `CRONIQ_API_KEY_<NAME>` because the latter is ambiguous: with the key value
  carrying no attribute suffix, `CRONIQ_API_KEY_FOO_SCOPES` could be the
  scopes of `foo` or the key of `foo-scopes`, and it collides with the control
  variables (`CRONIQ_API_KEY_RECONCILE`, `…_ROTATION_GRACE`).

- **`managed_by` on API clients, and the API refuses to fight the
  environment.** A client the environment declares is stored with
  `managed_by: "env"`; `PUT`/`DELETE /v1/api-clients/{id}` and
  `POST /v1/api-keys` for it now return `409 env_managed` with a message
  naming the variable to edit instead. The dashboard shows an `env-managed`
  badge and disables those controls.

  Without this an edit made in the dashboard would survive until the next
  reconcile and then revert, with nothing connecting the two events.

  Ownership never moves silently: a client that already exists as
  `managed_by: "api"` — created in the dashboard, or seeded by
  `croniq init --api-key` — stays API-owned until an operator sets
  `CRONIQ_API_KEY_RECONCILE=1`. Upgrading a deployment whose client names
  collide with new declarations therefore changes nothing on its own.
  Migration `026_api_client_managed_by` defaults every existing row to `api`.

- **Credential reconcile on `SIGHUP` and `POST /v1/admin/reload-config`.**
  The environment of a running process cannot be changed from outside, so a
  direct env var only ever takes effect at boot — but a `_FILE`-backed value
  can be rewritten under a live process, which is what a Kubernetes Secret
  volume or a Vault sidecar does. Both explicit reload triggers now re-read
  the declarations, making a key rotatable without a restart.

  The reload response gained a `credentials` array (one entry per declaration,
  with `created` / `rotated` / `scopes_updated` / `adopted` / `unchanged` /
  `blocked`) and a `credentials_error` field, so a deployment with no
  dashboard can see the result instead of grepping logs. `?dry_run=true`
  reports the same block without writing.

  The `--watch` file watcher deliberately does **not** re-read credentials: it
  fires on every write, including the partial one a secret manager makes
  halfway through replacing a file.

- **`Scope::ALL` / `Scope::is_known`** in `croniq-auth`, for validating scope
  strings that arrive from outside the type system.

- **`GET /v1/api-keys?client_id=…` — list a client's keys
  ([#471](https://github.com/nuetzliches/croniq/issues/471)).** Metadata only
  (`key_id`, `key_prefix`, `created_at`, `expires_at`, `revoked_at`); the key
  hash is never returned. Revoked and expired rows are included, because the
  question the endpoint answers is "which credentials exist and which are
  still live?".

  There was previously no way to enumerate keys at all: the raw value is shown
  once at creation and the `key_id` needed to revoke one was only available in
  that same response. An API-only deployment could therefore neither audit its
  credentials nor revoke a specific key after the fact. Requires
  `api-keys:admin`, bounded by the caller's own scopes; an unknown `client_id`
  is `404` rather than an empty list.

- **`CRONIQ_API_KEY_ROTATION_GRACE` — a handover window on key rotation
  ([#471](https://github.com/nuetzliches/croniq/issues/471)).** When
  `CRONIQ_INIT_API_KEY_RECONCILE=1` rotates the `default` client's key, the
  superseded key is now stamped with `expires_at = now + grace` (default
  `15m`) instead of being revoked outright. It keeps authenticating until the
  deadline, which is visible on the new listing endpoint.

  **Behaviour change.** A boot rotation previously revoked every active key the
  instant the new one was installed. That is a hard cut for every credential
  holder outside the server process: a runner in another container still has
  the old value in memory, and the runner SDK classifies `401` as transient
  (`ClientError::Server`), so it retries every few seconds indefinitely rather
  than exiting for its orchestrator to restart it. Instant revocation did not
  produce a brief blip — it produced a runner that never recovered on its own.
  The grace window covers a Kubernetes secret-volume refresh plus a consumer
  rollout.

  Set `CRONIQ_API_KEY_ROTATION_GRACE=0s` to restore the previous behaviour.
  The window is deliberately *not* the answer to a leaked key: to end one
  immediately, take its `key_id` from `GET /v1/api-keys` and call
  `DELETE /v1/api-keys/{id}`, or rotate with the grace set to `0s`. A
  malformed duration fails the boot rather than falling back to a window the
  operator did not choose, and anything over 24h logs a warning.

  New store method `AuthStore::set_api_key_expiry` backs this (SQLite,
  PostgreSQL, and the Postgres actor handle). It is a plain setter, like
  `revoke_api_key`; the rotation path owns the rule that an existing, earlier
  deadline is never pushed further out, so rotating repeatedly inside one
  window cannot keep the oldest key alive.

### Changed

- The 409 refusal on an env-declared client now states the consequence that
  actually applies to the attempted operation. Minting a key was described as
  being "reverted", when what happens is that the reconciler retires it —
  close enough to sound right and wrong enough to mislead.

- **`CRONIQ_API_KEY_RECONCILE=1` gates changes, not creation.** Creating a
  declared client that does not exist yet is additive — it cannot break a
  working credential — so it happens without the flag. Rotating a key,
  updating scopes and taking ownership all still require it. This is what lets
  "render the env, boot the stack, get two scoped clients" work in one step.

- A client that matches its declaration but is still API-owned is logged at
  `info`, not `warn`. Nothing is broken in that state — the row is merely
  still editable through the API — and warning about it on every boot would
  train operators to ignore the line that does mean something.

### Fixed

- **A declared key that is already another client's live credential is
  reported, not installed
  ([#522](https://github.com/nuetzliches/croniq/issues/522)).**
  [#520](https://github.com/nuetzliches/croniq/issues/520) refuses two
  *declarations* carrying one key value, which settles it when both sides come
  from the environment. It cannot see the other half: the colliding row already
  in the store. `croniq init --api-key` writes one, and so does a client the
  environment has stopped declaring — a reconcile never touches an undeclared
  client, so its key stays live indefinitely. Renaming a declared client by
  editing `CRONIQ_API_CLIENT_PRODUCER_*` into `CRONIQ_API_CLIENT_TRIGGER_*`,
  key value and all, is exactly that shape.

  The reconciler used to install the declaration anyway, landing in the state
  #520 describes from the other direction: two `api_keys` rows, one `key_hash`,
  two clients. The credential then authenticates as whichever row the lookup
  ranks first and carries only that client's scopes — #516 made the winner
  stable rather than correct — and the loser is a client that exists, is
  active, holds the scopes it was declared with, and `403`s.

  Such a declaration now reports the new outcome `conflicted`, names the client
  that already holds the value, and writes nothing: no client created, no key
  rotated, no scopes or ownership changed. Half a declaration would be worse
  than none — a client whose scopes came from the environment and whose
  credential answers as someone else — and for a client that does not exist
  there is nothing to create that could work, since `managed_by: "env"` also
  means `POST /v1/api-keys` refuses to mint it a key of its own.

  Reported rather than fatal, and reported on every pass. The colliding row is
  stored state, so failing the boot would take a server down over a mistake
  made on an earlier day — the objection that ruled out a unique constraint on
  `key_hash` in #516. And an already-collided pair needs no write, so
  `unchanged` was the reconciler's previous answer to the one state only it can
  see. `CRONIQ_API_KEY_RECONCILE=1` makes no difference either way: there is no
  write to gate.

  Only rows that could answer a request count as a collision. A revoked row is
  audit history and a lapsed `expires_at` is the tail of a finished rotation —
  neither ever resolves — so ending a key on one client and declaring its value
  on another still works, which is the fix the message itself suggests. A key
  still inside its rotation grace does count: that window exists precisely
  because the key is still in use.

  Not a gap: `POST /v1/api-keys` cannot be made to collide, deliberately or
  otherwise. It takes a `client_id` and nothing else, and mints the value
  itself.

- **The same key value declared for two API clients is refused at boot
  ([#520](https://github.com/nuetzliches/croniq/issues/520)).**
  `parse_declarations` already guarded two variables naming one client with
  different values; nothing guarded the mirror case — two clients named with
  one value:

  ```
  CRONIQ_API_CLIENT_PRODUCER_KEY=croniq_shared
  CRONIQ_API_CLIENT_PRODUCER_SCOPES=jobs:trigger
  CRONIQ_API_CLIENT_RUNNER_KEY=croniq_shared
  CRONIQ_API_CLIENT_RUNNER_SCOPES=work:poll
  ```

  Both declarations reconciled independently: two clients created, two
  `api_keys` rows carrying the same `key_hash`. Keys resolve by hash, so the
  credential authenticated as exactly one of them and carried only that
  client's scopes — and which one was nobody's decision. Both rows are
  un-revoked, open-ended and share a `created_at`, so
  [#516](https://github.com/nuetzliches/croniq/issues/516)'s ordering had no
  tie to break and the query plan decided. The losing client exists, is active,
  has the scopes it was declared with, and `403`s on its own endpoints with
  nothing in the reconcile output hinting why.

  The declaration is now an error at parse time, naming both variables and both
  clients, so nothing is written and no live credential has to be taken away
  from one side. #516 could not have caught this: both of its fixes are
  per-client, and no ordering repairs a secret that legitimately matches two
  identities.

  `CRONIQ_API_KEY` without `CRONIQ_API_KEY_SCOPES` is still the credential the
  CLI presents rather than a declaration
  ([#502](https://github.com/nuetzliches/croniq/issues/502)), so exporting a
  client's own key on the server host to run `croniq` there is unaffected.
  A key pasted in from a client created through `POST /v1/api-keys` is not
  covered — only one side of that collision is in the environment.

- **A re-declared key that had been revoked is restored, not duplicated
  ([#516](https://github.com/nuetzliches/croniq/issues/516)).**
  `api_keys.key_hash` carries a plain index, not a unique one — a revoked row is
  kept for audit — and `find_api_key_by_hash` selected without an `ORDER BY`. So
  once two rows held one secret, authentication answered from whichever row the
  query planner happened to return, and the same credential was accepted or
  rejected depending on the plan.

  `sync_declared_client` produced exactly that pair. A revoked row did not
  satisfy the declaration, so re-declaring a revoked key — a rotation rolled
  back under `CRONIQ_API_KEY_ROTATION_GRACE=0s`, or one where the outgoing key
  was ended with `DELETE /v1/api-keys/{id}`, which is the documented answer to a
  leak — minted a *second* row for the same secret beside the revoked one.
  [#500](https://github.com/nuetzliches/croniq/issues/500) closed the same hole
  for a merely *dated* row; this was the other half.

  The declared row is now restored instead. `restore_api_key` clears
  `revoked_at` and `expires_at` in one statement — a row can be dated *and*
  revoked, and half a restore is still a key that stops working — so the key
  keeps its `key_id` and there stays one row per secret. The restore then
  retires the key it supersedes, exactly as re-minting did: leaving that out
  would have made a rollback the one way to end up with two live keys.
  `CRONIQ_API_KEY_RECONCILE=1` still gates the write, and the blocked outcome
  now names the restore, so an operator who revoked a value the environment
  still declares reads that instead of watching it reappear.

  `find_api_key_by_hash` is ordered regardless of which path wrote the rows —
  un-revoked before revoked, open-ended before dated, latest deadline, newest
  row — because databases written before this fix already hold duplicates. The
  reconciler ranks candidate rows the same way, so it decides about the row the
  auth path will actually use.

  Deliberately no unique constraint on `key_hash`. It would have to be a
  migration that collapses existing duplicates, i.e. deletes audit rows, and it
  would turn one config mistake — the same key value declared for two clients —
  from a reportable outcome into a write that fails at boot. The ordering makes
  the duplicates that exist harmless; the reconciler no longer makes new ones.

- **Four SDKs now actually reset their poll-loop budgets
  ([#507](https://github.com/nuetzliches/croniq/issues/507),
  [#508](https://github.com/nuetzliches/croniq/issues/508)).** The
  `max_consecutive_auth_failures` note above states that the counter resets on
  a successful poll, and the conflict budget is documented as clearing on any
  non-409 failure. Rust and .NET did both; TypeScript, Go, Python and Java did
  neither:

  - The auth counter survived a successful poll, so a runner that took two
    401s during a rotation race and then polled cleanly for days was killed by
    the next isolated 401 — a lifetime allowance rather than a streak
    detector, which inverts what the budget is for.
  - The new 401 branch returned before reaching the conflict reset, so
    `409, 409, 401, 409` counted as three consecutive conflicts and stopped the
    runner with a conflict error naming a cause that was not the case.

  Case `17-poll-401-auth-ceiling` returns 401 forever, so it never exercised
  either reset — which is why five green bindings meant nothing here. Two
  cases now do: `18-poll-401-budget-resets-on-success` and
  `19-poll-401-clears-conflict-streak`. Both were checked to *fail* against the
  unfixed code, and both end their script with a `500` rather than an empty
  `200`, because a runner loops with no delay on the latter and would satisfy
  any request-count assertion whether the budget reset or not.

- **A removed job no longer reports `croniq_job_overdue` forever
  ([#470](https://github.com/nuetzliches/croniq/issues/470)).** The per-job
  liveness series are now emitted only for jobs the running configuration
  defines.

  Their source, `job_states`, outlives the job that created it — nothing
  deletes a row — and the exporter read straight from the table. So a job
  removed from the Croniqfile months earlier kept emitting
  `croniq_job_overdue{job_key="demo:smoke"} 1` with a `next_fire_at` far in
  the past, which defeats exactly what the metric is for: anyone following the
  documented `croniq_job_overdue == 1` alert got a permanent false positive
  they could only clear with direct SQL against a stopped server. Emitting a
  series for a job the scheduler does not know about is wrong independently of
  whether the row is ever deleted, so the fix is in the exporter rather than in
  a retention policy. A server with no trigger map to consult still emits
  everything — "cannot tell" must not become "emit nothing".

  The rows are deliberately still kept: a job commented out for a week should
  keep its state, and the loader cannot tell "removed" from "temporarily
  absent". It now logs them once at startup, naming the keys, instead of
  leaving them invisible.

- **`DELETE /v1/jobs/{job_key}` clears the job's `job_states` row.** It
  deleted from `trigger_definitions` and `job_definitions` only, so the
  supported deletion route left the scheduling state behind — and with it a
  stale `last_fired_at` / `fire_count` that would resurface if the key were
  ever reused. Best-effort and logged on failure: the definition is already
  gone at that point, and failing the request would report a delete that half
  happened as no delete at all.

- **`dead` executions are reachable by retention when nothing references them
  ([#470](https://github.com/nuetzliches/croniq/issues/470)).** Both
  `server { execution_retention }` and `keep_last` filtered `state <> 'dead'`
  outright, on the documented grounds that per-job `dead_letter { retention }`
  governs them instead. But that retention only ever deletes from
  `dead_letters`; it never touches `executions`. A dead execution that never
  produced a letter, or whose letter had already been purged, therefore had no
  governing retention at all and accumulated forever — the unbounded-history
  growth #344 was introduced to close, still open for one state.

  Both paths now include a `dead` execution when no `dead_letters` row
  references it. One that has a letter is still left to dead-letter retention,
  so the documented split is unchanged where it actually applied.

- **`SIGHUP` no longer rotates credentials when the Croniqfile it accompanies
  is rejected ([#480](https://github.com/nuetzliches/croniq/issues/480)).**
  The signal handler reconciled the environment-declared API clients *before*
  validating the new config, so an operator who edited a key and a schedule
  together and got a syntax error in the schedule still had the old key
  retired: the disruptive half of the reload landed, the half that was supposed
  to accompany it did not. `POST /v1/admin/reload-config` already deliberately
  waits for a successful apply; both triggers now agree. A rejected reload logs
  that the credential half was skipped.

- **`croniq api-keys list` distinguishes an expired key from a retiring one
  ([#483](https://github.com/nuetzliches/croniq/issues/483)).** The `STATE`
  column derived `retiring` from the mere presence of `expires_at`, so a key
  whose grace window had elapsed hours earlier — one the server had been
  answering `401` for ever since — still read as mid-handover, directly beside
  the past timestamp that said otherwise. It now reports `expired` once the
  deadline has passed, using the same strictly-later comparison the auth
  middleware enforces so the two never disagree about the deadline instant
  itself, and the trailing hint explains that state instead of advising a
  revoke nobody needs.

- **A removed job stops being reported by the states API, the watchdog and the
  MCP tool too ([#506](https://github.com/nuetzliches/croniq/issues/506)).**
  #470 stopped the *metrics exporter* emitting series for jobs the
  configuration no longer defines. Three other consumers of the same
  never-deleted `job_states` rows kept doing it:

  - `GET /v1/jobs/states` computed `overdue` from the stored row, so the
    dashboard badged a job removed months ago as permanently stalled.
  - The watchdog's missed-fire sweep dispatched `job_missed_fire` alerts for
    it, and again after every restart — the dedup set is in-memory and
    `next_fire_at` never advances, so it paged someone repeatedly about a job
    that does not exist.
  - The MCP `list_jobs` tool handed an agent the rows verbatim.

  The rule now lives in one type, `LiveJobs`, rather than being restated per
  consumer — chiefly so its fail-open half cannot be got backwards: "cannot
  tell which jobs are live" has to mean "report everything", never "report
  nothing". The watchdog gets the same trigger snapshot the exporter reads,
  not its boot-time DSL job list, since filtering on that would have silenced
  missed-fire alerts for every job registered through the API.

- **Jobs added or removed through the API keep their `croniq_job_*` series in
  step ([#505](https://github.com/nuetzliches/croniq/issues/505)).** The
  phantom-job filter of #470 decides which jobs may emit per-job metrics from
  the shared trigger snapshot — but that snapshot was written only at boot and
  on reload, while `POST /v1/jobs/register` and the other API mutation routes
  reached the scheduler's own map alone. A job registered by a runner at
  startup therefore had *no* `croniq_job_overdue`, `last_fire` or `next_fire`
  series until the next reload, which on a server without `--watch` or a
  `SIGHUP` means indefinitely: an operator's documented
  `croniq_job_overdue == 1` alert silently covered none of their dynamically
  registered jobs. The inverse of the false positive #470 removed.

  The snapshot is now synced where every runtime command already converges, in
  the scheduler task, rather than at each of the six routes that can send one.

- **A store error no longer lets `DELETE /v1/api-clients/{id}` through
  ([#504](https://github.com/nuetzliches/croniq/issues/504)).** The env-managed
  refusal was reached via `if let Ok(Some(client))`, so a transient lock or IO
  failure on the lookup took the same branch as "no such client": the guard was
  skipped, the delete went ahead, and the handler answered `204` — for an
  env-owned credential that only a boot or reload would restore. The lookup and
  the delete now both surface their failure as a `500`, while a genuinely
  absent client stays the `204` it always was.

- **An upgrade no longer fails to boot over env values v0.33.0 tolerated
  ([#503](https://github.com/nuetzliches/croniq/issues/503)).** Two inputs
  became fatal where they had been ignored, so a server that had been running
  fine refused to start after the version bump — and since the scheduler *is*
  the process, every job stopped until someone edited the environment:

  - A `CRONIQ_INIT_API_KEY` that is not a `croniq_` key, e.g. a `changeme`
    left in an old template. v0.33.0 logged "env value ignored" and booted; the
    deprecated spelling does so again.
  - A `CRONIQ_API_CLIENT_*` variable with an unrecognised suffix. Croniq never
    reads those, so refusing to start claimed a whole environment namespace on
    the strength of a variable it has no use for.

  Both are now logged and skipped. Everything that is an actual declaration
  written wrong — a malformed key in a *current* variable, a named client
  without scopes, an unknown scope, one client declared twice — is still fatal,
  because booting past one means running without the credential that was asked
  for. The typo that matters, a misspelled `_SCOPES`, still fails loudly via
  the missing-scopes check.

- **A stale key no longer resurrects a deleted API client
  ([#499](https://github.com/nuetzliches/croniq/issues/499)).** Creating a
  declared client was ungated on the reasoning that it is additive and cannot
  break a working credential. That holds for a client which never existed; it
  does not hold for one an operator deliberately removed. Delete the `default`
  client after a key leak, leave `CRONIQ_INIT_API_KEY=<leaked>` in the
  deployment, and the next boot recreated it — active, `admin`-scoped, keyed
  with the leaked value — where v0.33.0 had logged "only seeds on fresh
  `croniq init`" and done nothing. The recreated row is `managed_by=env`, so
  `DELETE /v1/api-clients/{id}` then answered 409 and the remediation could not
  be repeated through the API at all.

  A declaration now has to say what the client is *for* before it will create
  one: a key with no scopes named rotates an existing client and reports
  `skipped` when there is none. Naming scopes is an unambiguous statement that
  the client should exist, so the one-step "render the env, boot the stack"
  flow is untouched, and `croniq init --api-key` still seeds on a fresh data
  dir — the first-run path does not go through the reconciler.

- **Rolling a key rotation back no longer leaves the key dying on a timer
  ([#500](https://github.com/nuetzliches/croniq/issues/500)).** `needs_key`
  asked only whether a matching key row was un-revoked, never whether it was
  *expiring*. So after rotating A→B and rolling back to A, the reconciler saw
  its declared key present and reported `unchanged` — while A still carried the
  `expires_at` the rotation had stamped on it. Nothing clears one: the store's
  setter took a non-optional timestamp, and a fresh row is only minted when
  `needs_key` is true. Once the grace window elapsed every consumer of the
  declared credential got `401`, permanently, with every reconcile still
  reporting `unchanged`; the only way out was revoking the row by hand so a new
  one would be minted.

  A declared key that is mid-retirement now has its deadline cleared rather
  than a second row minted with the same secret — `api_keys.key_hash` is not
  unique, so a duplicate would leave authentication choosing between the two
  (the lookup is ordered as of #516). Without
  `CRONIQ_API_KEY_RECONCILE=1` nothing is written, but the outcome now says
  what is pending instead of claiming nothing is.

- **`CRONIQ_API_KEY` declares a client only when its scopes are named
  ([#502](https://github.com/nuetzliches/croniq/issues/502)).** The variable has
  two meanings: to the CLI and the SDKs it is the credential to *present* —
  `croniq --api-key` reads it, and the docs tell operators to export it — while
  to the server, new in this cycle, it declared an `admin`-scoped `default`
  client. So exporting a deliberately narrow key on the server host, in order
  to run `croniq` there, created an admin client keyed with it; because keys
  resolve by hash, that same narrow key then authenticated as admin. Creation
  is not gated by `CRONIQ_API_KEY_RECONCILE`, so nothing had to be opted into,
  and v0.33.0 ignored the variable entirely.

  Setting `CRONIQ_API_KEY_SCOPES` is now what makes `CRONIQ_API_KEY` a
  declaration; without it the value is logged as a client credential and
  skipped. The deprecated `CRONIQ_INIT_API_KEY` keeps declaring an `admin`
  client on its own — it has never been a client-side variable, and the demo
  stack and existing deployments rely on it — and setting both spellings still
  declares, so a migration in progress is unaffected.

- **An unset `CRONIQ_API_KEY_SCOPES` no longer re-escalates a narrowed client
  ([#501](https://github.com/nuetzliches/croniq/issues/501)).** v0.33.0's
  reconciler only ever rotated keys. This cycle's also force-syncs scopes — and
  the declaration stored the *implied* admin of a bare `CRONIQ_API_KEY` /
  `CRONIQ_INIT_API_KEY` as if the operator had asked for it. So a `default`
  client narrowed to `jobs:trigger` in the dashboard looked like scope drift,
  and the first boot with the documented legacy rotation pair set put it back
  to full admin, in the granting direction, with a single `warn` as the only
  trace.

  "The environment named no scopes" and "the environment asked for admin" are
  now distinct: a client that does not exist yet is still created with `admin`
  (the back-compat the bare variable has always had), an existing one keeps
  the scopes it has, and an adoption moves ownership without rewriting them.
  Naming scopes explicitly syncs them exactly as before.

- **The `env_managed` refusal names the variable that actually declares the
  client ([#481](https://github.com/nuetzliches/croniq/issues/481)).** Both the
  409 body and the dashboard's hint rebuilt the name as
  `CRONIQ_API_CLIENT_<NAME>_KEY` for every env-owned client. For `default` —
  declared by `CRONIQ_API_KEY`, outside that namespace — the result was
  `CRONIQ_API_CLIENT_DEFAULT_KEY`, a *second* declaration of the same client.
  So an operator who followed the advice did not merely fail to make the edit
  land; they armed a fatal both-declare error for the server's next boot. The
  server now resolves the name against its live environment, which also lets it
  name the deprecated `CRONIQ_INIT_API_KEY` alias when that is what is set.

- **The retention sweep no longer scans `dead_letters` once per candidate row
  ([#485](https://github.com/nuetzliches/croniq/issues/485)).** Reaching
  unreferenced `dead` executions (#470) added a correlated
  `NOT EXISTS (… WHERE dl.execution_id = e.id)` probe to both prune paths, but
  `dead_letters` was indexed by `job_key` and `expires_at` only — never by the
  column that probe joins on. So every 30 s watchdog tick paid a full scan of
  the dead-letter table per candidate execution, worst on exactly the
  installations with a large backlog. Migration `027` adds the index, in both
  backends.

  The predicate itself was copy-pasted eight times — four queries per backend,
  in two dialects, with the comment explaining the rule present in only one of
  them ([#488](https://github.com/nuetzliches/croniq/issues/488)). It is now
  one shared fragment.

- **An out-of-range `CRONIQ_API_KEY_ROTATION_GRACE` is reported, not acted on
  ([#482](https://github.com/nuetzliches/croniq/issues/482)).** The parsed
  second count reached `chrono::Duration::seconds` through a bare `as i64`
  cast. Above `i64::MAX` seconds that wrapped negative, and a negative grace
  makes `now + grace` a moment in the past — so a mistyped value produced the
  exact opposite of the knob's purpose, revoking every superseded key on the
  spot. Between the two limits it panicked at boot instead. Both are now a
  boot error naming the variable.

- **One duration grammar for every knob
  ([#486](https://github.com/nuetzliches/croniq/issues/486)).**
  `CRONIQ_API_KEY_ROTATION_GRACE=1d` was a fatal boot error while
  `server { execution_retention 30d }` a few lines away in the same file was
  fine: the rotation grace went through a second, narrower parser
  (`s`/`m`/`h`/bare) than the `ms`/`s`/`m`/`h`/`d` one every other duration
  uses. Two grammars for the same-looking value is a trap regardless of which
  one is "right", so there is now one — `parse_duration_checked` in
  `croniq-execution` — and the server's seconds-granularity settings adapt it
  rather than reimplement it.

  The shared parser also multiplied its unit factor unchecked, so a large
  `<n>d` wrapped (or panicked in a debug build) instead of being rejected; it
  now reports the overflow. Settings measured in whole seconds — lease TTLs,
  the dedup window, the rotation grace — reject a sub-second value instead of
  truncating `500ms` into a zero-second lease.

- **CI is green on Rust 1.98.** Clippy 1.98 tightened `result_large_err`, which
  now fires on the five `auth_endpoints` handlers returning
  `Result<T, Response>` — all three `-D warnings` clippy gates failed on `main`
  the moment the toolchain rolled from 1.97.1 to 1.98.0, with no code change
  involved. Those handlers return a `Response` because they attach headers on
  failure (clearing the refresh cookie, throttling headers) and a bare
  `StatusCode` cannot carry those; boxing it as clippy suggests would mean
  `Box::new` at 22 error sites to move 128 bytes off a path that already
  allocates a response body. Allowed for that module, with the reasoning
  recorded at the top of the file.

## [0.33.0] - 2026-08-19

### Added

- **Go SDK: a ceiling on consecutive poll conflicts
  ([#466](https://github.com/nuetzliches/croniq/issues/466)).** New
  `WithMaxConsecutivePollConflicts` / `Options.MaxConsecutivePollConflicts`
  (default `3`) budgets consecutive `409 Conflict` responses to
  `POST /v1/work/poll`. On exhaustion `Runner.Run` returns the new
  `*PollInstanceConflictError`, which carries `RunnerID` and
  `ConsecutiveCount` and names the remedy: stop the duplicate process or
  rotate the `runner_id`. The counter resets on a successful poll or on any
  non-409 failure (5xx, network, timeout), which say nothing about instance
  ownership.

  **Behaviour change.** A sustained `409` previously retried forever. One
  conflict is still transient — a deposed instance may win its identity back,
  and conformance case 11 pins that it is retried — but a *streak* of them is
  a duplicate deployment, two processes started with the same fixed
  `runner_id`, and retrying that forever left the misconfiguration behind a
  warning that scrolled past. The runner now exits so the process can fail
  non-zero and reach monitoring. Set the option to `100` to get close to the
  old behaviour.

  The same option landed in the Python, TypeScript and Java SDKs in this
  release (see their changelogs); the Rust and .NET SDKs have had it since
  [#134](https://github.com/nuetzliches/croniq/issues/134) sub-item 1, and
  that asymmetry is what #466 closes. The `403` half was already symmetric
  (#437/#458).

- **Conformance case `16-poll-409-conflict-ceiling.yaml`.** A server answering
  `409` on every poll with `max_consecutive_poll_conflicts: 2`, and a
  `max_count` on the poll expectation so a runner that retries forever fails.
  `runner_config.max_consecutive_poll_conflicts` had been in
  `schema/case-schema.json` since #134 while only .NET implemented it, so no
  case could use it: as of #460/#467 the other four bindings reject a
  schema-legal key they have not implemented, which is the correct behaviour
  and also meant the corpus could not pin this contract until they had the
  option. All five bindings now accept the key and pass the case — the first
  corpus coverage the .NET implementation has had.

- **The dashboard refreshes expired access tokens instead of signing you out.**
  A 401 mid-session now triggers one refresh and one retry of the original
  request; only a refresh that finds no session ends it. Access tokens live an
  hour against a seven-day refresh token, so the previous behaviour dropped
  users at the login screen hourly. Reloads recover the session from the
  refresh cookie, which is why they briefly show a spinner rather than the
  login page.

### Changed

- **A cross-origin dashboard build must acknowledge its weaker token storage.**
  A `SameSite=Strict` cookie cannot reach a dashboard served from a different
  origin than the API, so a `VITE_API_URL` build necessarily keeps the refresh
  token in `localStorage`. `ui/vite.config.ts` now refuses such a build unless
  `VITE_ALLOW_LOCALSTORAGE_REFRESH=1` is set alongside it, so nobody lands in
  that mode as a side effect of pointing the UI at another host. Local
  development is unaffected — `npm run dev` proxies `/v1` through the Vite dev
  server and is therefore same-origin. See `docs/operations.md` → *Where the
  dashboard keeps its tokens*.

### Fixed

- **SSO login no longer ends on a page of raw JSON.** The IdP redirects the
  browser to `GET /v1/auth/oidc/callback`, which answered with a
  `TokenResponse` body — leaving the user looking at JSON while the dashboard
  never received the tokens, and `oidc.post_login_redirect` parsed but never
  used. A browser navigation now gets the refresh cookie and a 302 to
  `post_login_redirect`; a caller that explicitly asks for
  `Accept: application/json` still gets the JSON body. No token ever appears in
  a URL, in browser history, or in a proxy log.

- **An API client's refresh token was minted but never stored, so it could not
  be redeemed** (#463). `POST /v1/api-clients/{id}/tokens` returned a full
  access/refresh pair without writing the `refresh_tokens` row that
  `POST /v1/auth/refresh` looks the presented token up in, so a machine caller
  that saved the token got a 401 the first time it tried to use it — while
  `openapi.yaml` advertised the field without qualification. The endpoint now
  persists the refresh half the way the login and OIDC paths do, and fails the
  request outright if that write fails rather than handing back a credential
  that cannot work.

  This also brings the refresh handler's API-key branch to life for the first
  time: it is reachable only from a `refresh_tokens` row with no `user_id`, and
  nothing had ever created one. Since it had never run, it was missing the
  checks its user-side counterpart has, and gained them here — a refresh now
  re-resolves the owning client on every rotation, so a narrowed scope list
  takes effect on the next refresh, a deactivated client gets a 403, and a
  deleted one gets a 401 instead of rotating into a scope-less token.

  Nothing in the repo consumed the field, so no client behaviour changes; a
  machine credential simply gains the token renewal the endpoint always claimed
  to offer, without needing the issuing admin credential again.

- **`calendar { timezone … }` was accepted, validated, compiled, persisted and
  displayed — and then ignored.** No evaluator ever read it. `Trigger::gate_allows`
  localized calendar gates with the *job's* zone, so a calendar declaring its
  own zone parsed, passed `validate`, survived `compile`, round-tripped through
  `GET /v1/calendars`, showed up in the dashboard, and had no effect whatsoever
  on when the gate opened. #449 deliberately shipped no diagnostic for it
  because the field deserved to work rather than be forbidden; this is that
  work (#450).

  A calendar's rules — `weekly`, `monthly`, `annual`, `dates` **and** `window`
  — are now evaluated on the calendar's own clock, resolved
  `calendar { timezone … }` > `defaults { timezone … }` > UTC. The consulting
  job's zone is deliberately **not** in that chain: a calendar is a named,
  shared resource, so "this holiday calendar is Austrian" has to hold for every
  job that references it. With the job's zone as the fallback, one calendar
  object would denote a different set of instants per consumer, and neither
  `GET /v1/calendars` nor the calendars page could answer "which zone is this
  calendar in?". A job's own times — its wall-clock schedule, its `window`
  directive, `not_before` / `not_after` — keep using the job's zone, unchanged.

  So a New York job firing at 22:00 against a Vienna calendar is asking about
  the *Vienna* day, which at that hour is already tomorrow: Friday 22:00 in New
  York is Saturday 04:00 in Vienna and the gate stays shut. Each zone follows
  its own DST switch too — the two are three weeks apart in spring, and in
  those weeks the same job time lands an hour differently on the calendar's
  clock.

  Gate advancement (#391's O(days-to-opening) jump, not a tick walk) had to
  change shape for this: with the calendar and the trigger `window` on
  different clocks there is no single local timeline to intersect interval sets
  on, since a Vienna 08:00..18:00 projected into New York is not the same
  second-of-day set on every day. Each gate now reports its next opening in its
  own zone and `next_gate_open` advances to the later of the two and re-asks,
  which is the same answer the old intersection gave when the zones coincide.
  `Calendar::allowed_intervals_on`'s date/time factoring stays valid and stays
  pinned — read from inside the calendar's own zone it was always the right
  model. One subtlety is now handled explicitly: resolving a local opening
  during a fall-back's repeated hour picks the occurrence at or after the scan's
  start, because the earlier one would move the scan backwards and stall it.

  Two smaller gaps closed alongside it:

  - `POST` / `PUT /v1/calendars` never validated `timezone` — the one
    timezone-bearing column #426 did not reach. It now answers `400`
    `unknown_timezone` with the same did-you-mean. A row written before this
    check is logged at `WARN` and evaluated in UTC rather than failing the
    calendar, since under `strict_calendars` an error there would pause every
    job consulting it — a worse upgrade than running it in UTC out loud.
  - `croniq validate` now warns about a calendar that has rules but no zone
    from anywhere: *"its rules are interpreted as UTC, not in the zone of the
    jobs that consult it"*. This is the half of #427 that was left unbuilt —
    the `has_timezone` hook that issue computed and discarded was measuring the
    wrong thing only because the runtime ignored the field. A warning, never an
    error; `Croniqfile.example` declares a zone on its calendar, so it stays
    silent there.

  `croniq compile` now prints the **effective** calendar zone (a calendar
  inheriting `defaults { timezone Europe/Vienna }` reports it instead of
  `null`), and the calendars page shows each calendar's effective zone, `UTC`
  when unset. A calendar created through the API is not part of any Croniqfile
  and so does not inherit that file's `defaults { }` — it falls back to UTC,
  which keeps its meaning from shifting when an unrelated file changes.

  Upgrade note: for a deployment where a calendar declares a zone that differs
  from the zone of a job consulting it, this **changes when that job fires** —
  the field now does what it says. Deployments whose calendars declare no zone,
  or where calendar and job zones agree (the usual single-zone Croniqfile), are
  unaffected.

- **The Java conformance suite ran a hardcoded subset of the shared case
  corpus, and silently.** Both Java suites filtered
  `sdks/conformance/cases/` and `sdks/conformance/cases-trigger/` through a
  `SCOPE` allowlist of filenames. A case not named in that set was not run at
  all: no skip was reported, no test appeared in the report, the suite was
  green and CI was green. The allowlist made sense while the Java SDK was
  being built out in stages, but the SDK has been feature-complete against the
  corpus for several releases and the default had the wrong polarity — the
  cost of forgetting was silence rather than a failure. That trap fired twice
  in the last release: cases 13/14 were added and implemented in all five SDKs
  while Java ran neither (#452), and case 15 repeated it (#458). Both were
  caught only by counting the cases by hand against the Gradle output, and
  both were fixed by appending filenames, which left the trap armed.

  The polarity is now inverted. Every YAML in the corpus runs by default, so a
  newly added case is picked up automatically and has to pass. The only escape
  hatch is an `UNSUPPORTED` map of `filename -> reason`, which is deliberately
  expensive to use: an excluded case is reported as a *skipped* test whose
  name carries the reason (Gradle's JUnit XML writer emits a bare `<skipped/>`
  element and drops the abort message, so the reason lives in the display name
  where every report format preserves it), and a dedicated guard test fails
  the suite if an `UNSUPPORTED` entry names a file that is no longer in the
  corpus, so the exclusion list cannot rot back into silence. An empty or
  missing corpus directory is now an error rather than a vacuous pass in both
  suites — previously the trigger suite emitted a green placeholder test when
  it found no cases, which would have hidden a mistyped path completely.
  `UNSUPPORTED` ships empty in both suites: nothing in either corpus is
  inapplicable to Java.

  This immediately surfaced one case the allowlist had been hiding since it
  was added: `04a-cancel-at-max-inflight-1.yaml`, the control-slot polling
  case from #176 that pins cancel delivery to a `max_inflight=1` runner that
  is already at capacity. It was never in `SCOPE` and had never run under
  Java. It passes — the Java SDK implements the contract correctly — but the
  suite had not been proving it. The Java runner suite now executes all 16
  runner cases and all 11 trigger cases.

  Audited the other four bindings for the same defect while here: .NET, Go,
  Python and TypeScript all enumerate the corpus dynamically
  (`Directory.EnumerateFiles`, `os.ReadDir`, `Path.glob`, `readdirSync`) with
  no allowlist anywhere, so all four already ran the full corpus including
  `04a`, and all four fail loudly rather than skipping when they meet a
  handler behavior they do not implement. All five bindings also genuinely
  enforce `max_count` ceilings: each suppresses the wait loop's early exit for
  any case carrying a ceiling assertion and burns the full `duration_max_ms`
  window, so a runner that overshoots after the lower bounds are met is still
  caught. Java was the only binding carrying a case-level allowlist.

- **Every conformance binding silently ignored assertion keys it had not
  implemented** (#460). None of the five bindings rejected a key its own case
  model did not cover: .NET built its YamlDotNet deserializer with
  `IgnoreUnmatchedProperties()`, Go used non-strict `yaml.Unmarshal`, Python and
  Java picked keys out of the parsed map by name, and TypeScript did a bare
  `load(text) as CaseSpec` with no runtime validation at all. An unrecognised
  key was dropped, the case loaded cleanly, and the assertion it carried simply
  was not there by the time the assertion loop ran — a green suite for an
  unenforced contract. This is the failure mode of the Java `SCOPE` allowlist
  (#453) one level down: that one skipped whole *cases* in silence, this one
  skipped individual *assertion keys*.

  All five bindings now fail at load time on a key they do not model, and each
  carries negative tests that provoke the silence at every level a case nests
  (top level, `runner_config`, handler, `server_script` entry, `respond`,
  `expectations`, HTTP expectation, and the trigger-side `request` / `expect` /
  `expect.response`) plus a positive counterweight so a broken fixture cannot
  make those tests pass for the wrong reason. Mechanically: .NET drops
  `IgnoreUnmatchedProperties()`, Go decodes with `KnownFields(true)`, and
  Python, TypeScript and Java assert each node's key set against the vocabulary
  the binding implements.

  This is deliberately **not** JSON-Schema validation inside the bindings, which
  is what the issue suggested. CI already validates the whole corpus against
  `schema/case-schema.json` and `schema/trigger-case-schema.json` — the
  `Conformance YAML schema` job runs `check-jsonschema` in all five SDK
  workflows — and that answers a different question. Schema validation catches a
  key the *schema* does not allow; it cannot catch a schema-legal key a
  *binding* has not implemented, which is precisely the hole #460 was filed for.
  Repeating the schema check in five languages would have added five
  dependencies and left that hole open. The two checks are complementary, and
  the per-binding key sets are expected to lag the schema wherever a capability
  is not universal: `runner_config.max_consecutive_poll_conflicts` is in the
  schema but only the .NET SDK has the option, so a case using it now fails
  loudly in the other four instead of running with it ignored.

  Strictness immediately surfaced a live instance in the Go binding, exactly the
  scenario the issue predicted. `body_absent` — the trigger-case assertion that
  pins the *omission* of unset optionals, so a producer cannot emit a
  `metadata` / `require` / `prefer` / `timeout` / `idempotency_key` field it was
  never given — existed in Go only as a comment in `trigger_spec.go`. Four
  trigger cases declare it (`01-trigger-minimal`, `03-trigger-metadata`,
  `04-trigger-require-prefer`, `05-trigger-timeout`); Go parsed them, dropped
  the key, asserted nothing, and reported green. Go now models and asserts
  `body_absent` against the first matching request, matching the .NET, Python,
  TypeScript and Java semantics, with a test that fails when a listed key is
  present. Java's `CaseLoader` also stopped carrying private copies of
  `loadRoot` and `parseScript` and now routes through `YamlSupport` alongside
  `TriggerCaseLoader`, so the YAML 1.1 `on:` workaround and the script-entry
  vocabulary exist once rather than twice — two copies of a key list being the
  drift this issue is about.

### Security

- **The dashboard's refresh token is out of `localStorage`** (#454). A password
  or SSO login now delivers it as a `croniq_refresh` cookie
  (`HttpOnly; Secure; SameSite=Strict; Path=/v1/auth`) and the access token
  lives in memory only, so neither an XSS nor a compromised npm dependency
  executing at runtime can read the credential that is good for seven days.
  `token_generation` (#431) had already narrowed the access token's blast
  radius, which left the refresh token as the more valuable of the two things
  sitting in `localStorage`.

  The CSRF-free property that motivated the previous design is intact:
  `SameSite=Strict` keeps the cookie off every cross-site request, only
  `POST /v1/auth/refresh` accepts it, and the token it mints lands in a
  response body a foreign page cannot read (CORS is origin-locked as of
  #429/#446). Every other API call still authenticates with an `Authorization`
  header.

  Mechanics worth knowing:

  * Cookie delivery is **opt-in per request** (`"refresh_cookie": true` on
    `/v1/auth/login`, `/v1/auth/login/totp` and
    `/v1/auth/login/enroll/totp/confirm`). Non-browser clients — the CLI, curl,
    the SDKs — are untouched and keep receiving `refresh_token` in the body.
  * A **cookie-sourced refresh never returns `refresh_token` in the body**.
    Without that rule the cookie would buy nothing: a script could POST to the
    refresh endpoint, have the browser attach the `HttpOnly` cookie for it, and
    read the rotated token out of the response.
  * `POST /v1/auth/refresh` and `/v1/auth/logout` now accept the token from the
    cookie when the body carries none; logout revokes it server-side and clears
    the cookie in the same response.
  * `Secure` is set only on positive evidence of HTTPS (`Origin`,
    `X-Forwarded-Proto`, or an `https://` `app_url`) — browsers refuse to send
    a `Secure` cookie over plain HTTP, so guessing would lock operators out
    rather than harden anything.

## [0.32.0] - 2026-08-18

### Added

- **Dependency advisory scanning in CI.** A new `cargo-deny` job in the CI
  workflow checks `Cargo.lock` against the RustSec advisory database and
  enforces the MIT-compatible-licenses rule from `AGENTS.md` on every PR that
  touches Rust files; policy lives in the new `deny.toml` at the repo root.
  The UI job gained an `npm audit --omit=dev --audit-level=high` gate for the
  production dependency tree. Because advisories appear without the code
  changing, a weekly scheduled workflow (`security-audit.yml`) additionally
  scans main's Rust tree and all three npm lockfiles (`ui/`,
  `sdks/typescript/`, `sdks/conformance/bindings/typescript/`) regardless of
  activity. One advisory is ignored with an inline justification:
  RUSTSEC-2023-0071 (Marvin timing sidechannel in `rsa`, via `jsonwebtoken`)
  has no patched release, and Croniq never decrypts attacker-supplied RSA
  ciphertext, which the oracle needs.

### Security

- **Runner SDKs require HTTPS for non-loopback base URLs.** All five runner
  SDKs (.NET, Java, Python, Go, TypeScript) defaulted their base URL to
  `http://localhost:4000` and validated nothing beyond parseability, so an
  operator who kept the documented URL shape and swapped in a real host
  shipped the runner's API key as a cleartext `Authorization` header on every
  poll — roughly every 35 seconds, for the lifetime of the runner, with no
  warning anywhere. Go, Python and TypeScript additionally honour `HTTP_PROXY`
  by default (`http.DefaultTransport`, httpx's `trust_env`, undici), so the
  key also traversed any configured proxy in the clear; and a plaintext base
  URL is the precondition that lets a purely on-path attacker inject a
  redirect or rewrite a poll response.

  Every SDK now validates the base URL where the options are constructed — not
  on the first request — so a misconfiguration fails fast. `https://` is
  always accepted; `http://` is accepted only when the host is loopback
  (`localhost`, `127.0.0.0/8`, `::1`, including the bracketed `[::1]` form),
  which keeps the `http://localhost:4000` quickstart path working untouched;
  any other scheme is rejected outright. A cleartext URL on a non-loopback
  host is refused with a message that names the URL, the reason, and the
  opt-in. That opt-in is explicit and per-SDK-idiomatic — .NET
  `AllowInsecureHttp` (option property, also bindable from
  `Croniq:Runner`/`Croniq:Client`), Java `allowInsecureHttp(true)` on the
  options builder (`croniq.runner.allow-insecure-http` in the Spring starter),
  Python `allow_insecure_http=True`, Go `croniq.WithInsecureHTTP()` (runner
  option and client/trigger-client builder method), TypeScript
  `allowInsecureHttp: true` — and when it is used, the SDK still emits one
  loud startup warning stating that the API key travels in cleartext and is
  readable by anyone on the network path, including HTTP proxies. Both the
  runner client and the producer-side trigger client are covered in every SDK
  that ships both. The Rust runner SDK (`croniq-runner-sdk`) has the same gap
  and is tracked separately.

- **Runner SDKs pass server-supplied identifiers as structured log fields, and
  validate them on ingest
  ([#441](https://github.com/nuetzliches/croniq/issues/441)).** Four of the five
  runner SDKs interpolated `job_key` and `execution_id` directly into log
  *messages* — a TypeScript template literal reading "handler for &lt;jobKey&gt;
  (execution &lt;executionId&gt;) threw", and its Python, .NET and Java
  equivalents. A value containing CRLF
  forged log records; one containing ANSI escapes reached the operator's
  terminal raw. The threat actor is a malicious or compromised Croniq server,
  but not only: in a multi-tenant deployment anyone who can name a job key in
  the Croniqfile controls a string that round-trips to every runner unchanged.
  Impact is audit-trail integrity and terminal spoofing, not code execution.
  Both identifiers now travel as structured fields in Python
  (`logging` `extra=`), TypeScript (the `fields` map), .NET (an `ILogger`
  scope) and Java (SLF4J `MDC`); Go, which already did this via `slog`
  attributes, is unchanged. Where the SDK renders text itself — the TypeScript
  console logger, which wrote `message` verbatim — control characters are now
  escaped before the write, mirroring what Go's built-in `slog` handlers do;
  where the SDK delegates to a host framework, that framework owns rendering
  and the SDK does not escape a second time.
- **Runner SDKs refuse work assignments whose identifiers carry control
  characters, closing an unbounded logger-namespace growth
  ([#441](https://github.com/nuetzliches/croniq/issues/441)).** Every SDK now
  validates `job_key` and `execution_id` on ingest, before either can reach a
  handler, a log record or a telemetry attribute. The `job_key` rule is a
  *denylist*, not an allowlist: it rejects the scalar values a terminal
  interprets rather than prints — C0 (`U+0000`–`U+001F`, covering NUL, CR, LF
  and the ESC that introduces every ANSI sequence), DEL (`U+007F`), and C1
  (`U+0080`–`U+009F`) — bounded to 256 scalar values, and accepts every other
  printable character in any script, interior spaces included. An allowlist
  built from the Croniqfile lexer's unquoted-identifier set would have been
  wrong: `parse_job_key` also accepts a `QuotedString` and then enforces only
  the "two or three colon-separated parts" rule, so `job "billing:monthly
  invoice" { … }` is legal DSL today and `POST /v1/jobs` constrains the key not
  at all — refusing such a key would strand a valid configuration. Execution
  ids, which the server only ever emits as v4 UUIDs, keep a narrow
  `a-z A-Z 0-9 - _ . :` charset bounded to 64 characters. Neither length bound
  existed server-side (both columns are plain `TEXT`), so they are the SDKs'
  own. What the runner does with a refused assignment depends on which field is
  at fault: an unsafe `execution_id` is what would address an ack or renew, so
  there is nothing safe to report and the assignment is dropped; an unsafe
  `job_key` with a valid `execution_id` is acked as a *failure* naming the
  offending field, so the operator gets a dead-lettered execution instead of one
  the stale-claim reaper requeues and every later poll refuses again. This also
  fixes the second-order problem the same values caused: the Python SDK built a
  logger name per job key (`logging.getLogger(f"croniq_runner.job.{job_key}")`)
  and the .NET SDK a logger category (`CreateLogger($"CroniqJob.{jobKey}")`).
  Both caches are permanent and unbounded, so a server delivering many distinct
  keys grew client memory without bound — reachable whenever a catch-all handler
  is registered, since that accepts any key — and let a server place its records
  under a namespace the operator had configured with `propagate=False`, evading
  log filtering. Validation bounds the charset but not the *number* of distinct
  keys, so both SDKs now use a single fixed logger with the job key attached as
  a field instead. Two new conformance cases pin the behaviour across every SDK:
  `13-hostile-identifiers-rejected.yaml` (a `job_key` carrying CRLF and ANSI
  escapes is never dispatched — not even to a catch-all default handler — and
  is acked as a failure, with no lease renewal) and
  `14-hostile-execution-id-dropped.yaml` (an unsafe `execution_id` produces no
  ack at all). In both, the poll loop keeps running.

- **Defence-in-depth: seven hardening gaps closed** (issue #431). None was
  exploitable in the shipped server as configured, but several were guarded by
  exactly one accident of the boot path, which is the reason to close them
  rather than rely on the guard holding.

  *The auth middleware fails closed.* When `ServerState.jwt_config` was `None`,
  `require_auth` injected a synthetic caller carrying the `admin` wildcard, so
  every `require_scope` check passed and the entire REST API plus `/mcp` served
  an anonymous request as admin. The only thing keeping that out of the shipped
  binary was `main.rs` always passing `Some`. It now answers `401` and inserts
  a scope-less context instead, so the safety property can be read off the
  middleware rather than emerging from one call site. `JwtConfig`'s `Default`
  impl — which carried the literal secret `croniq-dev-secret-change-me` — is
  gone in favour of `JwtConfig::new(secret)` and a `for_tests()` constructor
  that generates a random one, making "signed production tokens with a string
  published in this repository" unrepresentable.

  *Postgres connections negotiate TLS.* The driver was handed `NoTls`
  unconditionally, so against a remote database the connection password and
  every row the auth tables return — password hashes, wrapped TOTP secrets,
  API-key hashes — crossed the network in cleartext. The connector is now
  rustls-based (`tokio-postgres-rustls`; no OpenSSL, no C toolchain), with
  libpq-style modes resolved from `sslmode=` in the connection string, then
  `CRONIQ_PG_SSLMODE`, then a default of `require` for a remote host and
  `prefer` for loopback or a unix socket. Certificate verification is always on
  when TLS is used — Croniq's `require` behaves like libpq's `verify-full` —
  with roots from the platform trust store, the Mozilla bundle, and an optional
  PEM file named by `CRONIQ_PG_ROOT_CERT`. **Breaking-ish:** a remote Postgres
  that does not speak TLS, or presents an untrusted certificate, now fails to
  connect where it previously connected in cleartext; the error names both
  escape hatches. Applies only to builds with the off-by-default
  `croniq-store/postgres` feature.

  *`jwt.secret` is restricted on Windows.* The file was written with mode
  `0600` on Unix, but the non-Unix branch was a plain write, so on Windows it
  inherited the data directory's ACL — typically `Users:(RX)` under
  `C:\ProgramData`, readable by every local account. Since that one file both
  signs every token and derives the TOTP at-rest key, it is the file that least
  deserved a permissive ACL. It is now created empty, restricted to the current
  user's SID via `icacls /inheritance:r /grant:r`, and only then filled, so the
  secret never exists on disk under the inherited ACL. A failure to apply the
  ACL aborts startup rather than writing the key unprotected.

  *Shell-runner jobs no longer inherit the runner's environment.*
  `croniq-shell-runner` called `env_clear()` and then re-injected all of
  `std::env::vars()`, so every `runner shell {}` / `runner exec {}` job saw the
  runner process environment — including its own `CRONIQ_API_KEY`. Jobs now
  inherit an allowlist: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`,
  `TZ`, the `LANG`/`LC_*` locale set, and the Windows variables a subprocess
  genuinely cannot start without (`SYSTEMROOT`, `COMSPEC`, `PATHEXT`, `TEMP`,
  `TMP`, `APPDATA`, `PROGRAMFILES`, …). `CRONIQ_*` is never inherited
  implicitly. `CRONIQ_RUNNER_ENV_PASSTHROUGH` widens the list by name, or
  restores blanket inheritance with `*` — which still withholds `CRONIQ_*`,
  because a blunt wildcard must not hand out the runner's credentials.
  **Breaking-ish:** a job that silently relied on an inherited variable
  (`AWS_ACCESS_KEY_ID`, `JAVA_HOME`, a proxy setting) stops seeing it; declare
  it in the job's `env {}` block or add it to the passthrough list.

  *A failed privilege drop refuses to spawn.* In the same file, a `user`
  directive the runner could not honour — a non-numeric value on unix, or any
  value off unix — was logged and ignored, and the job then ran as the runner's
  own user, possibly root. That is strictly more privilege than the job asked
  for, so it is now a hard failure naming the two ways forward: set a numeric
  uid, or drop the directive and run the runner process itself as the desired
  user. Matches the .NET runner SDK's behaviour (#442).

  *The MCP mutation gate denies what it cannot classify.* `check_mutation_scope`
  only inspected bodies that parsed as an object with `method == "tools/call"`;
  a JSON-RPC batch (a top-level array, carrying no `method`) or an unparseable
  body fell straight through the `if let` and reached rmcp without ever meeting
  the `mcp:write` check. Not a confirmed bypass — rmcp 1.5 implements the MCP
  revision that removed batching — but a gate should refuse what it cannot
  read. Both now return `400`. JSON-RPC *responses* to server-initiated
  requests still pass, since they invoke nothing. Tool classification is
  deny-by-default too: croniq-mcp gained a `READ_TOOL_NAMES` list next to
  `MUTATION_TOOL_NAMES`, a `tool_requires_write()` helper that returns `None`
  for anything in neither, and a test asserting the two lists partition the
  router exactly — so a newly added tool fails CI rather than landing in the
  permissive half. The module doc comment, which named 5 mutation tools where
  the list has 17, was corrected.

  *Demo mode cannot be exposed to the network.* `CRONIQ_DEMO_MODE=1` seeds
  `admin`/`demo-admin`, a fixed admin-scoped API key, and (with
  `CRONIQ_DEMO_MFA=1`) the literal recovery code `123456` in all ten slots —
  everything needed to take an instance over is in this repository, so the only
  protection is unreachability. The server now refuses to start in demo mode if
  `--listen` or `--metrics` resolves to a non-loopback address (the default
  `:4000` means `0.0.0.0`), and `docker-compose.yml` publishes its ports to
  `127.0.0.1` instead of every interface. A container must bind `0.0.0.0` for a
  published port to reach it at all, so `docker-entrypoint.sh` sets
  `CRONIQ_DEMO_CONTAINER_BIND=1` and the server warns instead of refusing
  there; for the compose stack the guarantee is the host-side publish.

- **Access tokens no longer survive a password change, reset, or
  deactivation** (issue #431). Access tokens are stateless JWTs valid until
  `exp`, up to an hour. Refresh was correctly blocked after a deactivation — it
  re-checks `is_active` — but every access token minted beforehand kept working
  for the rest of its lifetime, so "I reset the password to lock the attacker
  out" did not actually lock them out for up to an hour. Each user row now
  carries a `token_generation` counter (migration `025`, `BIGINT`/`INTEGER`
  defaulting to `0`), stamped into every access token as a claim and compared
  against the row on each JWT-authenticated request. It is incremented on
  exactly three events — `POST /v1/users/me/change-password`,
  `POST /v1/auth/password-reset/confirm`, and `PATCH /v1/users/{id}` with
  `is_active: false` — and deliberately not on profile or role edits, since
  signing someone out is a real cost and a role change already propagates on
  the next refresh. A deleted user's tokens stop working immediately. The check
  costs one primary-key lookup per JWT-authenticated request, bringing the JWT
  path in line with the API-key and PAT paths, which already did store I/O per
  request; API keys and PATs themselves carry no claim, since both are already
  re-checked against their own revocation columns. Rolling restarts are safe:
  tokens minted by an older binary carry no claim and read as generation `0`,
  which is what every existing row is backfilled to, so the upgrade itself
  signs nobody out.

- **Permissive CORS replaced by an explicit allowlist, and security headers
  added to every response.** The API router applied `CorsLayer::permissive()`
  to every route — `Access-Control-Allow-Origin: *` with any method and any
  header — so any website could read every unauthenticated response
  (`/version`, `/v1/auth/config`, the password-reset and OIDC flows)
  cross-origin. Harmless today because authentication is Bearer-header only
  with no cookies anywhere, but a standing hazard the moment cookie auth
  appears. CORS is now derived from the operator-configured public app URL
  (`server { app_url … }` / `CRONIQ_APP_URL`): when set, exactly that origin
  is allowed, with the methods and headers the dashboard uses
  (`GET`/`POST`/`PUT`/`PATCH`/`DELETE`, `Authorization`, `Content-Type`) and
  never `Allow-Credentials`; when unset — the standard setup, where
  croniq-server serves the SPA itself and everything is same-origin — no CORS
  headers are emitted at all. Deployments that serve the dashboard from a
  different origin (a `VITE_API_URL` build) must set `app_url` for browser
  calls to keep working; non-browser clients are unaffected.

  Every response — API, dashboard, and `/mcp` — additionally carries
  `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer`, and a `Content-Security-Policy` verified
  against the Vite production bundle (`script-src 'self' 'wasm-unsafe-eval'`
  for the DSL wasm bridge, `style-src 'self' 'unsafe-inline'` for React style
  attributes, `connect-src 'self'`, `frame-ancestors 'none'`, `object-src
  'none'`, `base-uri 'self'`). The SPA holds the auth token in JS, so the CSP
  is the main thing limiting the blast radius of any future XSS.
  `Strict-Transport-Security` is deliberately not set — croniq-server does
  not terminate TLS; operators who do should add HSTS at their proxy. See the
  new *HTTP hardening* section in [`docs/operations.md`](docs/operations.md),
  which also documents the standing advice to keep the unauthenticated
  `/metrics` listener on an internal interface.
- **The login surface is hardened against enumeration, guessing, and
  lockout abuse.** Four measures, none of which changes a request or
  response schema apart from the new `429` (issue #428):

  *The second factor now has an attempt limit.* Password login has always
  had an account lockout, but the TOTP step had no equivalent: a caller
  holding a valid password plus an `mfa_token` could try 6-digit codes
  unthrottled for the token's full 5-minute TTL, against the ~3 codes that
  the ±1-step skew window keeps live at any moment. Five failed second
  factors now invalidate the `mfa_token` itself, forcing a fresh password
  login; the budget is per token rather than per account, so it cannot be
  used to lock a victim out of their own second factor. Malformed requests
  (neither code nor recovery code) and server faults do not count against
  it. `mfa_token`s additionally carry a unique `jti` claim so that two
  logins in the same second no longer produce the identical token —
  without it, invalidating one would have followed the user into the next
  attempt.

  *A verified TOTP code can no longer be replayed.* The highest consumed
  30-second time step is recorded per user, and a code from a step at or
  below it is rejected, so a code observed in transit is dead the moment
  it is used rather than staying valid for the rest of its window.
  Recovery codes were already single-use.

  *The username timing oracle is closed.* An unknown username returned
  `401` immediately, before any hashing, while an existing one paid for a
  bcrypt cost-12 verification — a difference an attacker can measure. The
  no-such-user branch now burns one bcrypt verification against a constant
  hash, mirroring the symmetry `password-reset/request` already had with
  its unconditional `202`. A locked account answers the same generic `401`
  as a wrong password too; it previously answered `403`, which confirmed
  the account exists, since only existing accounts can be locked.

  *`POST /v1/auth/login` and `/v1/auth/login/totp` are throttled per source
  address.* The per-account lockout is the right defence against online
  brute force, but on its own it is also a denial-of-service lever: anyone
  who guesses a username — `admin` being the obvious one — could keep that
  account locked with five bad logins every 15 minutes. A self-contained
  in-memory sliding window (30 attempts per 5 minutes, keyed by the socket
  peer address) now answers `429` beyond the budget, complementing rather
  than replacing the lockout. `X-Forwarded-For` is deliberately not
  parsed — it is attacker-controlled on a directly exposed server — so
  deployments behind a reverse proxy see the proxy's address here and
  should throttle at the proxy instead.

- **Password length rules are consistent across every entry point.** User
  create, change-password, password-reset confirm, and invitation accept
  required 8 characters while `croniq init` accepted anything non-empty,
  so the very first admin password could be weaker than any password set
  later. All five now share one constant pair in `croniq-auth`
  (`PASSWORD_MIN_LEN` / `PASSWORD_MAX_BYTES`) instead of four scattered
  literals. The new explicit upper bound of 72 bytes makes bcrypt's silent
  truncation visible: a longer password is refused with a clear message
  rather than quietly having its tail ignored. The demo Docker stack moves
  from `admin/admin` to `admin/demo-admin` to satisfy the same rule — the
  minimum is enforced with no demo-mode exception.

- **Issued credential scopes are bounded by the caller's own scopes.** The
  four endpoints that mint credentials — `POST /v1/users/me/tokens`,
  `POST /v1/api-clients`, `PUT /v1/api-clients/{id}` and `POST /v1/api-keys`,
  plus `POST /v1/api-clients/{id}/tokens` which hands out a client's scopes
  as a JWT — validated only that the caller was allowed to *use* the
  endpoint, not that the scopes being granted were covered by the credential
  presented on the request. A deliberately narrow token was therefore not a
  boundary: it could issue a wider one. All five now reject any scope the
  caller does not itself hold with a 403, via the shared
  `CallerContext::can_grant_scopes` check; `admin` is the wildcard and stays
  unrestricted. A PAT can no longer issue further PATs at all — chaining let
  a token outlive the revocation of the one it came from.
- **Runner identity is bound to the authenticated caller in the work protocol.**
  The work handlers (`POST /v1/work/poll`, `…/ack`, `…/renew`,
  `…/{execution_id}/events`) took the acting `runner_id` from the request body
  and verified only the caller's scope, never that the caller was the runner it
  named. Since `runner_id`s are operator-chosen names, a credential holding a
  `work:*` scope could interfere with another runner's work. Deployments where
  several runners hold their own credentials should upgrade.

  A `runner_id` is now bound to the credential that first uses it
  (first-writer-wins, persisted in the new `runner_identities` table) and every
  work request is checked against that binding. The events endpoint, which is
  addressed by execution, is fenced on the runner that claimed the execution,
  and the completion compare-and-swap now fences on the caller's identity rather
  than on the `runner_id` supplied in the body.
  `DELETE /v1/runners/{id}` releases a binding — the supported way to hand a
  `runner_id` to a different credential.

  Upgrading needs no preparation and does not break deployments that share one
  runner key across many runners: every such runner resolves to the same
  credential, so every check matches. Binding is inert without auth or without a
  store, and `pull_api { runner_identity_binding "off" }` restores the previous
  behaviour. No request or response schema changed; the only new observable is a
  `403` on those four endpoints (and a `503` if the binding lookup itself
  fails). See the README's *Runner identity in the work protocol* section and
  [`docs/operations.md`](docs/operations.md).
- **Redact secrets from the Live Console stream and restrict it to
  admins.** `GET /v1/events/stream` carries the raw server-wide tracing
  feed plus a replay buffer of recent events, but only required
  `executions:read` — a scope every role default hands out, including
  Viewer. It now requires the `admin` scope, matching what the endpoint
  actually exposes; per-execution output is unaffected and stays on
  `executions:read` via `GET /v1/executions/{id}/logs`. The console fan-out
  additionally drops events on secret-bearing tracing targets
  (`croniq::password_reset`, `croniq::email`, `croniq::oidc`) and replaces
  the value of any field named like a credential (`token`, `secret`,
  `password`, `confirm_url`, …) with `[redacted]`. Public identifiers such
  as `job_key` and `runner_id` are untouched.
- **Password-reset links no longer pass through `tracing`.** The
  reset-issued log line keeps its `user_id` / `reset_id` fields but drops
  the confirm URL, which embeds the single-use reset token. Operators
  without a mail transport still get the link to hand over: it is written
  straight to the server's stderr, bypassing the console hub, the event
  ring buffer, and OTLP log export. With a delivering mail transport the
  token is not printed at all. The dashboard hides the Console entry for
  non-admins and explains the 403 when the page is opened directly.
- **Reserved `__` metadata namespace is now enforced on every metadata
  ingress.** The `__`-prefixed metadata namespace belongs to the scheduler and
  the DSL compiler (`__runner_exec`, `__require`, `__prefer`,
  `__max_concurrent`) and runners act on those keys directly.
  `POST /v1/trigger` has always dropped caller-supplied keys in that
  namespace; the MCP `enqueue_job`, `job_trigger` and `create_job` tools and
  `POST /v1/jobs` did not, and forwarded them into the dispatch queue and the
  stored job definition unchanged. All four now apply the same filter, which
  moved into `croniq-config` as the single source of truth
  (`is_reserved_metadata_key`, `strip_reserved_metadata_map`,
  `strip_reserved_metadata_json`), so the namespace stays scheduler-owned no
  matter which API a caller reaches for. Callers keep influencing routing
  through the documented `require` / `prefer` fields; non-reserved metadata is
  unaffected.
- **Dependency advisories fixed by lockfile bumps.** The first cargo-deny run
  surfaced six fixable advisories, all resolved by semver-compatible bumps in
  `Cargo.lock`: `h2` 0.4.14 → 0.4.16 (unbounded empty DATA frames),
  `tokio-postgres` 0.7.17 → 0.7.18 (panic on a short `DataRow`),
  `postgres-protocol` 0.6.11 → 0.6.12 (unbounded SCRAM iteration count and a
  panic decoding malformed `hstore` values — both only exploitable by a
  malicious/untrusted database server), `anyhow` 1.0.102 → 1.0.104 (unsound
  `Error::downcast_mut`), `crossbeam-epoch` 0.9.18 → 0.9.20 (invalid pointer
  dereference in a `fmt::Pointer` impl), and the yanked `spin` 0.9.8 → 0.9.9.
  On the UI side, `npm audit fix` bumped the transitive `nanoid` pin past
  GHSA-2v37-7h3g-55p8 (infinite loop in custom generators with size 0), taking
  `npm audit --omit=dev` in `ui/` to zero findings; the two SDK npm trees were
  already clean.
- **Download verification fails closed.** `install.sh` previously continued
  with an unverified binary — warning only — when the release's `SHA256SUMS`
  could not be fetched or no sha256 tool was present. Both cases are now hard
  errors, with a new `--insecure-skip-verify` flag as the explicit escape
  hatch (e.g. for releases that predate the checksum file). The Dockerfile's
  `wasm-pack` fetch, previously an unverified `curl | tar xz` of a pinned
  version, now downloads to a file and verifies a pinned SHA256 (per build
  arch) before extracting.

- **.NET SDK: the shell-exec handler can be scoped to explicit job keys, and
  its privilege directives fail closed
  ([#442](https://github.com/nuetzliches/croniq/issues/442)).**
  `AddCroniqShellHandler()` registered the shell handler only as the
  catch-all default, so a runner that wanted shell-exec for one job had to
  grant it for every job key the server dispatches. A new
  `AddCroniqShellHandler("deploy:run", …)` overload registers the handler for
  the listed keys only and is now the documented preferred form; the
  parameterless catch-all stays as a deliberate opt-in equivalent to the Rust
  `croniq-shell-runner`. Two silently-unsafe payload fields now fail closed:
  the `user` directive — which .NET cannot honour (no setuid) and which was
  accepted and ignored, running the command as the runner's own user — fails
  the execution with a clear message, and payload-supplied `env` names that
  can hijack process resolution or library loading (`PATH`, `PATHEXT`,
  `COMSPEC`, `LD_PRELOAD`, `LD_LIBRARY_PATH`, `DYLD_*`, `CRONIQ_*`,
  case-insensitive) are rejected unless the new
  `CroniqShellHandlerOptions.AllowUnsafeEnvironment` opt-out is set.

- **SDK hygiene bundle: health-check host disclosure, auth on injected HTTP
  clients, SnakeYAML `SafeConstructor`, dependency scoping
  ([#443](https://github.com/nuetzliches/croniq/issues/443)).** Six
  individually-minor findings from a security review of `sdks/`, none urgent on
  its own, all cheap to close.

  *The .NET health check no longer echoes exception text.* `CroniqRunner`
  passed `ex.Message` from a failed poll into the runner state probe, and
  `CroniqRunnerHealthCheck` rendered it into the result description.
  `HttpRequestException` and `SocketException` messages routinely embed the
  resolved host and port ("No such host is known. (croniq.internal:4000)"), so
  an unauthenticated reader of `/health` learned the internal Croniq hostname.
  No credential was ever exposed — API keys never appear in these messages —
  and the stock ASP.NET Core response writer emits only the aggregate status,
  so this surfaced only behind a custom or dashboard response writer, which is
  common enough to be worth closing. A new `CroniqRunner.DescribePollFailure`
  now derives a fixed category from the exception *type* — `connection failed`,
  `http status <code>`, `poll timed out`, `poll failed` — and only that reaches
  the description; the full `ex.Message` is unchanged in the log line, which is
  operator-only. The probe's property was renamed `LastPollError` →
  `LastPollFailureReason` (both `internal`) so the invariant is readable at the
  type.

  *The Python SDK applies auth per request, so an injected HTTP client keeps
  the configured credential.* `CroniqClient` baked the `Authorization` header
  into the `httpx.AsyncClient` it constructed, which meant passing `http=` — the
  documented path for mTLS, proxies and custom transports — produced a client
  with no credential at all. Against a correct server that fails closed (401,
  then the retry loop), but if the injected client carried its own broader
  `Authorization`, `RunnerOptions.api_key` was silently ignored and the runner
  authenticated as somebody else. `TriggerClient` already did this correctly,
  with a comment explaining why; `CroniqClient` now follows it, applying
  `_auth_headers()` at each of the five call sites, which also means the
  configured credential overrides any header the injected client sets.

  *The Python quickstart reads its key from the environment.* `README.md` and
  the `croniq_runner` / `TriggerClient` docstrings showed
  `api_key="croniq_..."` inline while the Go and TypeScript samples used
  `os.Getenv` / `process.env`; they now use `os.environ["CRONIQ_API_KEY"]` and
  `os.environ["CRONIQ_TRIGGER_KEY"]`, so a copy-paste does not land a literal
  key in source control.

  *The Java conformance harness pins `SafeConstructor`.* `CaseLoader` and
  `YamlSupport` used a bare `new Yaml()`. Not exploitable as shipped —
  SnakeYAML 2.x's default `TagInspector` rejects global tags (the CVE-2022-1471
  fix) and the input is repo-local fixtures — but that safety is a
  version-dependent default, so both now construct
  `new Yaml(new SafeConstructor(new LoaderOptions()))`, which is
  version-independent.

  *The published Go SDK is stdlib-only.* `gopkg.in/yaml.v3` sat in
  `sdks/go/go.mod` although only the conformance harness imported it, so every
  consumer inherited a dependency no importable package could reach — dead
  weight in their module graph and live surface in their advisory scans. The
  harness moved to its own never-published module at `sdks/go/conformance/`
  (added to `go.work`, wired into the CI and release workflows, carrying a
  `replace` that `otel/go.mod` deliberately may not). `sdks/go/go.mod` now has
  an empty `require` block and an empty `go.sum`.

  *The .NET audit suppressions are scoped to the projects that need them.*
  `Directory.Build.props` applied four OpenTelemetry `NuGetAuditSuppress`
  entries to every project in the tree, including `Croniq.Runner.Sdk`, which
  references no OpenTelemetry package — a suppression on a project that cannot
  hit the advisory only degrades that project's audit signal, and would
  silently swallow the same GHSA arriving later through an unrelated
  dependency. The list stays in one place but is now conditioned on a
  `CroniqUsesOpenTelemetry` property that only the OTel SDK project and the
  demo app set.

  The issue's closing suggestion — negative conformance cases for hostile
  server responses — was already delivered as cases 13 and 14 with #441/#452.

### Fixed

- **Runner SDKs treat a `403` on the work endpoints as fatal
  ([#437](https://github.com/nuetzliches/croniq/issues/437)).** Since
  [#436](https://github.com/nuetzliches/croniq/issues/436) bound a runner's
  identity to the authenticated caller, `/v1/work/poll`, `…/ack`, `…/renew`
  and `…/{execution_id}/events` answer `403` when the credential does not own
  the `runner_id` the request names. All six SDKs retried that forever on the
  poll interval — five seconds by default — so a runner fenced out by an
  operator mistake looked *idle* rather than misconfigured: no work arrived,
  nothing crashed, and the only trace was a warning per poll (`debug` in
  Java, i.e. invisible). Unlike the `409` of a duplicate deployment, which
  can resolve itself when the other process exits, a `403` is permanent —
  retrying cannot clear it.

  Every SDK now stops on the first poll `403` with an error naming the
  `runner_id` and the two fixes: give the runner its own `runner_id`, or
  release the existing binding with `DELETE /v1/runners/{id}`. Rust and .NET
  reuse their existing conflict-streak machinery with an effective threshold
  of 1 (`ClientError::WorkOwnershipDenied` / `RunnerOwnershipDeniedException`)
  and leave the `409` counter untouched, since it reports something else. Go
  returns an `*OwnershipDeniedError` from `Runner.Run` after draining;
  Python raises `RunnerOwnershipDeniedError`; TypeScript rejects `run()` with
  `RunnerOwnershipDeniedError`; Java throws `CroniqOwnershipDeniedException`.
  The `409` path is deliberately untouched everywhere — Go's
  `TestRunnerSurvives409PollAndKeepsPolling` still pins retry-forever for it.

  Ack, renew and log-event failures no longer flatten the status either. A
  `403` on any of them is now logged at error level with the same remedy,
  because each has its own visible consequence: an unacked execution stays
  claimed until its lease expires, a refused renew means the lease expires
  mid-handler, and a refused event batch means the execution produces no log
  output at all. The Rust renew loop stopped discarding its result outright
  (`let _ = renew_client.renew(…)`). Renew's `404`/`409` — routine when a
  renew races the runner's own completion, see #438/#447 — stay at debug in
  all six.

  Java additionally needed the status code plumbed out of the wire layer:
  `CroniqClient.ensureSuccess` collapsed every non-2xx into an `IOException`
  whose only record of the status was the message text, so no caller could
  branch without parsing strings. It now throws a typed
  `CroniqHttpException` carrying `statusCode()`, `operation()` and `body()`,
  and the generic poll-failure log moved from `debug` to `warn` to match the
  other five.

  Conformance case `15-poll-403-ownership-fatal.yaml` pins the wire
  behaviour: the mock answers `403` on every poll and the case asserts
  exactly one poll over a two-second window, which a runner retrying on a
  200 ms delay could not satisfy. It runs in all five bindings — the Java
  binding's hardcoded `SCOPE` allowlist was extended (a case missing from it
  is silently skipped with a green suite; that trap is
  [#453](https://github.com/nuetzliches/croniq/issues/453)), and the Java
  binding now also burns the full case window when an expectation carries a
  `max_count`, matching the other four, so ceiling assertions actually hold
  there.

- **`POST /v1/work/renew` is a real per-execution lease
  ([#438](https://github.com/nuetzliches/croniq/issues/438)).** The handler
  accepted a `RenewRequest { runner_id, execution_id }` but never read
  `execution_id`: it only bumped the runner's registry-wide `last_poll_at`, so
  a per-runner heartbeat was wearing a per-execution lease API. Two things
  followed from that. `{"renewed": true}` came back for executions the caller
  did not hold, that had already finished, or that never existed — the
  response asserted a renewal of something the server had not looked at. And
  because the watchdog's stale-claim reaper exempted every claim a live runner
  had listed as inflight, one renew kept the reaper off *all* of that runner's
  claims: a runner genuinely wedged on some executions still looked healthy
  for them as long as its renew timer ticked for one other.

  Renew now verifies the named execution: it must exist (`404` otherwise), be
  `claimed`, and be held by the calling runner (`409` otherwise — a renew that
  races the runner's own completion lands here, which is harmless and never
  retryable). Only then is that one execution's lease refreshed. Leases are
  tracked per execution alongside the runner registry, stamped at dispatch and
  refreshed by both renew and any poll that lists the execution as inflight;
  the reaper's liveness exemption now reads that per-execution record and
  requires it to belong to the claim's own runner, so an execution a runner
  stopped renewing is reaped on schedule while its siblings keep running. The
  runner's liveness heartbeat is still refreshed on a successful renew, since
  a renew does prove the process is alive.

  No request or response schema changed and no runner configuration changes:
  the SDKs already renew once per in-flight execution, which is exactly what
  the endpoint now expects. A renew arriving after its execution finished
  changes from `200` to `409`; all SDKs discard the renew result, so this is
  invisible to handlers (SDK-side logging of it is tracked separately). Lease
  state is in memory and refills from the next poll after a server restart,
  well inside the reaper's grace window. `openapi.yaml` documents the new
  semantics and the `404` / `409` responses; see also *Orphaned claims* in
  [`docs/operations.md`](docs/operations.md).

- **A misconfigured `timezone` is no longer silently ignored
  ([#426](https://github.com/nuetzliches/croniq/issues/426)).** Three related
  silences, all of which changed *when* jobs fired while `validate` stayed
  green:

  *An invalid IANA name.* `timezone Europe/Berln` passed `validate`, survived
  `compile` into the runtime config verbatim, and the loader turned it into
  UTC via `.parse().ok().unwrap_or(chrono_tz::UTC)` — so a one-character typo
  moved every wall-clock fire of the job by the zone's offset, permanently and
  without a log line. Zone names are now resolved in one place
  (`croniq_config::timezone`) which has no UTC fallback: `validate` and
  `compile` report an error with a did-you-mean suggestion
  (`did you mean 'Europe/Berlin'?`), a Croniqfile with an unknown zone fails
  the server load and any reload, and a persisted API schedule carrying one
  loads **paused** with a `config_error` instead of firing in the wrong zone.
  `POST /v1/schedules`, `PUT /v1/schedules/{id}` and `POST /v1/jobs/register`
  reject it up front with `400`.

  *The job-level spelling.* `timezone Europe/Vienna` written as a bare
  directive inside `job { }` was discarded — it only worked in `defaults { }`
  or as a schedule option, even though `defaults { }` accepting the same bare
  keyword is exactly what makes the job body look like it should too. It now
  works, with precedence: schedule option > job-level directive >
  `defaults { }`.

  *Every other unknown job directive.* `validate` inspected only specific job
  directives, so any unrecognised key in a job body was a no-op without a
  diagnostic — the hole [#403](https://github.com/nuetzliches/croniq/issues/403)
  closed for the operator blocks, one level down. Job bodies are now checked
  against the known-key table like every other block, including the sub-block
  names and the `retry` / `dead_letter` bodies. `calendar`, `not_before` and
  `not_after` written in the body get a message naming the schedule line they
  belong on, rather than a did-you-mean.

  **This rejects configurations earlier versions accepted.** A Croniqfile with
  a misspelled zone, or a typo'd/misplaced directive in a job body, now fails
  `validate` and the server load instead of running with the value dropped. Run
  `croniq validate` before upgrading: everything it now reports was already
  being ignored at runtime.

- **`validate` warns when a wall-clock schedule has no timezone
  ([#427](https://github.com/nuetzliches/croniq/issues/427)).** `every day at
  03:00` with no zone anywhere runs at 03:00 **UTC**. That default is
  deliberate and unchanged — croniq never reads the host's `TZ`, so one
  Croniqfile fires at the same instant in dev, staging and prod — but nothing
  said so, and on a non-UTC host the job simply ran an hour or two off what the
  file read, with the offset moving at every DST switch. `validate` now emits a
  warning (not an error, and it does not block a boot) for `every day at …`,
  `every <weekday> at …`, `every <n>th of month at …`, and for a job-level
  `window`, whose gate is likewise evaluated in the job's zone. Interval
  schedules stay quiet — they are zone-independent — and so does `once at …`,
  whose value is parsed as UTC regardless of any declared zone, which makes
  "declare a timezone" the wrong advice there.

  The job detail view now shows the **effective** zone next to `next fire`,
  read off the live trigger rather than the config text, so it is filled in for
  a job that inherits it from `defaults { }` and reads `UTC` for one that
  declares nothing. `GET /v1/jobs/states` carries it as the new nullable
  `timezone` field.

- **.NET SDK: POSIX shell commands reach `sh` verbatim
  ([#442](https://github.com/nuetzliches/croniq/issues/442)).** The shell
  handler interpolated the command into `/bin/sh -c "…"`, escaping `"` but
  not `\`, so a command containing escaped quotes or ending in a backslash
  was corrupted by .NET's re-parse of the `Arguments` string and shell jobs
  failed in hard-to-diagnose ways. The command now travels as a single argv
  entry via `ProcessStartInfo.ArgumentList` — no escaping round-trip,
  matching the Rust shell runner's `sh -c <command>`. The Windows branch
  keeps the raw `cmd.exe /c <command>` pass-through on purpose (`cmd` parses
  the remainder of the line itself; argv-quoting would corrupt it) and is
  pinned by a test.
- **Dead-letter `job_key` filter is bound as a query parameter.** The SQLite
  backend's `list_dead_letters` assembled its `job_key` predicate by
  interpolating the filter value straight into the SQL string, so a value
  containing quote characters altered the shape of the query instead of being
  compared as a literal. `job_key` and `limit` now travel through `?N`
  placeholders, matching the `list_executions` path next to it and the
  Postgres backend, both of which were already parameterised. `limit` is also
  clamped to 1000, as the audit-log listing already did.

## [0.31.0] - 2026-07-27

### Added

- **`--version` on both binaries
  ([#407](https://github.com/nuetzliches/croniq/issues/407)).** Neither
  `croniq` nor `croniq-server` generated the flag, so answering "which
  version is this?" meant starting the server and querying the HTTP API —
  not an option for a pulled-but-not-running image, or when the server
  won't start. Both clap commands now carry `version`, which picks up
  `CARGO_PKG_VERSION` and therefore reports exactly what `GET /version`
  and the MCP handshake do.
- **`doctor` finding for unbounded run history
  ([#405](https://github.com/nuetzliches/croniq/issues/405)).** Retention
  is opt-in by design (an upgrade must never delete history), which means
  the default configuration grows `executions` and `execution_logs` for as
  long as the server lives, and nothing said so. The new
  `retention.unbounded_history` finding fires when neither
  `server { execution_retention }` nor any `keep_last` is configured. It is
  informational and never turns `doctor`'s exit code non-zero — keeping
  history forever is a legitimate choice; the point is that the decision is
  visible.
- **`doctor` finding for undecryptable TOTP secrets
  ([#408](https://github.com/nuetzliches/croniq/issues/408)).**
  `totp.secrets_undecryptable` (critical) counts confirmed TOTP secrets that
  no longer unwrap with the active JWT secret — a precise signal for the
  otherwise near-undiagnosable state described below.
- **Reload warns about boot-only settings
  ([#406](https://github.com/nuetzliches/croniq/issues/406)).** A reload
  re-reads the whole Croniqfile but only applies jobs, calendars, triggers
  and the `policy { }` flags; `server { }`, `pull_api { }` and the rest are
  boot-only and were dropped without a word. That is documented, but the
  reload still *looked* like a full apply — with `--watch` the operator
  edited the file, saw a successful reload, and had no indication that part
  of the edit hadn't landed (worst in container deployments, where a
  config-only change never restarts the process). Each changed boot-only
  setting is now named in a `WARN` with its old and new value, counted in
  the reload summary as `pending_restart`, and returned by
  `POST /v1/admin/reload-config` in a `pending_restart` array. The
  `alerts { }` block is compared by fingerprint rather than by value, so a
  channel's HMAC signing key can't reach the log.

### Changed

- **The server load path runs semantic validation and fails closed
  ([#402](https://github.com/nuetzliches/croniq/issues/402)).**
  `loader::load_file` ran parse → compile → load and never called
  `croniq_config::validate`, so every diagnostic the validator uniquely
  contributes was silently accepted at boot *and* by `croniq-server
  doctor` — which operators use as a pre-deploy gate. A duplicate job key
  dropped one of the jobs (`jobs=2 triggers=1`, exit 0), a job without a
  schedule was never scheduled, an unknown runner type compiled to nothing,
  and the `ephemeral` + `singleton` rejection from #302 applied only to
  `croniq validate`, not to the server that schedules the job. Boot, reload
  and `doctor` now reject these: the server refuses to start (listing every
  error at once), a reload is rejected with the running config left intact,
  and `doctor` reports one critical finding and exits `1`. Calendar rule
  failures and unresolvable `calendar` references stay per-job faults —
  the affected jobs load paused under `policy { strict_calendars }`
  (#361) — so one broken calendar still cannot take the scheduler down.
- **Unknown directives are config errors
  ([#403](https://github.com/nuetzliches/croniq/issues/403)).** Directives
  inside `server { }`, `pull_api { }`, `defaults { }`, `auth { }`,
  `observability { }`, `mcp { }`, `policy { }`, `smtp { }` and `oidc { }`
  (and their sub-block names) were dropped without a diagnostic by both the
  server and `croniq validate`, while a typo one nesting level up — an
  unknown top-level block or calendar rule type — was already a hard parse
  error. A silently ignored setting is hard to notice precisely because
  nothing misbehaves: a mistyped `execution_retention` left run history
  growing forever, and the only signal was a missing line in the boot log.
  Unknown keys now error with a did-you-mean suggestion, or the block's
  known key list when nothing is close.
- **`totp.enforced_without_enrollment` no longer claims a lockout
  ([#409](https://github.com/nuetzliches/croniq/issues/409)).** The finding
  said affected users "are refused at login" and recommended switching
  enforced 2FA **off** to fix it — a security downgrade prompted by an
  incorrect message, and one an operator follows under pressure. Login has
  handed those accounts an inline enrolment token since enforced 2FA
  shipped, so the boot log contained two contradictory warnings in the same
  startup. The finding now describes inline enrolment, drops the
  `required false` remedy (that belongs to the genuine lockout case,
  #408), and is `info` rather than `warning` — it is the expected state
  right after enforcement is switched on. The boot notice and the finding
  share one source of truth and a test asserts they agree.

### Fixed

- **A leftover `pull_api { auth … }` line is no longer silently ignored
  ([#408](https://github.com/nuetzliches/croniq/issues/408)).** #371
  established that the directive's value was used verbatim as the JWT
  signing secret, and 0.29.0 removed it — but that value is also the
  HKDF-SHA256 input for the AES-256-GCM key that wraps stored TOTP secrets
  at rest. Ignoring the line on upgrade therefore falls through to a
  freshly generated `$DATA_DIR/jwt.secret`, silently rotating the wrap key
  and making **every stored TOTP secret undecryptable** — with nothing in
  the boot log to say the secret source had changed. The line is now a
  config error whose message names the migration (move the value to
  `CRONIQ_JWT_SECRET`, then delete the line). On top of that, a failed
  unwrap during login logs a dedicated error naming the likely cause and
  the recovery path instead of discarding the `CryptoError`, and
  `docs/operations.md` documents the coupling and the rotation order.
- **The login page no longer reports every 5xx as "cannot reach server"
  ([#410](https://github.com/nuetzliches/croniq/issues/410)).** A transport
  failure and an HTTP error *response* are opposite situations — the latter
  proves the server was reached and failed internally — but both produced
  "Cannot reach server. Check that the Croniq backend is running.", sending
  the operator to check proxy, DNS and container status while
  `/v1/auth/config` and `/health` stayed green. The concrete case is the
  `500` above. The reachability wording is now reserved for a genuine
  transport error; a `500` reads "Server error during sign-in (HTTP 500) —
  the backend is reachable but failed internally, check the server logs",
  and 502/503/504 name the proxy/upstream layer. Classification moved into
  a unit-tested pure function, which also makes the existing "Invalid
  credentials." branch reachable again (`apiFetch` throws a bare
  `Unauthorized` error for 401, which the old message-prefix check missed).
- **Documented that retention does not shrink the database file
  ([#404](https://github.com/nuetzliches/croniq/issues/404)).**
  `execution_retention` and `keep_last` delete rows, but nothing runs
  `VACUUM` and no migration sets `PRAGMA auto_vacuum`, so on SQLite the
  freed pages are reused and the file stays at its high-water mark. Since
  enabling retention is usually a reaction to "the database got bigger than
  I expected", the reasonable conclusion was that retention wasn't working.
  `docs/operations.md` now states that pruning caps growth without
  returning space to the filesystem, what an explicit `VACUUM` costs (a
  full rewrite under an exclusive lock, roughly the DB size in free space),
  why `auto_vacuum` isn't a drop-in on an existing database, and the
  `VACUUM FULL` equivalent on PostgreSQL.
- **`openapi.yaml` was not valid YAML, and nothing checked it
  ([#412](https://github.com/nuetzliches/croniq/pull/412)).** Two failure
  modes, both from unquoted plain scalars carrying YAML-significant
  punctuation: a `description` containing `": "` made the whole document
  fail to load, and four `{ description: … }` flow mappings contained
  commas, which split the value at the first comma and invented
  null-valued keys — silently truncating
  `{ description: Unknown state, bad code, or invalid ID token }` to
  "Unknown state" while raising no parse error at all. Validating the
  repaired file against OpenAPI 3.1 surfaced 50 further pre-existing
  violations, also fixed: 38 response objects missing the required
  `description`, and 12 path parameters used in URL templates but never
  declared, leaving generators with no name or type to bind. Since the five
  language SDKs are generated from this file, a mis-parse here is a real
  breakage. A new CI job now parses the spec, rejects null-valued keys (the
  precise diagnostic for the comma case, which the schema error does not
  name), and runs full OpenAPI 3.1 validation, with the validator and
  PyYAML versions pinned so an upstream release cannot turn an unrelated PR
  red.
- **Unknown UI routes rendered a blank page
  ([#416](https://github.com/nuetzliches/croniq/pull/416)).** The route
  table had no catch-all, so a path matching nothing made `<Routes>` render
  `null` — a white page with no navigation and no way back, which reads as
  "the app is broken" rather than "wrong URL". A `path="*"` route now sits
  inside `Layout` (and therefore inside `ProtectedRoute`), so an
  authenticated operator keeps the sidebar and gets a link home while a
  logged-out one is bounced to `/login` like anywhere else. `NotFoundPage`
  is imported eagerly rather than lazily — the last-resort fallback should
  not depend on a chunk fetch that could itself fail.

### Security

- **Dependency bumps resolving 11 open Dependabot alerts, all HIGH
  ([#415](https://github.com/nuetzliches/croniq/pull/415),
  [#413](https://github.com/nuetzliches/croniq/pull/413)).**
  `react-router` 7.18 → **8.3.0** (RSC-mode CSRF bypass; the advisory has
  no 7.x backport, so the major bump *is* the fix — Croniq's UI uses the
  declarative API and no RSC, so real exposure was negligible),
  `postcss` → 8.5.18 (path traversal via source-map auto-loading),
  `js-yaml` → 4.3.0 (quadratic CPU consumption via merge-key chains) and
  `brace-expansion` (DoS via exponential expansion) across `ui/` and both
  TypeScript SDK directories, plus `quinn-proto` 0.11.14 → 0.11.16
  (transitive, `Cargo.lock` only). The react-router major was verified
  against the running dev stack before merging — client-side navigation,
  deep links, `useParams`, `useSearchParams` (read and write),
  `useMatch`/`NavLink`, history, and the `ProtectedRoute` redirect — since
  a type-check and a build cannot catch changed runtime routing behaviour.

## [0.30.0] - 2026-07-20

### Added

- **Watchdog recovery counters on `/metrics`
  ([#389](https://github.com/nuetzliches/croniq/issues/389)).** The
  watchdog's recovery actions were visible only as WARN logs and audit
  events, though their frequency is a key operator signal (frequent reaps =
  unstable runner; stranded cancels = jobs deleted with work in flight).
  `/metrics` now emits `croniq_watchdog_requeued_total{reason="dead_runner"
  |"stale_claim"|"reconciled"}`, `croniq_watchdog_cancelled_total{reason=
  "queue_ttl"|"stranded"}`, `croniq_watchdog_sla_missed_total`, and
  `croniq_watchdog_missed_fires_total`. See the new watchdog-metrics
  section in `docs/operations.md`.
- **Takeover audit trail + runner-identity-flapping detection
  ([#374](https://github.com/nuetzliches/croniq/issues/374) follow-up).**
  Every inline takeover (new `instance_id` under an existing `runner_id`)
  now records a `runner.takeover` audit event alongside the existing
  warning. On top of that the server detects takeover ping-pong: the #382
  fencing converges a duplicate deployment to a stable winner only when the
  fenced loser stays exited — under a container restart policy it restarts
  with a fresh `instance_id`, re-takes the identity, and the two processes
  evict each other forever (jobs keep running, so the churn is easy to
  miss). Three or more takeovers of one `runner_id` within 10 minutes now
  log a `runner identity flapping` warning and record a
  `runner.identity_flapping` audit event, throttled to once per window
  while the flapping lasts. Remedy stays the same: give each replica its
  own `runner_id`. See the expanded "Orphaned claims" section in
  `docs/operations.md`.

### Changed

- Removed the vestigial `dead_threshold_secs` parameter from the runner
  registry: `register_or_update_with_ttl` is merged into
  `register_or_update`, since instance takeover no longer depends on a
  dead-threshold (immediate takeover with deposed-instance fencing,
  [#374](https://github.com/nuetzliches/croniq/issues/374)). Internal API
  only; no behaviour change.

### Fixed

- **Calendar-gated jobs no longer wrongly exhaust across a closed gate
  ([#391](https://github.com/nuetzliches/croniq/issues/391)).** A calendar-
  or window-gated trigger now jumps straight to the next gate-open instant
  instead of stepping raw schedule ticks — the old 366-tick walk gave
  `every 1 minute` only a ~6h horizon, so any overnight/weekend gap
  exhausted the trigger and it showed as `overdue`. Trigger restore also
  heals `next_fire_at` values a pre-fix build persisted inside a closed
  gate, so a stale "overdue" never survives a restart.
- **API-registered schedules now get their calendar attached at runtime
  ([#393](https://github.com/nuetzliches/croniq/issues/393)).** Schedules
  created via `POST/PUT /v1/schedules`, `POST /v1/jobs/register`, `/adopt`,
  boot-time DB reconciliation, and hot-reload persisted and displayed a
  `calendar` name but never attached the compiled calendar to the runtime
  trigger, so the job ran **ungated** (fail-open, silently). Calendar names
  are now resolved against the union of DSL and store calendars (DSL wins
  on collision) and the gate attached; an unresolvable reference fails
  closed (trigger paused + `config_error`) under `strict_calendars`,
  matching the DSL path. `POST/PUT /v1/schedules` reject an unknown
  calendar name with 400; editing or deleting a calendar
  (`PUT/DELETE /v1/calendars/{id}`) now propagates to running triggers.
  Also fixes `DELETE /v1/schedules/{id}` never telling the scheduler to
  stop the job (a deleted schedule kept firing until restart).
- **Adopted non-interval jobs survive reload
  ([#395](https://github.com/nuetzliches/croniq/pull/395)).** `adopt` and
  the DSL synth path persisted a job's human-readable schedule *summary*
  (`every 5 minutes`) into `cron_expression`, which nothing could parse
  back — so adopted `daily`/`weekly`/`monthly`/`once` jobs silently
  vanished from the scheduler on the next reload/restart, and the live
  push on adopt sent nothing. Schedules are now persisted as canonical,
  re-parseable DSL and rebuilt for every schedule shape. Hardened the
  lexer against an unbounded token push (OOM) on an unexpected character,
  since the schedule parser now runs on stored data.

## [0.29.0] - 2026-07-18

### Fixed

- **Singleton jobs no longer deadlock on claims orphaned by a fast runner
  restart ([#374](https://github.com/nuetzliches/croniq/issues/374)).** A
  `claimed` execution whose runner process died without going *Dead* in the
  registry (fast redeploy re-registering the same `runner_id` within the
  lease TTL, or a server restart wiping the in-memory registry) was never
  reclaimed by any sweep. For a `singleton` / `max_concurrent` job that one
  stale row saturated the concurrency slot forever: every new fire piled up
  to `max_queue_depth` and the job logged `skipping execution — queue
  overflow` indefinitely. Two changes close this:
  - **Stale-claim reaper** in the watchdog sweep: `claimed` executions whose
    claim age exceeds the job `timeout` (default `5m`) plus a grace window
    (`max(2 × lease_ttl_secs, 120 s)`, i.e. 4 minutes on defaults) are
    flipped back to `queued` (same attempt — an orphaned claim is an infra
    fault and must not burn retry budget or dead-letter a healthy job) and
    re-enqueued, independent of runner liveness. Claims a live runner still
    reports inflight are exempt, so a slow-but-alive handler is never
    double-run. Each reap logs a warning and records an
    `execution.stale_claim_requeued` audit event. Runs after the SLA sweep,
    so a stuck claim still fires its `job_sla_missed` alert before recovery.
  - **Immediate takeover on runner restart**: a new `instance_id` polling
    under an existing `runner_id` now takes the identity over (and the old
    session's claims are requeued) without waiting for the old entry to
    cross the dead threshold — a fresh instance id from the same persisted
    runner id *is* the restart signal. The duplicate-deployment protection
    from #190 is preserved by fencing: the deposed instance id keeps getting
    `409 Conflict` (→ the SDKs' #134 conflict-streak bail-out), so two live
    processes sharing a `runner_id` converge to a last-writer-wins winner
    instead of endlessly evicting each other. Operators running rolling
    deploys with overlap should prefer stop-before-start or distinct
    `runner_id`s — the draining old instance's in-flight claims are requeued
    at takeover and may run twice.

  The previously documented workaround (stop the runner for longer than
  `lease_ttl` so the dead-runner sweep fires) is obsolete; wedged jobs now
  self-heal within one watchdog sweep after `timeout + grace`.

- **Late completions can no longer overwrite a requeued execution
  ([#374](https://github.com/nuetzliches/croniq/issues/374) follow-up).**
  `complete_execution` / `complete_as_dead` had no state guard: a completion
  arriving after the watchdog requeued an orphaned claim (dead-runner sweep,
  stale-claim reaper, or restart takeover) flipped the requeued — possibly
  already re-claimed — row to `completed`/`failed`/`dead` anyway, clobbering
  the re-run's result, dead-lettering a job another runner was healthily
  re-running, and falsely freeing a singleton slot. Both store methods are
  now compare-and-swap (only rows still `claimed`, and only for the runner
  that reported the completion); a late completion is acknowledged but
  ignored with a `late completion ignored` warning — no retry, no dead
  letter, no failure alert. The poll dispatch path additionally drops work
  items whose store claim is refused instead of handing a runner an
  execution it can never legally complete.

- **Store-queued executions can no longer strand outside the work queue
  (#385).** A requeue that flipped a row to `queued` but couldn't rebuild its
  work item (job config unresolvable at that moment) left the row invisible
  forever — nothing re-reads store-queued rows after boot. A new
  queued-reconcile watchdog sweep re-enqueues such rows, and cancels rows
  whose job exists neither in the DSL nor as a stored definition (audit event
  `execution.stranded_queued_cancelled`). `WorkQueue::enqueue` is now
  idempotent per execution id, so concurrent producers can't double-dispatch.

- **Watchdog sweeps list the oldest claims first (#384).** The SLA sweep and
  the stale-claim reaper read claimed executions through a bounded query that
  previously returned newest-first — with more than 500 concurrent claims the
  oldest rows (exactly the hung/orphaned ones both sweeps target) fell
  permanently outside the window. A dedicated `list_claimed_older_than` query
  now returns oldest claim first, so overflow only defers the newest claims
  to a later sweep.

- **Runner status endpoints honor the configured `pull_api.lease_ttl`
  (#383).** `GET /v1/runners`, the runners SSE stream, `/health`, `/metrics`,
  and the MCP status tools derived Online/Stale/Dead from a hardcoded 120 s
  dead-threshold, so with a non-default `lease_ttl` the displayed status
  diverged from the watchdog's actual liveness assessment (e.g. UI "dead"
  while the watchdog still treated the runner as alive). All of them now use
  the configured TTL; the hardcoded helpers are deprecated.

### Removed

- **`pull_api { auth … }` directive** (#371). The directive was never an
  "auth on/off" switch: its value was consumed verbatim as the JWT signing
  secret, so `auth none` merely set the secret to the literal string `none`
  while scope enforcement on `/v1/work/*` stayed on — a runner without a
  seeded key still got `401`. Worse, it only applied at server boot: the CLI
  (`croniq init`, TOTP at-rest encryption) never saw it, so setting it silently
  diverged CLI-side encryption from server-side decryption. The JWT secret is
  now resolved solely from `CRONIQ_JWT_SECRET` or an auto-generated
  `$DATA_DIR/jwt.secret`, shared with the CLI via
  `croniq_auth::jwt_secret::ensure`, so the two always agree. The directive is
  dropped from `Croniqfile.demo` / `Croniqfile.example` and the config
  generator; a lingering `auth …` line in an existing `pull_api` block is now
  silently ignored. Never put a secret in the Croniqfile.

## [0.28.0] - 2026-07-18

### Added

- **Dead-letter policy for API-registered jobs** (closing the documented v1 gap
  from the stale-replay guard). `job_definitions` gains
  `dead_letter_retention`, `dead_letter_operator_hint`, and
  `dead_letter_replay_max_age` (migration 023, all NULL = system default —
  matching the migration-004 pattern for `dead_letter_enabled`), so jobs
  created via `POST /v1/jobs`, `POST /v1/jobs/register`, or the MCP
  `create_job`/`update_job` tools carry the same `dead_letter { … }` policy a
  Croniqfile job declares. The replay endpoint's stale-replay guard
  (`409 stale_replay` unless `force: true`) now applies to API jobs with a
  configured `replay_max_age`; previously it only ever fired for DSL jobs. The
  UI's New/Edit Job dialogs expose the three fields under the dead-letter
  toggle, and the job detail page shows the retention and replay-guard values.

- **Executions carry their original logical fire time (`scheduled_for`)**. Jobs
  whose logic is coupled to their scheduled time (e.g. a monthly report deriving
  the period from "the fire moment − 1 month") previously had no reliable signal:
  `fire_at` was reset to `now + backoff` on every retry and to `now` on
  dead-letter replay, so a run that landed late computed against the wrong
  instant. A new `scheduled_for` timestamp is stamped at the trigger's logical
  fire time and carried unchanged through the entire retry chain and across
  dead-letter replay (`fire_at` keeps its "when this row becomes due" meaning).
  It is persisted (migration 022, backfilled from `fire_at`), returned on the
  `Execution` and `DeadLetter` API objects, and delivered to runners on the
  work-poll assignment (`scheduled_for`, `null` when the server predates the
  field — runners must not fall back to `fire_at`). Manual triggers set it to
  the trigger moment.
- **Stale-replay guard for dead letters (`dead_letter { replay_max_age … }`)**.
  Opt-in: when set, replaying a dead letter whose original `scheduled_for` is
  older than the given duration is refused with `409 stale_replay` (a structured
  body carrying `scheduled_for`, `age_seconds`, and `replay_max_age`) unless the
  request passes `force: true`. Guards against re-running a time-coupled job
  (e.g. a monthly invoice) against the wrong period long after it dead-lettered.
  Applies to `POST /v1/dead-letters/{id}/replay` and the MCP `dlq_retry` tool
  (which gains a `force` flag). No policy set → replay is always allowed (the
  UI still surfaces the age). The in-browser DSL generator emits the field.
- The Dead Letters page now shows each letter's **original scheduled time**, and
  a stale replay prompts a confirm dialog ("originally scheduled X ago — replay
  anyway?") that retries with `force`.
- **All six runner SDKs expose `scheduled_for` on the handler context** (Rust,
  TypeScript `scheduledFor`, Python `scheduled_for`, Go `ScheduledFor`, Java
  `scheduledFor()`, .NET `ScheduledFor`). Handlers can now read the trigger's
  logical fire time — stable across retries and replay — instead of wall-clock
  now, which is what makes a time-coupled job (e.g. a monthly report) correct
  after a late or replayed run. Absent (older server) surfaces as
  `null`/`None`/zero, never a silent fall back to the queue fire time.

### Changed

- **A job whose `calendar` gate does not resolve now fails closed** (issue #361).
  Previously, if a referenced calendar failed to compile — or was not defined —
  the loader dropped it with a `WARN` and the job fired **un-gated**, on exactly
  the days it was configured to skip; both startup and hot-reload reported
  healthy. Such a job is now loaded **paused** with a surfaced reason (an `ERROR`
  log, a `config_error` field on `GET /v1/jobs/states`, a
  `croniq_config_calendar_faults` metric, and a distinct badge in the UI), so it
  cannot fire without its gate. Fixing the calendar and reloading re-arms the job
  automatically. **This changes behavior on upgrade** for deployments that
  currently boot with a broken-but-referenced calendar. To restore the old
  warn-and-skip behavior, set `policy { strict_calendars false }` in the
  Croniqfile — this escape hatch is temporary and will be removed in a future
  release.
- **Dead-letter replay now reuses the job's configured timeout** instead of a
  hard-coded `5m`, and falls back to the job's `runner { require/prefer }` when
  the dead letter's metadata doesn't carry them. Replay also emits a
  `dead_letter.replayed` audit event.

### Fixed

- **`weekday`/`weekend` aliases now work in weekly calendar rules**
  ([#356](https://github.com/nuetzliches/croniq/issues/356)). `croniq fmt` and
  the cron→DSL converter emit the group aliases and `croniq validate` accepted
  them, but the scheduler's calendar compiler did not — a formatted Croniqfile
  failed to load its calendar, and the jobs bound to it lost their gate. The
  parser, the scheduler compiler, and validation now share one argument parser
  (`croniq_config::calendar_args`), so they cannot diverge again;
  `croniq validate` catches bad window/monthly/annual arguments offline, and
  `POST`/`PUT /v1/calendars` rejects rules the loader can't compile. Cosmetic:
  API payloads of DSL-defined calendars show the expanded day names instead of
  the literal alias.
- **Dead-letter replay is atomic.** The replay execution insert and the
  dead-letter removal now happen in a single store transaction. Previously a
  failure between the two separate writes left a `queued` execution that was
  never handed to a runner (it only ran after a restart catch-up) while the
  dead letter stayed replayable — replaying it again duplicated the run. Two
  concurrent replays of the same dead letter can no longer both succeed (the
  loser gets a `404`).
- **A failed execution-row persist no longer enqueues ghost work.** The retry
  path (and `POST /v1/trigger`) enqueued the work item even when writing the
  execution row failed, handing a runner an `execution_id` with no backing
  row — status updates and the final completion targeted a nonexistent
  execution and the run vanished without history. A retry whose row cannot be
  persisted now terminates the chain into a replayable dead letter (when
  dead-lettering is enabled) so it stays operator-visible; a trigger rejects
  with `500` so the caller can retry.
- **`dead_letter { retention 0 }` now actually keeps dead letters forever.**
  The pipeline stamped `expires_at = now`, so the very next purge sweep deleted
  the row — the opposite of the documented "no TTL" semantics. Zero retention
  now persists a `NULL expires_at`, which the sweep deliberately skips.

## [0.27.0] - 2026-07-17

### Added

- **Turn dead-lettering off from the Croniqfile**
  ([#348](https://github.com/nuetzliches/croniq/issues/348)). The execution
  engine already honored a disabled dead-letter policy end-to-end, but the DSL
  had no way to express it — `dead_letter { }` only understood `retention` and
  `operator_hint`, so dead-lettering was effectively always on (30d).
  `dead_letter { enabled false }` now drops an execution that exhausts its
  retries instead of queuing it for triage; usable per job or as a global
  `defaults { dead_letter { enabled false } }` ("off by default, opt in for the
  jobs that actually get triaged"). The in-browser DSL generator emits the
  block, and the job create/edit dialogs gain a "dead-lettering enabled" toggle.
- **Bulk-delete for dead letters**. New `POST /v1/dead-letters/bulk-delete`
  (`dead-letters:write`) removes many at once — an explicit `ids` list, or
  `all: true` (optionally scoped to a `job_key`) to clear the queue — returning
  the number deleted. The Dead Letters page gains a "Clear all" action.

### Changed

- **`defaults { }` `retry` / `dead_letter` blocks now field-merge instead of
  replacing** ([#348](https://github.com/nuetzliches/croniq/issues/348)).
  Previously a job that declared its own `retry` or `dead_letter` block was
  re-parsed from the built-in defaults, silently discarding the `defaults { }`
  values (e.g. a job setting only `operator_hint` reverted `retention` to 30d).
  A job block now overrides only the fields it names and inherits the rest from
  `defaults { }` — consistent with how scalar directives (`timeout`, `timezone`)
  already inherit; a `retry` block with no strategy qualifier keeps the
  inherited strategy. Review any config that relied on the old
  reset-to-default behavior.

## [0.26.0] - 2026-07-16

### Added

- **Execution retention**
  ([#344](https://github.com/nuetzliches/croniq/issues/344)). Terminal
  executions were persisted forever, so run history grew unbounded. Two opt-in
  knobs now cap it, enforced by the existing 30 s watchdog sweep on both the
  SQLite and Postgres backends: a global `server { execution_retention <dur> }`
  age sweep that prunes `completed` / `failed` / `cancelled` executions (and
  their logs) older than the given duration (`30d`, `7d`, `12h`, …), and a
  per-job `keep_last N` cap (settable in `defaults { }` or a `job { }` block)
  that keeps only the newest N terminal executions of a job. `dead` executions
  are excluded from both — their lifecycle stays governed by dead-letter
  retention. Both are disabled by default (history is kept forever) so an
  upgrade never silently deletes run history; deletions run in bounded batches
  to keep SQLite write-lock time short, and `ephemeral` jobs are unaffected
  (their executions are never persisted). New partial indexes on
  `executions(completed_at)` back the prune (migration 021).

## [0.25.0] - 2026-07-16

### Added

- **Global maintenance switch**
  ([#342](https://github.com/nuetzliches/croniq/pull/342)). A manual toggle
  plus an optional scheduled `[start, end)` window freezes job dispatch
  server-wide: running executions finish, scheduled fires are skipped (the
  schedule still advances, so there is no catch-up burst when the window ends),
  and queued work plus triggers accepted during the window resume once it
  clears. Backed by a `maintenance` store singleton (migration 020,
  SQLite/Postgres), gated in the scheduler tick and the runner work-poll, and
  exposed via `GET` (any authenticated caller) / `PUT` (admin only)
  `/v1/maintenance`. The UI adds an admin-only topbar popover and an app-wide
  banner shown to every user while maintenance is active.
- **Entity cross-links across the UI**
  ([#342](https://github.com/nuetzliches/croniq/pull/342)). Reusable
  job/runner/execution links wire the dashboard, jobs, executions, runners,
  dead-letters, alerts, and the command palette together, plus a runner-scoped
  executions filter driven from the URL.
- **The running Croniq version is now shown in the app topbar**, and the topbar
  live indicator reflects real runner-stream (SSE) connectivity. The
  command-palette shortcut badge is platform-aware (`Ctrl K` on Windows/Linux,
  `⌘K` on macOS).

### Fixed

- **Dashboard "runners online" KPI counted zero**
  ([#342](https://github.com/nuetzliches/croniq/pull/342)). The runners SSE
  stream serialized runner status via `Debug` (`"Online"`) instead of serde
  (`"online"`), so once the shared stream fed the app-wide runners cache the
  case-sensitive KPI filter matched nothing. The stream now emits the same
  lowercase status as the REST `/v1/runners` endpoint.

## [0.24.1] - 2026-07-15

### Fixed

- **`croniq fmt` no longer drops the `ephemeral` / `queued` schedule
  modifier** ([#336](https://github.com/nuetzliches/croniq/issues/336)).
  The execution-mode prefix is the semantic source for a job's
  `execution_mode` and takes precedence over the `execution_mode`
  directive and a `defaults` block, so a dropped prefix silently flipped
  an ephemeral job to queued on `fmt -w` — also resetting `catch_up`
  (`none` → `all`) and `max_queue_depth` (`1` → `null`). The formatter
  now emits the prefix, so a round-trip through `fmt` is
  semantics-preserving (`compile` output is unchanged). As part of the
  fix the grammatical singular is kept for an interval count of 1
  (`every 1 minute`, not `every 1 minutes`); that rule is now shared
  across the `fmt`, schedule-summary, and cron-`convert` emitters so they
  can no longer drift.
- **`croniq quickstart` scaffolds the grammatical `every 1 minute`** in
  its template
  ([#339](https://github.com/nuetzliches/croniq/issues/339)), matching
  the formatter output above.

## [0.24.0] - 2026-07-15

### Added

- **`croniq-server` now runs on PostgreSQL at runtime**
  ([#326](https://github.com/nuetzliches/croniq/issues/326)), building on the
  CI-guarded store backend from
  [#298](https://github.com/nuetzliches/croniq/issues/298). Select it with
  `server { db postgres://… }` or the `CRONIQ_DB` env var (env wins). The
  synchronous Postgres driver runs on a dedicated OS thread behind a
  `PgStoreHandle` actor so it never blocks the async runtime, and an
  end-to-end CI job boots the server against a Postgres service container.
  SQLite remains the default.
- **`POST /v1/trigger` now sends a `Retry-After` header on the per-job
  queue-overflow `429`**
  ([#299](https://github.com/nuetzliches/croniq/issues/299),
  [#312](https://github.com/nuetzliches/croniq/issues/312)). Producers — and
  the SDKs, which surface it as `retryAfterMs` — get an explicit backpressure
  hint (seconds) telling them how long to wait before retrying, instead of
  hammering a full queue. Previously the `429` carried no such hint.
- **The DSL generator on the docs site now emits complete, paste-ready
  Croniqfile blocks.** `/generator.html` was extended from bare
  schedule/calendar fragments to full `job` / `calendar` blocks, the
  top-level config blocks (`server`, `pull_api`, `mcp`, `oidc`,
  `observability`, `defaults`, `alerts`), and job options (`runner
  shell`/`exec`, retry, `singleton`/`max_concurrent`, and more)
  ([#324](https://github.com/nuetzliches/croniq/issues/324) and follow-ups).

### Fixed

- **`openapi.yaml` re-synced with the running server.** The spec version now
  tracks the release, and it documents live routes that were missing
  (`GET /v1/tags`, `GET /v1/jobs/states`, `GET /v1/system/diagnostics`,
  `GET /v1/auth/config`, and the `GET /v1/alerts/deliveries` pair) plus the
  `429` backpressure response on `POST /v1/trigger`.

## [0.23.0] - 2026-07-14

### Added

- **Rust SDK: first-class trigger (producer) client
  ([#286](https://github.com/nuetzliches/croniq/issues/286)).** The Rust runner
  SDK (`croniq-runner-sdk`) gains `TriggerClient`
  (`TriggerClient::builder(url).api_key(...).build()`) wrapping
  `POST /v1/trigger`, at parity with the .NET producer client
  ([#277](https://github.com/nuetzliches/croniq/issues/277)):
  `client.trigger(job_key).metadata(...).require(...).prefer(...).timeout(...)
  .idempotency_key(...).send().await` → `TriggerResult { execution_id, queued,
  deduplicated }`. It carries its **own** credentials (`.api_key` /
  `.bearer_token`) — triggering needs the `jobs:trigger`/`admin` scope, distinct
  from the runner's poll key — omits unset optionals (`metadata`, `require`,
  `prefer`, `timeout`, `idempotency_key`) from the request body, forwards
  arbitrary JSON `metadata` verbatim, and surfaces the server's `deduplicated`
  flag (defaulting to `false` for older servers,
  [#279](https://github.com/nuetzliches/croniq/issues/279)). Non-2xx responses
  surface as `TriggerError` — the per-job queue-overflow `429`
  ([#299](https://github.com/nuetzliches/croniq/issues/299)) as a dedicated
  `TriggerError::QueueOverflow` variant, other statuses as
  `TriggerError::Server { status, body }`. A Rust conformance runner is wired to
  the shared producer cases in `sdks/conformance/cases-trigger/`
  ([#287](https://github.com/nuetzliches/croniq/issues/287)) and runs them
  automatically once those cases are present.
- **Java SDK: first-class trigger (producer) client
  ([#285](https://github.com/nuetzliches/croniq/issues/285)).** `CroniqTriggerClient`
  wraps `POST /v1/trigger` for the Java SDK at parity with the .NET client
  ([#277](https://github.com/nuetzliches/croniq/issues/277)). `trigger(...)` takes a
  `job_key` plus optional `metadata`, `require`/`prefer`, `timeout`, and
  `idempotency_key`, and returns `TriggerResult { executionId, queued, deduplicated }`.
  The client carries its own credentials (`CroniqClientOptions` — the
  `jobs:trigger`/`admin` scope, deliberately separate from the runner's poll keys),
  omits unset optional fields from the wire body, defaults `deduplicated` to `false`
  on older servers that omit it, and surfaces non-2xx responses as
  `CroniqTriggerException` — including the per-job queue-overflow `429`
  ([#299](https://github.com/nuetzliches/croniq/issues/299)), distinguished via
  `isQueueOverflow()`. Wired into the Java SDK's conformance runner against the shared
  trigger (producer) cases ([#287](https://github.com/nuetzliches/croniq/issues/287)).

- **Go SDK: first-class trigger (producer) client
  ([#282](https://github.com/nuetzliches/croniq/issues/282)).** The Go SDK
  gains `croniq.TriggerClient` (`NewTriggerClient(...)`) wrapping
  `POST /v1/trigger`, at parity with the .NET producer client
  ([#277](https://github.com/nuetzliches/croniq/issues/277)):
  `Trigger(ctx, *TriggerRequest)` → `TriggerResponse{ExecutionID, Queued,
  Deduplicated}`. It carries its **own** credentials (`WithAPIKey` /
  `WithBearer`) — triggering needs the `jobs:trigger`/`admin` scope, distinct
  from the runner's poll key — omits unset optionals (`metadata`, `require`,
  `prefer`, `timeout`, `idempotency_key`) from the request body, forwards
  arbitrary JSON `metadata` verbatim, surfaces the server's `deduplicated`
  flag (defaulting to `false` for older servers,
  [#279](https://github.com/nuetzliches/croniq/issues/279)), and returns
  non-2xx responses — including the per-job queue-overflow `429`
  ([#299](https://github.com/nuetzliches/croniq/issues/299)) — as a
  `*croniq.ServerError` callers can key off `.Status`. The Go conformance
  binding is wired to the shared producer cases in
  `sdks/conformance/cases-trigger/`
  ([#287](https://github.com/nuetzliches/croniq/issues/287)) and runs them
  automatically once those cases are present.
- **First-class trigger (producer) client for the TypeScript SDK
  ([#284](https://github.com/nuetzliches/croniq/issues/284)).** Brings the
  Node SDK to parity with the .NET producer client
  ([#277](https://github.com/nuetzliches/croniq/issues/277)):
  `createTriggerClient(...)` / `CroniqTriggerClient.trigger(jobKey, { metadata,
  require, prefer, timeout, idempotencyKey })` wraps `POST /v1/trigger` and
  returns `{ executionId, queued, deduplicated }`. It is independent of the
  runner and carries its own `jobs:trigger`-scoped credentials (runner poll
  keys typically lack that scope). Unset optionals are omitted from the JSON
  body; `idempotency_key` drives server-side dedup
  ([#279](https://github.com/nuetzliches/croniq/issues/279)) with a missing
  `deduplicated` flag parsed as `false`; the per-job queue-overflow `429`
  ([#299](https://github.com/nuetzliches/croniq/issues/299)) surfaces as a
  `QueueOverflowError` (subclass of `HttpError`, carrying `retryAfterMs`) so a
  batching producer can back off. The TypeScript conformance binding gains a
  trigger runner that attaches to the shared producer cases
  ([#287](https://github.com/nuetzliches/croniq/issues/287)) as they land.
- **Wire-level trigger (producer) cases in the shared conformance suite
  ([#287](https://github.com/nuetzliches/croniq/issues/287)).** The suite
  previously modelled only the runner (consumer) loop. A new
  `sdks/conformance/cases-trigger/` directory — with its own
  `schema/trigger-case-schema.json` — pins the `POST /v1/trigger` producer
  contract so every SDK's trigger client (#282–#286) validates against one
  language-neutral spec instead of hand-rolled per-SDK tests. Cases cover the
  minimal request (`job_key` only), the full request with snake_case
  serialisation and omission of unset optionals (`metadata`, `require`,
  `prefer`, `timeout`, `idempotency_key`), `ApiKey` auth with the producer's
  own credentials, idempotency dedup (`deduplicated: true` surfaced; a missing
  flag parsed as `false`) and oversized-key rejection, the `TriggerResponse`
  shape (`execution_id`, `queued`, `deduplicated`), non-2xx errors, and the
  per-job queue-overflow `429` from
  [#299](https://github.com/nuetzliches/croniq/issues/299). Producer cases
  live in a separate directory from runner cases so existing consumer-only
  bindings keep passing untouched. CI validates the new cases against the new
  schema across every SDK pipeline.
- **First-class trigger (producer) client for the Python SDK
  ([#283](https://github.com/nuetzliches/croniq/issues/283)).** `croniq_runner`
  now ships `TriggerClient` / `TriggerClientOptions` / `TriggerResult`, wrapping
  `POST /v1/trigger` at parity with the .NET producer client
  ([#277](https://github.com/nuetzliches/croniq/issues/277)):
  `await client.trigger(job_key, metadata=…, require=…, prefer=…, timeout=…,
  idempotency_key=…)`. The client carries its own `jobs:trigger`-scoped
  credentials (independent of the runner), omits unset optionals from the body
  (never `null`), forwards `idempotency_key` for server-side dedup
  ([#279](https://github.com/nuetzliches/croniq/issues/279)) — surfacing
  `deduplicated` and defaulting it to `false` on older servers — and raises on
  non-2xx, including the per-job queue-overflow `429`
  ([#299](https://github.com/nuetzliches/croniq/issues/299)). The Python
  conformance binding is wired up to run the shared trigger cases from
  [#287](https://github.com/nuetzliches/croniq/issues/287).

### Fixed

- **Postgres store backend now compiles and is verified in CI
  ([#298](https://github.com/nuetzliches/croniq/issues/298)).** `PgStore`
  implemented only 5 of the 12 store traits, so
  `cargo build -p croniq-store --features postgres` failed to compile — and
  because no CI job built with `--features postgres`, the regression went
  unnoticed (the backend is advertised in `AGENTS.md` but couldn't be built or
  used). The seven missing traits (`AuthStore`, `JobDefinitionStore`,
  `TriggerDefinitionStore`, `CalendarDefinitionStore`, `DslAdoptionStore`,
  `ExecutionLogStore`, `AlertStore`) are now implemented — mirroring the SQLite
  backend's semantics — together with the matching Postgres schema migrations.
  A new CI job builds the feature, runs clippy on it, and executes an
  integration test against a Postgres service container so the backend can't
  rot again.

## [0.22.3] - 2026-07-14

### Fixed

- **Scheduler `tick` span no longer floods OTLP trace backends
  ([#310](https://github.com/nuetzliches/croniq/issues/310)).** With the `otlp`
  feature and `OTEL_EXPORTER_OTLP_ENDPOINT` set, the scheduler emitted one
  `tick` root span **every second at `INFO`**, unconditionally — pure
  scheduler-heartbeat noise that swamped any persistent trace backend
  (Tempo, Elasticsearch/APM, …) and skewed latency dashboards whether or not a
  job fired. The span is now emitted at `trace`, so it is off under the default
  `info` filter, consistent with the log-side denoise already in place (per-fire
  logs at debug/trace, a throttled `INFO` heartbeat for liveness —
  [#275](https://github.com/nuetzliches/croniq/issues/275)). Operators who want
  the per-tick span opt back in via `RUST_LOG`. Additionally, the OTLP **span**
  layer now carries the same `info`-default level filter (overridable via
  `OTEL_LOG_LEVEL`) that the OTLP log bridge already had: raising `RUST_LOG` for
  local debugging no longer ships every debug/trace span to the collector, so
  OTLP trace volume is decoupled from `RUST_LOG` and future hot-path spans can't
  regress the flood.
- **`POST /v1/trigger` now enforces the per-job queue-overflow cap
  ([#299](https://github.com/nuetzliches/croniq/issues/299)).** The scheduler
  bounds scheduled fires at `max_queue_depth` (per-job override, default 10), but
  the trigger endpoint enqueued directly and skipped the guard — a burst of
  triggers (event storms, client retries, a hot producer) could pile queued
  executions up unbounded for a single job. The endpoint now rejects with
  `429 Too Many Requests` once the per-job queued count is at the cap, checked
  after idempotency dedup (a coalesced trigger enqueues nothing) and before the
  execution row is persisted, so a rejected trigger leaves no orphan row behind.

## [0.22.2] - 2026-07-06

### Fixed

- **`singleton` / `max_concurrent` on an `ephemeral` job is now rejected instead
  of silently no-op'ing ([#302](https://github.com/nuetzliches/croniq/issues/302)).**
  The concurrency guard ([#278](https://github.com/nuetzliches/croniq/issues/278))
  counts persisted in-flight executions in the store, but `ephemeral` jobs
  deliberately do not persist their executions — so `singleton` / `max_concurrent`
  compiled clean yet provided zero overlap protection, a silent footgun for a
  fire-and-forget poll with external side effects. Config validation now errors
  on the combination (whether `ephemeral` comes from a schedule prefix, an
  `execution_mode` directive, or a `defaults {}` block), and the compiler no
  longer stamps the inert `__max_concurrent` metadata onto ephemeral jobs. Use
  `queued` (which persists executions) when a fire-and-forget poll must never
  overlap itself.

## [0.22.1] - 2026-07-06

### Changed

- **`POST /v1/trigger` ignores caller metadata in the reserved `__` namespace.**
  Internal keys (`__runner_exec`, `__require`, `__prefer`, `__max_concurrent`,
  …) are stamped by the scheduler / DSL compiler and consumed directly by
  runners; the trigger endpoint now drops any `__`-prefixed keys from the
  caller's `metadata` instead of merging them over the DSL-compiled values.
  Use the request's `require` / `prefer` fields to influence routing. DSL
  metadata and non-reserved caller keys are unaffected.

## [0.22.0] - 2026-07-06

### Added

- **Per-job concurrency guard: `singleton` / `max_concurrent N`
  ([#278](https://github.com/nuetzliches/croniq/issues/278)).** A runner pool
  could previously run two executions of the SAME job at once — a scheduled
  fire overlapping a still-running previous fire, or an on-demand
  `POST /v1/trigger`. Jobs can now declare `singleton` (shorthand for
  `max_concurrent 1`) or `max_concurrent N` in the Croniqfile; the compiler
  stamps the limit into the job's internal `__max_concurrent` metadata and the
  server enforces it at claim time: an execution of a guarded job is only
  handed to a runner while fewer than N executions of that job are claimed
  (counted from the store, the authoritative in-flight record). Blocked items
  stay queued at their FIFO position — skipped in place, so they neither get
  dropped nor starve other jobs' items behind them — and dispatch as soon as a
  slot frees. Declaring both directives, `max_concurrent 0`, or a non-numeric
  value is a config-validation error.
- **Idempotency keys on `POST /v1/trigger`
  ([#279](https://github.com/nuetzliches/croniq/issues/279)).** Event-driven
  producers operate under at-least-once semantics (event redelivery, client
  retries, concurrent publishers) and could enqueue duplicate executions
  for the same logical event. The trigger request now accepts an optional
  `idempotency_key` (max 200 chars, scoped per `job_key`): a repeat trigger
  carrying the same key coalesces to the existing execution — while that
  execution is still queued/running, or for a configurable window after it
  was created (`pull_api { trigger_dedup_window 10m }`, default 10 minutes)
  — and the response gains a `deduplicated` flag. Dedup is best-effort for
  at-least-once producers, not a strict exactly-once guarantee. Migration
  019 adds the nullable `executions.idempotency_key` column plus a partial
  `(job_key, idempotency_key)` index.
- **UI surfacing for both features
  ([#292](https://github.com/nuetzliches/croniq/pull/292)).** The execution
  detail shows the caller-supplied idempotency key (with copy button) when
  present; the manual Trigger button now reports the queued execution id and
  flags when the server coalesced onto an existing execution; the job
  overview's Routing card gains a Concurrency row (`singleton` pill /
  `max N in flight` / `unbounded`).
- **Ephemeral job dispatches now surface in the scheduler heartbeat
  ([#276](https://github.com/nuetzliches/croniq/pull/276),
  [#275](https://github.com/nuetzliches/croniq/issues/275)).** Ephemeral
  jobs only logged their dispatch at `DEBUG`, so at the default `INFO`
  level they left no server-side trace — an ephemeral job that stopped
  firing looked identical to a healthy one. The periodic scheduler
  heartbeat (`INFO`, ~5 min) now folds in per-job ephemeral dispatch counts
  since the last heartbeat as `ephemeral=[<key>:N, …]`, giving an
  observable liveness signal without per-fire log spam.

## [0.21.0] - 2026-06-22

### Added

- **`execution_mode` on the job scheduling-state API + ephemeral UI cues
  ([#266](https://github.com/nuetzliches/croniq/pull/266),
  [#263](https://github.com/nuetzliches/croniq/issues/263)).**
  `GET /v1/jobs/states` now reports each job's `execution_mode`
  (`queued` / `ephemeral`). The Jobs dashboard shows an **"ephemeral"** badge
  in the list and labels the execution mode in the job detail, and an
  ephemeral job's empty execution history is now explained as expected —
  rather than reading as a stalled or broken job.

### Fixed

- **Ephemeral jobs no longer wedge after a runner restart
  ([#266](https://github.com/nuetzliches/croniq/pull/266), fixes
  [#263](https://github.com/nuetzliches/croniq/issues/263)).** Ephemeral-mode
  jobs stopped firing and sat `overdue` forever once a runner restarted, and
  every ephemeral completion logged `execution not found for completion`. The
  scheduler now tracks dispatched ephemeral execution ids in a self-pruning
  set so a completion is acknowledged as a no-op instead of mis-reported as
  `NotFound`; ephemeral jobs also bypass the queue-depth/quota backpressure
  guards and use replace-latest enqueue (at most one queued item per job), so
  non-persisted work can no longer pile up past the cap and freeze the
  trigger.
- **Quota guard no longer wedges drained queued jobs
  ([#268](https://github.com/nuetzliches/croniq/pull/268)).** The per-job
  quota guard incremented an in-flight counter on every fire but never
  decremented it (no `release()` call path existed), so any persisted job
  stopped firing after `max_parallel` (default 10) fires and sat `overdue`.
  The unconfigurable parallel cap — redundant with the `max_queue_depth`
  overflow guard, which bounds in-flight work from live queue state — was
  removed; the self-healing per-minute trigger rate limit remains.

### Security

- **Dependency bumps resolving open Dependabot alerts
  ([#258](https://github.com/nuetzliches/croniq/pull/258),
  [#265](https://github.com/nuetzliches/croniq/pull/265)).** `vite`
  8.0.14 → 8.0.16 (fixes the `server.fs.deny` Windows alternate-path bypass
  and the launch-editor UNC-path NTLMv2 disclosure), `react-router` → 7.18.0
  (CSRF via PUT/PATCH/DELETE document requests), `js-yaml` → 4.2.0, and
  `@babel/core` → 7.29.7 across the UI and TypeScript SDKs.

## [0.20.1] - 2026-06-15

### Fixed

- **Topbar & control contrast polish
  ([#256](https://github.com/nuetzliches/croniq/pull/256)).** Three UI defects
  spotted in the running app: the `/alerts` and `/console` breadcrumbs
  rendered with a stray leading slash (unmapped routes echoed the raw
  pathname); the ⌘K search-shortcut badge (and search icon) could be squished
  on a narrow topbar; and secondary / ghost buttons plus status badges
  (StatusPill, `<Badge>`, tab counters) had no resting border, washing into
  light backgrounds until hovered. Unmapped routes now degrade to a clean
  Title-Case crumb, the shortcut badge keeps its size, and every button/badge
  keeps a defined edge at rest.

## [0.20.0] - 2026-06-12

### Added

- **`job_missed_fire` liveness alert + per-job fire metrics
  ([#253](https://github.com/nuetzliches/croniq/pull/253)).** A new alert
  trigger fires when a scheduled fire never happens — a job's persisted
  `next_fire_at` goes overdue past the rule's `expected_within` grace while
  the trigger is still active — catching a silently-stalled scheduler that a
  100%-success dashboard would otherwise hide. The watchdog sweep dedups per
  `(rule, job_key, next_fire_at)`. `/metrics` also gains
  `croniq_job_last_fire_timestamp`, `croniq_job_next_fire_timestamp`, and
  `croniq_job_overdue{job_key}` so external monitoring can alert on staleness
  even when the in-process scheduler is wedged and no run failed. The
  dashboard surfaces this too ([#254](https://github.com/nuetzliches/croniq/pull/254)):
  a new `GET /v1/jobs/states` endpoint backs an **"overdue" badge** on the
  Jobs list and a red "overdue" in the job's Next-fire KPI, so a stalled
  scheduler no longer reads as healthy behind `NEXT FIRE: —`.
- **Scheduler supervision + liveness signal
  ([#252](https://github.com/nuetzliches/croniq/pull/252)).** The scheduler
  task is now supervised: if it ever panics or exits, the process logs the
  cause and exits non-zero so the container's `restart:` policy recovers a
  fresh scheduler instead of running on with a silently-dead one. A new
  heartbeat is exposed on `/metrics` as
  `croniq_scheduler_last_tick_timestamp` (gauge) and
  `croniq_scheduler_ticks_total` (counter) so external monitoring can alert
  on a wedged scheduler even while HTTP keeps serving, plus a low-rate INFO
  "scheduler heartbeat — alive" log. Each tick is bounded by a 60 s timeout
  so a hung store/lock is logged and skipped (leaving the liveness metric
  stale) rather than wedging the loop forever.

### Fixed

- **Recurring clock-time schedules survive DST spring-forward
  ([#251](https://github.com/nuetzliches/croniq/pull/251)).** A daily /
  weekday / monthly job whose fire time fell in the spring-forward gap
  (e.g. `every day at 02:30` in `Europe/Berlin` on the last Sunday of
  March) used to exhaust its trigger permanently and silently —
  `next_fire_after` returned `None` for the non-existent wall-clock time.
  The scheduler now rolls a gap time forward to the transition instant and
  picks the earliest occurrence for fall-back ambiguity. An `Exhausted`
  trigger is also now treated as terminal only for non-recurring (`once` /
  `disabled`) schedules: a recurring schedule is re-armed on restart and on
  hot-reload instead of staying dead.

## [0.19.0] - 2026-06-04

### Added

- **SMTP email alert channel
  ([#230](https://github.com/nuetzliches/croniq/pull/239)).** Alerts can
  now be delivered over email. A new `smtp { }` DSL block configures the
  non-secret transport settings (host, port, from, TLS mode), while the
  credentials stay ENV-only via decomposed `CRONIQ_SMTP_USERNAME` /
  `CRONIQ_SMTP_PASSWORD` — they are never read from or written to the
  Croniqfile.
- **Operational alert rule overrides
  ([#231](https://github.com/nuetzliches/croniq/pull/240)).** Operators
  can snooze, disable, or throttle an individual alert rule at runtime
  without editing the DSL. Overrides carry a required operator note and
  an optional expiry; a snooze is just a time-boxed disable. The eval
  path merges overrides over the DSL config (a throttle override
  *replaces* the rule's DSL window rather than taking the min), the
  watchdog auto-clears expired overrides, and stale entries are pruned on
  boot. Writing overrides requires the admin-only `alerts:write` scope.
  Surfaced via `POST /v1/alerts/rules/{name}/{snooze,disable,throttle}`
  and `DELETE /v1/alerts/rules/{name}/override`; `GET /v1/alerts/config`
  now returns active overrides alongside the resolved config.
- **Alert rule overrides in the UI
  ([#242](https://github.com/nuetzliches/croniq/pull/242)).** Admins can
  drive the new override endpoints directly from the Alerts page: each
  rule gains snooze / disable / throttle controls and an active override
  renders inline as a pill with the operator's note. Non-admins see the
  override state read-only.
- **Deep-link from a job's Executions tab to the global Executions view
  ([#242](https://github.com/nuetzliches/croniq/pull/242)).** The per-job
  tab now links to `/executions` pre-filtered by `job_key`. Filters on
  the Executions page are URL-driven (`?state=&job_key=`), so the view is
  shareable and deep-linkable.

### Changed

- **Renamed "Run(s)" to "Execution(s)" across the UI
  ([#242](https://github.com/nuetzliches/croniq/pull/242)).** The data
  model has always called these *executions*; the UI now matches
  everywhere, both in user-facing labels (tabs, empty states, copy) and
  in internal identifiers (`RunBars` → `ExecutionBars`, `RunOutcome` →
  `ExecutionOutcome`, `.run-bars` → `.execution-bars`). Consistency was
  favored over shorter names.

### Fixed

- **OpenAPI timestamp drift + dead-letter job context
  ([#237](https://github.com/nuetzliches/croniq/pull/237)).**

## [0.18.0] - 2026-05-28

### Added

- **Restored CRUD surfaces lost in the operator-console redesign
  ([#228](https://github.com/nuetzliches/croniq/pull/228)).** The #143
  overhaul ported the visual layer but dropped several mutation paths
  that the API still exposed. This release re-wires them against the
  existing hooks; no backend changes.
  - **Jobs page** — the `+` button now opens a *New Job* dialog instead of
    being a no-op; Adopt / Unadopt buttons in the detail header take
    ownership of DSL-managed jobs (mirrors the existing CalendarsPage
    flow); the Schedule tab gains Add / Edit / Delete with a dialog that
    round-trips cron expression, timezone, calendar, window, and the
    enabled flag.
  - **Runners page** — converted to the established `.split` master/detail
    layout with `/runners/:runnerId` deep links. The detail pane shows
    identity, capacity ring, capabilities, tags, the 50 most-recent
    executions filtered by runner_id, and a Remove action — restoring
    the per-runner activity view that disappeared in the redesign.
  - **Executions page** — also converted to `.split` with `/executions/:id`
    routing. The detail pane mounts the existing `ExecutionDetail` +
    `LogsPanel` components, which were written but had no host route.
    Per-execution logs are reachable from the UI again.

### Changed

- **JobRow percentage chip now reports success-rate consistently.** It
  previously mixed failure-rate (red) with success-rate (green) on the
  same column, so a job with one failed run in 14 read as `7%` which
  scanned as a score in the low single digits. The chip now follows the
  same thresholds as the per-job detail header and the dashboard tile
  (100% green, ≥ 90% neutral, < 90% red).
- **Dashboard "Success rate (24h)" tile** picked up the same threshold
  coloring so the dashboard no longer reads identical at 99% and 70%.
- **Topbar breadcrumb** learned `/executions/:id` and `/runners/:id`
  segments (the chrome used to dump a 36-char hex blob in place of the
  page title); long current segments now ellipsize instead of pushing
  the search box off-screen.

### Fixed

- **Long master lists no longer expand the page.** `.split > .master`
  defaulted to `min-height: auto` (the grid-item default), which let the
  flex column grow past its track. Pinning it at `0` makes
  `.master-list { flex: 1; overflow-y: auto }` actually constrain the
  row list. Latent on `/jobs` and `/dead-letters` (short demo data),
  observable on `/executions` as soon as the list exceeded the
  viewport.
- **Removed an unused right-side `Sheet` drawer primitive
  (`ui/components/ui/sheet.tsx`).** The established design template for
  list+detail is the `.split` layout; the Sheet was leftover scaffolding
  that no page rendered.

## [0.17.3] - 2026-05-28

### Changed

- **Official Docker image now ships with the `smtp` cargo feature.** Until
  v0.17.2 the published `ghcr.io/nuetzliches/croniq` image was built with
  `--features croniq-server/otlp` only, so `CRONIQ_SMTP_URL` /
  `CRONIQ_SMTP_FROM` were silently ignored and the NoopSender stayed active
  even when configured — operators had to roll their own image to send
  invitation / password-reset emails. The release Dockerfile now builds with
  `--features croniq-server/otlp,croniq-server/smtp`, so the lettre-backed
  sender is available out of the box. Runtime behaviour is unchanged when
  `CRONIQ_SMTP_URL` is unset: the NoopSender stays active and the API keeps
  returning the token URL in its JSON response, identical to the off-build.
  No code, wire-protocol, or SDK API changes vs v0.17.2.

## [0.17.2] - 2026-05-28

### Fixed

- **Segmented 2FA input now accepts password-manager autofill
  ([#222](https://github.com/nuetzliches/croniq/pull/222)).** Bitwarden /
  1Password / browser autofill drop the full 6-digit code into the first
  box; the input previously truncated it (`maxLength={1}`) and only kept
  the last keystroke, so users saw a single digit in box 1. The first
  box now accepts the full code and multi-digit input is distributed
  across the boxes — same behaviour as paste.

## [0.17.1] - 2026-05-28

### Added

- **Config diagnostics — boot warnings, `doctor`, and endpoint
  ([#215](https://github.com/nuetzliches/croniq/pull/215)).** The server now
  surfaces missing / risky configuration at startup as actionable warnings,
  exposes the same report via `croniq-server doctor` (exits non-zero on
  critical findings, never binds a port), and over an authenticated
  endpoint for operators.
- **Inline TOTP onboarding + segmented 2FA code input
  ([#214](https://github.com/nuetzliches/croniq/pull/214)).** New users can
  enrol TOTP from the login flow itself instead of needing a separate
  Settings detour; the 6-digit input is now a segmented field with paste
  splitting and auto-advance.
- **Boot-time reconciliation of `CRONIQ_INIT_API_KEY`
  ([#217](https://github.com/nuetzliches/croniq/issues/217)).** On every
  start, the server now compares `CRONIQ_INIT_API_KEY` against the stored
  key for client `default` and logs the outcome (match, differs, or no
  default client). Previously the variable was silently ignored once the
  data dir existed, which made orchestrator-driven key rotation fail with
  an unexplained 401. To actually rotate the key from the env var (revoke
  existing active keys, install the new one), additionally set
  `CRONIQ_INIT_API_KEY_RECONCILE=1` — the default is log-only so an
  accidental env change cannot silently revoke a working credential.

### Fixed

- **DSL: `every` now accepts the compact duration form
  ([#216](https://github.com/nuetzliches/croniq/issues/216)).** `every 1m`,
  `every 30s`, `every 2h` are now parsed identically to the verbose
  `every N <unit>` form. Previously they were rejected with
  `expected number, got '1m'`, even though the same compact form was already
  accepted on `timeout` — the asymmetry made the error confusing.
- **Request-derived link base URL + Croniqfile `app_url`
  ([#212](https://github.com/nuetzliches/croniq/pull/212)).** Invitation,
  password-reset, and OIDC login links now derive the base URL from the
  request (`X-Forwarded-Proto`/`X-Forwarded-Host` / `Host`) when neither
  `CRONIQ_APP_URL` nor `server { app_url "…" }` is set, so links work
  behind a reverse proxy with no extra config. The new DSL setting takes
  precedence over the env var.

## [0.17.0] - 2026-05-27

### Added

- **Per-job metrics on the `/metrics` endpoint.** Three new series are
  computed from the executions store on each scrape — no schema change and no
  separately-persisted counters: `croniq_job_executions_total{job_key,state}`
  (terminal-state counter), `croniq_job_duration_seconds{job_key}` (a
  histogram with `_bucket`/`_sum`/`_count`), and
  `croniq_job_last_run_timestamp{job_key}` (gauge). Backed by a new
  `ExecutionStore::job_execution_metrics` aggregate query (one grouped scan).
  The previously planned `croniq_job_log_bytes_total` series remains a
  follow-up.
- **Enforced 2FA + single-request TOTP login
  ([#202](https://github.com/nuetzliches/croniq/pull/202)).** Opt-in
  `auth { totp { required true } }` / `CRONIQ_REQUIRE_TOTP` rejects logins from
  accounts without a confirmed authenticator (surfaced on
  `GET /v1/auth/config`). `POST /v1/auth/login` now accepts an inline `code` /
  `recovery_code` for a single-request login, and `GET /v1/users/me` returns
  `totp_enabled`.

### Fixed

- **Rust runner SDK now aborts the handler on a server-issued cancel.**
  The Rust SDK already polled at capacity so `PollResponse.cancel` arrived
  (issue #176 PR2), but it only logged a warning and let the handler run to
  completion. It now aborts the in-flight handler future for each cancelled
  execution and acks it as `failure` — matching the .NET / Go / Python /
  TypeScript SDKs and conformance cases 04 / 04a.
- **Settings 2FA disable flow
  ([#202](https://github.com/nuetzliches/croniq/pull/202)).** Disabling TOTP
  from Settings sent a 6-digit code where the server expected the account
  password, so it always failed with 401; the UI now sends the password and
  reflects the enabled/disabled state via a new `totp_enabled` field.
- **Invitation / password-reset / OIDC links now honour `CRONIQ_APP_URL`
  ([#205](https://github.com/nuetzliches/croniq/pull/205)).** They previously
  always pointed at `http://localhost:4000`.
- **Revoked personal access tokens are hidden from the token list
  ([#207](https://github.com/nuetzliches/croniq/pull/207)).** A revoked PAT
  looked identical to a live one in Settings; auth already rejects revoked PATs
  and the audit log keeps the revocation record.
- **Live Console filtering + light-mode readability
  ([#203](https://github.com/nuetzliches/croniq/pull/203)).** Level chips now
  filter client-side (instant toggle, no stream teardown) and the event tail
  stays a dark terminal in light mode.

### Security

- **`croniq init` / `quickstart` no longer leak secrets to a non-interactive
  stdout.** Both commands printed the seeded API key and the generated admin
  password straight to stdout, so piping the output into a log (Docker /
  systemd journal, CI runs, `tee init.log`) left those credentials in
  plaintext on persistent storage. They are now revealed inline only when
  stdout is a terminal; when stdout is redirected they are written to
  `$DATA_DIR/initial-credentials` (mode 0600 on Unix) and only the path is
  printed — the shape `kubeadm init` uses for `admin.conf`. A new
  `--print-secrets` flag forces the inline reveal for scripted setups that
  intentionally capture stdout. Closes the CodeQL `rust/cleartext-logging`
  sharp edge that was tracked in the roadmap.

## [0.16.0] - 2026-05-26

### Added

- **Live Console: tail server tracing events in real time from the
  dashboard ([#141](https://github.com/nuetzliches/croniq/issues/141)).**
  New `/console` route in the UI streams every server-side tracing
  event (filtered by the operator's `RUST_LOG`) as soon as it's
  emitted. Level chips (debug/info/warn/error) toggle the SSE
  subscription server-side; a substring search runs locally over
  message/target/structured-field values. Sticky auto-scroll with
  scroll-lock, Pause/Resume (buffers without dropping), Clear, Copy,
  and Download `.ndjson` actions cover the common operator workflows.
  Backed by a new `GET /v1/events/stream` SSE endpoint and an
  in-process `ConsoleHub` (bounded 1000-entry ring buffer +
  `tokio::sync::broadcast` channel). Required scope:
  `executions:read`. Stream-open is audited as `console.opened`. The
  hub honours `RUST_LOG` via an explicit per-layer `EnvFilter` so a
  server started with `RUST_LOG=info` does not pump debug events into
  the dashboard. Persistent long-term log search is intentionally
  out of scope — use OTLP for that; the ring buffer exists to give a
  freshly opened dashboard ~1 min of backfill before the live tail.

- **Server routes admin-issued cancels to runners via `PollResponse.cancel`
  ([#176](https://github.com/nuetzliches/croniq/issues/176)).** Closes the
  long-standing gap where the wire contract had a `cancel` field but the
  server never populated it. Two-PR landing:
  - **Server side (PR-1 of 2,
    [#193](https://github.com/nuetzliches/croniq/pull/193)):** new
    `POST /v1/executions/{id}/cancel` endpoint. Queued executions
    flip directly to `cancelled` in the store; claimed (in-flight)
    executions are flipped AND pushed onto the owning runner's
    in-memory cancel queue, delivered on its next poll. Idempotent
    on already-cancelled (returns 200), 409 on terminal states
    (`completed`/`failed`/`dead`). New `executions:cancel` scope —
    granted to Operator by default; admin's wildcard covers it.
    Cancel issuance is audited as `execution.cancelled`. The
    Executions page in the dashboard gets a per-row Cancel button
    for `queued`/`claimed` rows.
  - **SDK side (PR-2 of 2,
    [#197](https://github.com/nuetzliches/croniq/pull/197)):**
    every SDK now keeps polling while at capacity, sending its
    current inflight list, so the server can deliver cancels via
    `PollResponse.cancel`. Before this, the SDKs' `sleep
    (capacity_backoff)` branch suppressed polling and a
    `max_inflight=1` runner could never receive a cancel until the
    handler finished naturally. The server's poll handler returns
    immediately on capacity=0 (no long-poll), so each at-capacity
    poll round-trips through `capacity_backoff` (default 500 ms in
    .NET/Go/Python/TS/Java; **now 500 ms in Rust too**, was 5 s in
    the original PR before review). New conformance case
    `04a-cancel-at-max-inflight-1.yaml` pins the behaviour for the
    five SDKs that act on cancels. **Caveat:** the Rust SDK polls
    correctly at capacity but **does not yet abort the handler
    future** on `PollResponse.cancel` — it surfaces the cancel as
    a `warn` log instead. Handler abort is a future enhancement;
    operators using cancels against a Rust runner will see
    `delivered_via_runner: true` from the server but the handler
    runs to completion.
  - **Drive-by Java SDK wire fix:** the Java SDK was sending
    `slotsFree` (max_inflight minus current inflight) AS
    `PollRequest.max_inflight`, which the server then double-
    discounted. A Java runner with `maxInflight=5` and 2 inflight
    was effectively running with 3 slots, not the configured 5.
    Fix sends the configured `options.maxInflight()` like the other
    SDKs — silent correctness restoration; no migration steps.

- **Inline stale-runner takeover replaces the 10-minute watchdog wait
  ([#190](https://github.com/nuetzliches/croniq/issues/190),
  [#192](https://github.com/nuetzliches/croniq/pull/192)).** When a
  runner restarts under the same `runner_id` with a fresh
  `instance_id` after its previous session went silent, the
  registry's instance guard used to reject every poll with `409
  Conflict` until the watchdog evicted the dead entry — observed
  delay in production: ~10 minutes. The registry now disambiguates a
  real conflict (two live processes racing) from a takeover (old
  session past `lease_ttl_secs`) and evicts the dead entry inline.
  Any executions still claimed-in-store by that `runner_id` are
  requeued by a spawned task so the poll returns promptly. New
  `RegisterOutcome` enum (`New` / `Updated` / `TookOver {
  previous_instance_id }`) on `register_or_update` replaces the
  previous `Result<bool, _>`. The watchdog's per-runner cleanup is
  shared via a new `requeue_abandoned_for_runner` helper so the
  inline takeover and the periodic sweep stay behaviourally
  identical. Watchdog also drops the dead runner's `cancel_queues`
  entry to prevent unbounded growth on long-lived servers.

### Changed

- **Runner SDKs (Rust + .NET) treat repeated `409 Conflict` on poll as
  fatal ([#134](https://github.com/nuetzliches/croniq/issues/134)
  sub-item 1).** Today the SDKs back off and retry forever on any poll
  failure — including the 409 the server returns when another process
  is already registered with the same `runner_id`. That masks an
  operator misconfiguration as a transient blip and ties up the runner
  process indefinitely. The SDKs now count *consecutive* 409s; after
  `max_consecutive_poll_conflicts` (default `3`) the run-loop exits
  with a typed error so the host process terminates with a non-zero
  status code instead of looping silently. The counter resets on any
  successful poll or non-409 transient error (5xx, network, timeout),
  so a single recovered 5xx doesn't accumulate against the conflict
  budget.

  Configuration knobs:

  | SDK | Knob | Default |
  |---|---|---|
  | Rust (`RunnerBuilder`) | `.poll_retry_delay(Duration)` (newly configurable; was hard-coded 5 s) + `.max_consecutive_poll_conflicts(u32)` | `5s` / `3` |
  | .NET (`CroniqRunnerOptions`) | existing `PollRetryDelay` + new `MaxConsecutivePollConflicts` (int, `[Range(1, 100)]`) | `5s` / `3` |

  Error surface:

  - Rust: new `ClientError::PollInstanceConflict { body }` variant returned from `runner.start()` after N conflicts.
  - .NET: new public `PollInstanceConflictException` (carries `RunnerId` + `ConsecutiveCount`) thrown out of `RunAsync`.

  The conformance schema gains a `max_consecutive_poll_conflicts`
  field on `runner_config` (and the .NET binding wires it through to
  `CroniqRunnerOptions`), so a future shared case can pin the wire
  contract once the Go, Python, and TypeScript SDKs implement the
  same behaviour. The Rust + .NET behaviour is verified at the
  SDK unit-test layer for now. Case 11 (single 409 → transient
  retry) stays unchanged.

- **CI: SDK build/conformance/smoke jobs short-circuit when nothing
  relevant changed ([#196](https://github.com/nuetzliches/croniq/pull/196)).**
  Each of the five SDK CI workflows (`dotnet`, `go`, `java`, `python`,
  `typescript`) gains a `changes` job that uses `dorny/paths-filter`
  to detect whether anything under `sdks/<lang>/**`,
  `sdks/conformance/**`, `openapi.yaml`, or its own workflow file
  was touched. Heavy build / conformance / pack-smoke jobs gate on
  the filter via `if: needs.changes.outputs.<lang> == 'true'` and
  skip otherwise. The required aggregator job (`<Lang> SDK CI
  required`) treats `skipped` as success because its existing
  `contains(needs.*.result, 'failure'|'cancelled')` check excludes
  `skipped`, so the branch-protection contract is preserved.
  Schema validation stays always-on (3 s job, catches typos in
  conformance YAMLs independently). Result: a typical server-only
  PR drops from ~35 long-matrix SDK jobs to ~5 short `changes` +
  5 aggregators — roughly 5+ CI-hours → ~3 minutes.

### Added

- **Server stamps W3C `traceparent` into `WorkAssignment.metadata`
  ([#134](https://github.com/nuetzliches/croniq/issues/134), sub-item
  4).** With the `otlp` feature on and an OTLP endpoint configured,
  the scheduler injects the active tick-span's `traceparent` (and
  `tracestate`, when present) into the metadata of every work
  assignment shipped to a runner. Runner SDKs that pass the metadata
  through their platform's W3C propagator (`Propagators.DefaultTextMapPropagator.Extract`
  in .NET, `opentelemetry.propagate` in Python, …) now produce
  execute-spans that hang off the server's fire-span instead of
  starting orphan traces. Without the `otlp` feature, or when no
  tracer provider is installed, the helper is a no-op — metadata is
  byte-identical to today.

### Fixed

- **Java SDK: root `build.gradle.kts` no longer references the
  removed `nexus-publish` plugin
  ([#195](https://github.com/nuetzliches/croniq/pull/195)).** The
  Maven-Central migration in
  [#188](https://github.com/nuetzliches/croniq/pull/188) switched the
  per-module publishing convention to the Vanniktech plugin but left
  a stale `alias(libs.plugins.nexus.publish)` + `nexusPublishing {…}`
  block in the root build script. The nexus alias was removed from
  `libs.versions.toml` in the same PR, so every Java SDK CI run
  failed at configuration time with `Unresolved reference: nexus`,
  which in turn blocked every PR (including pure-Rust changes)
  because Java SDK CI is a required check. Drive-by: the `otel`
  module's `publishing { publications.named<MavenPublication>("maven")
  }` (legacy OSSRH form) is replaced with Vanniktech's
  `mavenPublishing { coordinates(…) }` to fix the matching
  `Publication with name 'maven' not found` Spotless failure.

### Security

- **Dependabot: vite + esbuild in
  `sdks/conformance/bindings/typescript`
  ([#191](https://github.com/nuetzliches/croniq/pull/191)).** Vitest
  was pinned to `^2.1.9`, which pulled in vite 5.x (Path Traversal
  in Optimized Deps `.map` Handling) and esbuild <=0.24.2 (dev
  server CORS bug enabling cross-site requests). Bumped to vitest
  `^4.1.7`, matching the sibling `sdks/typescript` workspace — vite
  ^8 / esbuild ^0.27/0.28, both past the vulnerable ranges. Vitest
  is dev-only so no runtime behaviour changes.

### Documentation

- **`openapi.yaml`: `POST /v1/work/poll` documents `cancel` as
  reserved-but-empty
  ([#134](https://github.com/nuetzliches/croniq/issues/134) sub-item 2,
  follow-up tracked in
  [#176](https://github.com/nuetzliches/croniq/issues/176)).** Every
  SDK already honours a populated `cancel` array (proven by conformance
  case 04 with a mocked server response), but the server never
  populates it today — there's no admin endpoint, per-runner cancel
  queue, or routing into the poll response. The wire field stays
  reserved so SDK behaviour doesn't have to change when the server
  side lands; the endpoint description now spells out the current
  state and points operators at the `max_inflight >= 2` workaround
  for any runner that needs in-flight cancellation. **Superseded
  later in this release by [#193](https://github.com/nuetzliches/croniq/pull/193) +
  [#197](https://github.com/nuetzliches/croniq/pull/197):** the
  workaround note has been removed; the field is now actively
  routed.

## [0.15.0] - 2026-05-26

### Added

- **Failure alerts: rules + multi-channel dispatch supersede
  `CRONIQ_ON_FAILURE_CMD`
  ([#140](https://github.com/nuetzliches/croniq/issues/140)).** A new
  top-level `alerts { … }` block in the Croniqfile lets operators
  declare named channels and per-rule routing for permanent failures
  *and* SLA misses. Six PRs landed end-to-end:
  - **PR-1 foundation**
    ([#146](https://github.com/nuetzliches/croniq/pull/146)) — DSL
    parser, evaluator, shell channel, in-process `(rule, job_key)`
    throttle map, `alert_deliveries` table (migration 017), audit
    hook. The legacy `CRONIQ_ON_FAILURE_CMD` env-var is auto-
    synthesised as a single rule pointing at a shell channel, so
    existing operators upgrade with no Croniqfile changes.
  - **PR-2 webhook channel**
    ([#147](https://github.com/nuetzliches/croniq/pull/147)) —
    `webhook { url … sign hmac {env.SECRET} timeout 5s }` with
    HMAC-SHA256 signing (`X-Croniq-Signature` header) and one
    exponential-backoff retry on 5xx / network failure. The signing
    key is `#[serde(skip_serializing)]` so it never leaks via
    `/v1/alerts/config`.
  - **PR-3 email channel**
    ([#150](https://github.com/nuetzliches/croniq/pull/150)) —
    multi-recipient `email "ops@…" "oncall@…"` using the existing
    `EmailSender` trait, so the same SMTP transport feeds invitations,
    password resets, *and* alerts. `NoopSender` keeps working as the
    log-only fallback when SMTP isn't configured.
  - **PR-4 `job_sla_missed` trigger**
    ([#155](https://github.com/nuetzliches/croniq/pull/155)) — the
    watchdog sweeps in-flight executions every ~30 s; rules with
    `when job_sla_missed` + `expected_within 15m` fire once per
    `(rule, execution_id)` (dedup set prevents re-firing while the
    execution stays in-flight). Shares `dispatch_rule` with the
    failure path so `throttle 10m` applies across both trigger types
    on the same `(rule, job_key)`.
  - **PR-5 read-only API**
    ([#161](https://github.com/nuetzliches/croniq/pull/161)) —
    `GET /v1/alerts/config` (effective rules + channels, secrets
    stripped), `GET /v1/alerts/deliveries?job_key=…&state=…` (with
    `since`, `rule_name`, `limit ≤ 500`), and a single-row
    `GET /v1/alerts/deliveries/{id}` for the UI detail pane. New
    `alerts:read` scope.
  - **PR-6 operator UI**
    ([#163](https://github.com/nuetzliches/croniq/pull/163)) — new
    top-level `/alerts` page (Configuration + Recent deliveries tabs,
    15 s polling), sidebar entry, and a `job_key`-scoped slice of the
    delivery log under Jobs → Alerts.

  Migration: `017_alert_deliveries.sql`. See
  [`docs/operations.md`](docs/operations.md) for the directive
  reference and the legacy env-var fallback path.

- **Operators can disable password login via
  `auth.password.enabled`
  ([#138](https://github.com/nuetzliches/croniq/issues/138),
  [#144](https://github.com/nuetzliches/croniq/pull/144)).** New
  top-level DSL block:
  ```hcl
  auth {
    password { enabled false }
  }
  ```
  Env override: `CRONIQ_PASSWORD_LOGIN_ENABLED=false`. The server
  refuses to start when *both* password and OIDC are disabled, with a
  clear error pointing at the DSL block. When the flag is off,
  `POST /v1/auth/login`, `POST /v1/auth/login/totp`, and the
  password-reset endpoints all return `403 {"error": "password login
  disabled"}`. PAT minting (which only authenticated users can reach)
  is unaffected. New combined probe `GET /v1/auth/config` surfaces
  both auth-method gates (`oidc.enabled`, `password.enabled`) in a
  single response so the UI login page renders the correct flow
  without parsing JWT internals.

- **Public `GET /version` endpoint
  ([#135](https://github.com/nuetzliches/croniq/issues/135),
  [#136](https://github.com/nuetzliches/croniq/pull/136)).**
  Anonymous version probe — returns `{ version, git_sha, build_time,
  env }` for monitoring / orchestrator health checks. No auth, no
  user-controllable input, safe behind public load balancers.
  Complements the existing authenticated `GET /v1/version`.

- **Language-agnostic YAML conformance suite for runner SDKs.** New
  [`sdks/conformance/`](sdks/conformance) tree with shared
  `cases/*.yaml` test scenarios and a `schema/` JSON Schema that the
  CI pipeline validates on every push. Each SDK ships a small binding
  shim that loads the YAML and executes the cases against the
  conformance protocol. Currently covers register / poll / claim /
  ack / nack / streaming-log batching / graceful drain. Used by the
  .NET, Go, Python, and TypeScript SDKs to guarantee
  protocol-equivalence — see
  [`sdks/conformance/README.md`](sdks/conformance/README.md).

- **First-class .NET 8 + .NET 10 runner SDK
  ([#129](https://github.com/nuetzliches/croniq/pull/129)).**
  `Croniq.Runner.Sdk` (and the optional
  `Croniq.Runner.Sdk.OpenTelemetry` extension) ship as NuGet packages
  with `Microsoft.Extensions.Hosting` integration, bundled OTLP
  exporter, streaming-log forwarding (`LogWriter` with bounded
  backpressure + batch-by-32 / batch-by-200 ms), per-execution
  `CancellationToken` honouring server-driven cancellation, drain-
  before-ack on shutdown, and self-registration of schedule-bearing
  handlers. `ApiKey` / `Bearer` credential precedence matches the
  server contract. Source at [`sdks/dotnet/`](sdks/dotnet); first
  release tag is `dotnet-sdk-v0.1.0`.

- **Go runner SDK
  ([#131](https://github.com/nuetzliches/croniq/issues/131),
  [#149](https://github.com/nuetzliches/croniq/pull/149)).** Module
  `github.com/nuetzliches/croniq/sdks/go` with idiomatic
  `croniq.Run(ctx, opts, handler)` API, graceful drain on
  SIGINT/SIGTERM, structured logging, and an optional
  `sdks/go/otel` sub-module for OTLP trace + log export. Passes the
  full conformance suite. First release tag: `sdks/go/v0.1.0`
  (plus `sdks/go/otel/v0.1.0`).

- **Python runner SDK
  ([#130](https://github.com/nuetzliches/croniq/issues/130),
  [#158](https://github.com/nuetzliches/croniq/pull/158)).** Package
  `croniq-sdk` on PyPI, Python ≥ 3.11. Async-first
  (`croniq.run_runner(...)`) with sync handler bridging via a
  thread pool, streaming-log forwarding, graceful drain, and
  pluggable OTel propagation. Source at
  [`sdks/python/`](sdks/python); first release tag is
  `python-sdk-v0.1.0`.

- **Automated .NET SDK release pipeline.** New workflow
  `.github/workflows/dotnet-sdk-release.yml` triggers on
  `dotnet-sdk-v*` tags: restores → builds → runs unit + conformance
  tests → `dotnet pack` (MinVer reads the tag, sets the version on
  both `Croniq.Runner.Sdk` and `Croniq.Runner.Sdk.OpenTelemetry`) →
  `dotnet nuget push` to nuget.org (with `--skip-duplicate` so a
  re-run after a partial failure doesn't 409). Requires the
  `NUGET_API_KEY` repo secret. Symbol packages (`.snupkg`) push
  alongside the main `.nupkg`. Closes the gap between PR-time CI
  (which only `pack-smoke`d) and a real release.

- **Automated TypeScript SDK release pipeline.** New workflow
  `.github/workflows/typescript-sdk-release.yml` triggers on
  `ts-sdk-v*` tags: typecheck → lint → unit + conformance tests →
  build → `npm publish --provenance --access public` to npm.
  Pre-release tags (with `-`) ship under the `next` dist-tag so
  `npm install @nuetzliches/croniq-runner` keeps pointing at stable.
  Requires the `NPM_TOKEN` repo secret.

- **TypeScript / Node.js runner SDK (closes #132).** New package
  `@nuetzliches/croniq-runner` at [`sdks/typescript/`](sdks/typescript). ESM-only,
  Node ≥ 18, native `fetch` and `AbortController`. Ports the .NET SDK's
  semantics: poll / ack / renew / events / register loop, per-execution
  `AbortSignal` honouring `PollResponse.cancel`, streaming `LogWriter`
  with bounded backpressure, batch-by-count (32), batch-by-time (200 ms),
  drain-before-ack, self-registration of schedule-bearing handlers, and
  `ApiKey`/`Bearer` precedence. Passes all 12 cases in
  [`sdks/conformance/cases/`](sdks/conformance/cases) via a new TS
  binding at [`sdks/conformance/bindings/typescript/`](sdks/conformance/bindings/typescript).
  Dedicated CI workflow at `.github/workflows/typescript-sdk-ci.yml`
  (schema → build & test on Node 18/20/22 × Linux/macOS/Windows →
  conformance → pack-smoke → required aggregator) mirrors the .NET
  workflow's branch-protection contract.

- **OpenAPI 3.1 spec covers the PR-A1…B1b surface (PR-B1c).** Every
  new endpoint added between PR-A1 and PR-B1b is documented in
  `openapi.yaml` — User CRUD, Invitations, Password-Reset, TOTP,
  PATs, OIDC (login + callback + config), the MFA step-up exchange,
  Audit-Log read, per-job stats, throughput, failure heatmap. Schema
  components include `User`, `Role`, `Invitation`, `PersonalAccessToken`,
  `TotpSetupResponse`, `OidcConfigResponse`, `MfaRequiredResponse`,
  `AuditEvent`, `JobStatsResponse`, `ThroughputResponse`, and
  `FailureHeatmap`. SDK generators and external API clients can pick
  up the new surface mechanically.

- **UI login flow understands the MFA step-up + OIDC button (PR-B2).**
  `LoginPage` now drives the two-step exchange added in PR-A3: when
  `/v1/auth/login` returns `{requires_totp, mfa_token}` it switches
  to a 6-digit code prompt with an inline "Use recovery code"
  toggle. An "OIDC sign-in" button appears when
  `/v1/auth/oidc/config` reports the provider is configured;
  otherwise the SSO panel stays hidden so the page is unchanged for
  password-only deploys. New TypeScript types in
  `ui/src/api/types.ts` cover the full PR-A1…B1 surface (User,
  Invitation, PAT, TotpSetupResponse, AuditEvent, JobStatsResponse,
  ThroughputResponse, FailureHeatmap).

- **Audit log + per-job stats + throughput + failure heatmap (PR-B1).**
  Backend foundation for the redesigned Dashboard / Insights pages.
  Read-only aggregations, all computed on-the-fly from the existing
  executions table (no extra materialisation yet).
  - `GET /v1/audit` — list events with optional filters
    (`actor_type`, `actor_id`, `action`, `target_type`, `target_id`,
    `since`, `until`, `limit ≤ 1000`). Scope: `users:admin` or
    `admin` wildcard.
  - `GET /v1/jobs/{job_key}/stats?days=N` — total / completed /
    failed / dead, success_rate, p50/p95/p99 duration, last failure
    timestamp. Default window 7 days, clamped to [1, 90].
  - `GET /v1/executions/throughput?window=24h|7d|30d` — stacked
    `{ok, err}` buckets aligned to UTC hour/day starts.
  - `GET /v1/insights/failures?days=N` — 2D heatmap rows (day × hour
    of UTC), plus top-3 hourly hotspots. Default 28 days,
    clamped to [7, 90].
  New `audit_log` table (migration 016) — append-only, indexed on
  `created_at`, `(target_type, target_id)`, `(actor_type, actor_id)`.
  Mutation handlers in subsequent PRs will call
  `audit::record(...)` to populate it.

- **Optional SMTP transport for invitations + password-reset (PR-A6).**
  New cargo feature `smtp` gates a lettre-backed `SmtpSender`. When
  the feature is built in AND `CRONIQ_SMTP_URL` + `CRONIQ_SMTP_FROM`
  are set, outbound mail is sent for real; otherwise the `NoopSender`
  default keeps working and the token URL still comes back in the
  API response (the explicit-fallback mode the operator picked over
  SMTP-mandatory in the spike Q&A). URL format follows lettre's
  conventions: `smtp://user:pass@host:587/?tls=required`.

- **OIDC/SSO login (PR-A5).** Manual Authorization-Code flow against
  any OpenID-Connect provider with Discovery — tested mentally
  against Authentik, Keycloak, Auth0. New env-only config (a DSL
  `oidc {}` block follows in PR-A5b):
  - `CRONIQ_OIDC_ISSUER` — base URL, `.well-known/openid-configuration` is appended
  - `CRONIQ_OIDC_CLIENT_ID`, `CRONIQ_OIDC_CLIENT_SECRET`, `CRONIQ_OIDC_REDIRECT_URL`
  - `CRONIQ_OIDC_DEFAULT_ROLE` (default `viewer`), `CRONIQ_OIDC_PROVIDER_NAME` (default `oidc`)
  - When any required var is missing, OIDC stays disabled and the
    routes return 404.

  New endpoints:
  - `GET /v1/auth/oidc/config` — read-only metadata (`enabled`,
    `provider_name`, `login_url`) for the login UI's "Sign in with SSO" button.
  - `GET /v1/auth/oidc/login` — 302-redirect to the IdP's authorize
    URL. Random `state` + `nonce` persisted in `oidc_pending_logins`
    (TTL 10 min, single-use take-and-delete).
  - `GET /v1/auth/oidc/callback?code=&state=` — atomic state lookup,
    token exchange, JWKS-based ID-token verify (RS256/384/512), nonce
    check, userinfo fetch. Returns the standard `TokenResponse`.

  JIT user provisioning: first sign-in creates a `users` row with
  `role=viewer` (or whatever `CRONIQ_OIDC_DEFAULT_ROLE` sets). The
  link lives in `oidc_identities (provider, subject) → user_id`.
  Username collision with an existing local password user is refused
  with 409 to prevent silent account hijack.

  Schema: `015_oidc.sql` (oidc_identities + oidc_pending_logins).
  Dependencies: `reqwest` (rustls), `jsonwebtoken`, `base64`, `rand`.
  `auth_method=oidc` is set on every OIDC-issued token so the audit
  log distinguishes SSO sessions from password ones.

- **Personal Access Tokens (PR-A4).** User-bound API credentials,
  distinct from `api_keys` (which belong to service identities). PATs
  carry a stable `user_id`, a human label ("laptop", "ci-personal"),
  and a scope subset of the owning user's role's default-scope set —
  a Viewer can't mint a PAT with `jobs:write`, the API refuses with 403.
  - `POST /v1/users/me/tokens` — issue. Raw `croniq_pat_…` token is
    returned ONCE; only the SHA-256 hash is persisted.
  - `GET /v1/users/me/tokens` — list the caller's tokens.
  - `DELETE /v1/users/me/tokens/{id}` — revoke.
  - Auth middleware accepts `Authorization: Bearer croniq_pat_…` and
    the explicit `Authorization: PAT …` header. `last_used_at` is
    stamped best-effort on every successful request.
  New migration: `014_personal_access_tokens.sql`. `CallerType::User`
  with `auth_method: pat` distinguishes PAT-authenticated requests
  from password-authenticated sessions in the audit log.

- **TOTP/2FA with single-use recovery codes (PR-A3).** Users can
  enable a second factor in self-service. The login flow becomes
  two-step when 2FA is on:
  - `POST /v1/auth/login` returns
    `{ requires_totp: true, mfa_token, mfa_token_expires_in }` instead
    of access tokens. The MFA token is a short-lived JWT
    (`purpose: "mfa"`, 5 min TTL) that `validate_token` rejects for
    every other endpoint.
  - `POST /v1/auth/login/totp` exchanges the MFA token + a 6-digit
    code (or single-use recovery code) for normal access + refresh
    tokens.
  - `POST /v1/users/me/totp/setup` returns the base32 seed, an
    `otpauth://` URL for QR-code rendering, and 10 fresh recovery
    codes (8 lowercase alphanumerics each). Idempotent until
    confirmed.
  - `POST /v1/users/me/totp/confirm` (body `{ code }`) flips
    `enabled=true`.
  - `POST /v1/users/me/totp/disable` (body `{ password }`) requires
    fresh password proof and wipes the secret + all recovery codes.
  - `POST /v1/users/me/totp/recovery-codes/regenerate` (body
    `{ password }`) mints a new set, invalidating the previous batch.
  TOTP secrets are wrapped at rest with AES-256-GCM using a key
  derived from `CRONIQ_JWT_SECRET` via HKDF-SHA256
  ([`croniq-auth::crypto`](crates/croniq-auth/src/crypto.rs)).
  Recovery codes are SHA-256 hashed and case-/whitespace-normalised
  for paste-from-PDF UX. New migration:
  `013_totp_and_recovery.sql`.

- **User-CRUD + Invitations + Password-Reset (PR-A2).** New endpoints
  build on the role model from PR-A1 so a workspace admin can grow the
  team beyond the seeded admin user:
  - `GET/POST /v1/users`, `GET/PATCH/DELETE /v1/users/{id}` — admin-only.
    PATCH and DELETE refuse with 409 Conflict when the operation would
    leave zero active admins (role-demotion, deactivation, deletion).
  - `GET /v1/users/me`, `PATCH /v1/users/me`, `POST /v1/users/me/change-password`
    — self-only (display name + email + own password).
  - `POST/GET /v1/invitations`, `DELETE /v1/invitations/{id}` (admin),
    `POST /v1/invitations/accept` (public, body `{token, username, password}`).
    Invitations carry a single-use SHA-256-hashed token; the raw token
    is returned **once** in the create response together with the
    pre-built `accept_url`. Expiry: 7 days.
  - `POST /v1/auth/password-reset/request` (always returns 202 to avoid
    user-enumeration), `POST /v1/auth/password-reset/confirm`. Reset
    tokens live 1 hour, single-use.
  - New `users:admin` scope. `admin` wildcard still implies it.
  - New migration `012_invitations_and_resets.sql`.
  ([`crates/croniq-server/src/api/users.rs`](crates/croniq-server/src/api/users.rs),
  [`invitations.rs`](crates/croniq-server/src/api/invitations.rs),
  [`password_reset.rs`](crates/croniq-server/src/api/password_reset.rs))

- **`EmailSender` trait with `NoopSender` default.** Outbound mail is
  abstracted behind a trait so PR-A6 can drop in an `lettre`-backed
  `SmtpSender` behind the `smtp` cargo feature. Until then, every
  invite + reset endpoint returns the token URL in the API response
  (and logs an audit line) so admins can deliver it out-of-band.
  ([`crates/croniq-server/src/email.rs`](crates/croniq-server/src/email.rs))

- **Multi-user identity model with role-based scopes** — new `users` table
  (migration 011) splits identity from credentials. Three roles map to
  pre-defined scope sets via `croniq_auth::default_scopes_for_role`:
  `admin` (wildcard, unchanged), `operator` (read everything + write
  jobs/schedules/calendars + trigger), `viewer` (read-only across the
  board). The login handler embeds the user's role-scopes in the JWT
  instead of the previous hardcoded `["admin"]`; existing single-admin
  deploys are backfilled into `users` with `role=admin` so behaviour is
  preserved. User-CRUD endpoints (`/v1/users`, `/v1/users/me`, invite
  flow, TOTP, OIDC) land in follow-up PRs A2-A5.
  ([`crates/croniq-store/src/migrations/011_users.sql`](crates/croniq-store/src/migrations/011_users.sql),
  [`crates/croniq-auth/src/context.rs`](crates/croniq-auth/src/context.rs))

- **`CallerContext` now carries `user_id`, `role`, and `auth_method`.**
  Audit-log consumers, alert routing, and the upcoming `/v1/users/me`
  endpoint depend on knowing which user (not just which client) made a
  request, and which auth method was used (password / API key / PAT /
  OIDC — the latter two reserved for follow-up PRs but enumerated now
  to avoid a breaking JSON change later).
  ([`crates/croniq-auth/src/context.rs`](crates/croniq-auth/src/context.rs))

### Changed

- **BREAKING — JWT issuer hard-cut.** The issuer claim moves from
  `"croniq"` to `"croniq-v1"` to invalidate tokens minted before the
  Multi-User schema landed (those tokens lack the new `user_id` / `role` /
  `auth_method` claims). All UI sessions are forced to re-login on the
  first request after upgrade; API-key authentication is unaffected
  because it bypasses JWT validation. The bump is centralised in
  `croniq_auth::JWT_ISSUER` — future migrations follow the same `-vN`
  pattern.
  ([`crates/croniq-auth/src/jwt.rs`](crates/croniq-auth/src/jwt.rs))

### Fixed

- **`apiFetch` no longer treats `204 No Content` as a JSON parse
  failure
  ([#145](https://github.com/nuetzliches/croniq/pull/145)).** DELETE
  responses with empty bodies used to surface "Unexpected end of JSON
  input" toasts to operators; the helper now short-circuits on 204
  and on empty `Content-Length: 0`. Bundled with the same PR: topbar
  visual polish (badge alignment + collapsed-sidebar hit target,
  sidebar collapse styles forced under 768 px viewport).

### Docs

- **Hookaido positioning clarified — inbound-only
  ([#142](https://github.com/nuetzliches/croniq/pull/142)).** Hookaido
  is a plugin / module that accepts incoming webhook payloads and
  turns them into job triggers; it is **not** an outbound
  alert-delivery transport. README + ROADMAP were updated to remove
  the misleading "bridge" wording. Outbound alerts are delivered by
  Croniq's own shell / webhook / email channels (see Failure alerts
  entry above).

## [0.14.0] - 2026-05-21

### Changed

- **Official Docker image and release binaries now ship with the `otlp`
  feature compiled in.** `ghcr.io/nuetzliches/croniq:latest` (and the
  `croniq-*-{tar.gz,zip}` archives consumed by Homebrew) honour
  `OTEL_EXPORTER_OTLP_ENDPOINT` out of the box; setting the endpoint env
  var activates the OTLP span + log exporters at runtime, no rebuild
  required. The runtime gate in
  [`telemetry.rs::decide`](crates/croniq-server/src/telemetry.rs) keeps
  the layer dormant when the endpoint is unset, so behaviour is identical
  to the previous off-build for operators who do not opt in. Cargo
  default stays off so a checkout `cargo build` does not pull the
  opentelemetry stack — pass `--features croniq-server/otlp` explicitly
  when building from source
  ([#124](https://github.com/nuetzliches/croniq/issues/124)).

### CI

- The `Build (otlp feature)` step is now the primary workspace build;
  added a `cargo build -p croniq-server` (no-default-features) smoke +
  matching `cargo test -p croniq-server` to keep the
  `#[cfg(not(feature = "otlp"))]` branches in `telemetry.rs` exercised
  on every push.

## [0.13.0] - 2026-05-21

### Added

- **Optional OTLP exporter for traces + logs** — new
  [`croniq-server`](crates/croniq-server) Cargo feature `otlp` (off by
  default) installs OTLP span and log exporters in parallel with the
  existing stderr `tracing-subscriber` fmt layer. Configuration is
  driven entirely by the standard W3C / OpenTelemetry environment
  variables — no Croniqfile changes:
  - `OTEL_EXPORTER_OTLP_ENDPOINT` — if set, OTLP layers are installed;
    if unset, behaviour is identical to pre-0.13.
  - `OTEL_EXPORTER_OTLP_PROTOCOL` — `grpc` (default, port 4317) or
    `http/protobuf` / `http/json` (port 4318). Both transports are
    compiled into the `otlp` feature, so the choice is purely runtime.
  - `OTEL_SERVICE_NAME` (defaults to `croniq`),
    `OTEL_RESOURCE_ATTRIBUTES`, and `OTEL_LOG_LEVEL` (separate
    EnvFilter for the OTLP log bridge so `RUST_LOG=trace` does not
    flood the collector).

  `Scheduler::tick` and `CompletionProcessor::process` carry
  `#[tracing::instrument]` annotations so operators can trace a job
  from schedule → fire → dispatch → ack → outcome in their collector.
  A `TelemetryGuard` flushes the OTLP batch exporters after
  `axum::serve` returns so in-flight spans are not dropped on
  SIGINT/SIGTERM. Targeted at users running Croniq alongside .NET
  Aspire, Grafana Tempo/Loki, or any OTLP-speaking collector — see the
  [README "Observability" section](README.md#observability) for the
  full env-var matrix and Aspire example
  ([#121](https://github.com/nuetzliches/croniq/issues/121),
  [#122](https://github.com/nuetzliches/croniq/pull/122)).

### Notes

- The default release binaries / Docker images currently ship **without**
  the `otlp` feature. Operators who want OTLP today need to build with
  `cargo install --path crates/croniq-server --features otlp` or build a
  custom image with the feature flag. Whether to flip the default for
  the official images is tracked as a follow-up decision; the change is
  zero-cost at runtime when the endpoint env var is unset.
- Out of scope for this release (tracked separately on the ROADMAP):
  OTLP metrics push, W3C `traceparent` propagation between server and
  runners, and alignment with the stabilising `messaging.*` / `cron.*`
  OpenTelemetry semantic conventions.

## [0.12.0] - 2026-05-12

### Added

- **Croniqfile `mcp { allowed_hosts ... }` directive** — explicit
  `Host`-header allowlist for the `/mcp` Streamable-HTTP transport,
  resolving the workaround documented in v0.10.1. Empty / absent list
  keeps rmcp's loopback-only default (`localhost`, `127.0.0.1`, `::1`);
  entries listed in the directive are **appended** to the default — they
  do not replace it, so an operator who lists their public hostname does
  not lose local debugging access. Wildcards are not supported; enumerate
  every public hostname explicitly. IPv6 literals with port require
  quoting (`"[::1]:8443"`). Example:

  ```
  mcp {
    enabled true
    allowed_hosts cron.internal admin.example.com
  }
  ```

  Closes [#114](https://github.com/nuetzliches/croniq/issues/114),
  [#116](https://github.com/nuetzliches/croniq/pull/116).
- **Runner SDK: streaming log writer** —
  [`ExecutionContext::log_writer`](crates/croniq-runner-sdk/src/handler.rs)
  returns a cloneable `LogWriter` handle backed by a bounded
  `tokio::sync::mpsc` channel and a background flusher task. Calls to
  `writer.send(level, msg).await` only suspend on channel capacity,
  never on HTTP — eliminating the previous trade-off where SDK-based
  runners wrapping long-running subprocesses had to choose between
  batch-at-end (no live progress) and per-line `ctx.log().await` (which
  backpressures the stdout reader into a self-induced deadlock when the
  server is slow). The flusher batches by size (32 events), time
  (200 ms), or explicit `writer.flush().await`, with a hard cap of 100
  events per POST. The runner deterministically drains the writer (up
  to 5 s) before sending `ack`, so logs are server-side by the time the
  execution is marked complete. Existing `ctx.log()` and
  `ctx.push_log_events()` are unchanged
  ([#115](https://github.com/nuetzliches/croniq/issues/115),
  [#117](https://github.com/nuetzliches/croniq/pull/117)).
- **`LogWriter::null()`** — public no-op constructor that silently
  drains every event. Useful for unit tests where a function takes a
  `&LogWriter` but the test asserts on side-effects elsewhere (e.g.
  `croniq-shell-runner`'s exec tests asserting on the tail buffer)
  ([#119](https://github.com/nuetzliches/croniq/pull/119)).

### Changed

- **`croniq-shell-runner` now streams stdout/stderr live** — every
  line emitted by a `runner shell { ... }` / `runner exec { ... }`
  subprocess goes through the SDK's `LogWriter` as it appears, so the
  Execution Detail Logs panel renders chatty / long-running jobs (CVE
  scans, restic backups, multi-minute test runs) incrementally instead
  of all-at-once at process exit. `exec::run` no longer uses
  `wait_with_output`; it spawns the child and reads stdout/stderr via
  `tokio::io::BufReader::lines`, mirroring each line into (a) the
  runner's own container logs (`tracing::info!` with stream-specific
  targets so a sidecar shipper picks them up), (b) a rolling 50-line
  tail buffer per stream for failure-snippet assembly, and (c) the
  streaming `LogWriter`. `Outcome` now exposes `stdout_tail` /
  `stderr_tail` (`VecDeque<String>`, last 50 lines each) instead of
  the full strings; failure messages remain identical in shape
  (`exit {code}: {last 400 chars of stderr}`). Backpressure for slow
  servers propagates safely from the writer's bounded channel back
  through the OS pipe to the child's `write()` syscall — the
  pattern-B deadlock described in #115 cannot occur
  ([#118](https://github.com/nuetzliches/croniq/issues/118),
  [#119](https://github.com/nuetzliches/croniq/pull/119)).

## [0.11.0] - 2026-05-10

### Added

- **Per-line execution logs with level filter and search** — the
  shell-runner used to push captured stdout and stderr as exactly two
  big `WorkEvent` blobs per execution, which collapsed into a single
  multi-KB DOM node in the Execution Detail Logs panel and was
  unreadable for chatty jobs (CVE scans, long test runs, …). Each
  line now becomes its own `WorkEvent`, gets its own row in the
  `execution_logs` table, and renders as a memo'd `<LogLine>`. The
  panel grows level-filter chips (`info` / `warn` / `error`) and a
  substring search input above the log box, both client-side so
  navigation between filters is instant. Per-execution `seq` column
  (migration `010_execution_log_seq`) keeps order stable when many
  events share a millisecond timestamp; existing rows get `seq = 0`
  so old single-blob entries still display correctly. Server-side
  `ExecutionLogStore::append_logs_batch` writes the whole stream in
  one transaction so a 3000-line job no longer takes 3000 lock + INSERT
  round-trips, and `GET /v1/executions/{id}/logs` accepts an optional
  `?level=` query and returns up to 10 000 rows
  ([#108](https://github.com/nuetzliches/croniq/issues/108),
  [#111](https://github.com/nuetzliches/croniq/pull/111)).
- **Auto-injected `runner_id` and `runner_tags` on every log event** —
  `ExecutionContext::push_log_events` already auto-injected `job_key`;
  now also injects which runner instance produced the event and that
  runner's self-declared tags as a JSON-array string. Loki / CloudWatch
  / OpenSearch users get free filterable structured logs without
  threading these values through every call site. Callers can still
  override either field by setting it explicitly on `WorkEvent.fields`
  ([#109](https://github.com/nuetzliches/croniq/pull/109)).

### Changed

- **Per-route code splitting in the UI** — every page (`Dashboard`,
  `Jobs`, `JobDetail`, `Runners`, `DeadLetters`, `Executions`,
  `Calendars`, `Settings`) is now lazy-loaded via `React.lazy` so
  the heavy chunks (notably `recharts` at 357 kB used only on the
  Dashboard) are fetched on demand. Initial app bundle dropped from
  159 kB → 19 kB; first navigation pulls only the chunks the active
  route needs. A Suspense boundary in `Layout` provides a single
  shared spinner fallback while the chunk loads. Vendor chunks
  (`react`, `router`, `query`, `charts`, `radix`, `icons`, `forms`)
  remain split via the existing `rolldownOptions.codeSplitting.groups`
  config ([#110](https://github.com/nuetzliches/croniq/pull/110)).

### Fixed

- **Persistent runner identity across container recreates** — the
  `croniq-shell-runner` and `croniq-demo-runner` binaries now read or
  generate-and-persist their `runner_id` at
  `${CRONIQ_RUNNER_DATA_DIR:-/var/lib/croniq-runner}/runner-id` instead
  of deriving it from the volatile container hostname. Operators who
  mount a small persistent volume on this path keep the same runner
  identity across `docker compose up -d --force-recreate`, so the
  Runner Detail Sheet's "Jobs Handled" and "Recent Executions" panes
  no longer reset on every recreate. Setting `RUNNER_ID` explicitly
  still overrides everything
  ([#103](https://github.com/nuetzliches/croniq/issues/103),
  [#105](https://github.com/nuetzliches/croniq/pull/105)).
- **Dead-letter writes now happen atomically with the dead-state
  transition, and orphans are backfilled** — the completion processor
  previously made two separate non-transactional store calls (`UPDATE
  executions SET state='dead'` followed by `INSERT INTO dead_letters`)
  and swallowed errors with `let _ = ...`. Failures of the second
  call left `state='dead'` rows with no corresponding dead-letter, so
  the Dead Letters UI page stayed empty even when actionable failures
  existed. New `DeadLetterStore::complete_as_dead` runs both writes
  in one transaction; SQLite migration `009_backfill_dead_letters`
  populates the table for existing orphan rows on first start
  (`expires_at = NULL` so the purge sweeper leaves them alone).
  Errors are now logged at `tracing::error!` level
  ([#104](https://github.com/nuetzliches/croniq/issues/104),
  [#106](https://github.com/nuetzliches/croniq/pull/106)).
- **Dead-letter retention TTL is now actually enforced** — the
  watchdog tick (every 30s) calls `store.purge_expired(now)` so rows
  whose `expires_at` has passed are reaped. The function existed
  since v0.9 but was never called from the server's main loop,
  meaning `dead_letter { retention 14d }` was a documented setting
  with no effect
  ([#104](https://github.com/nuetzliches/croniq/issues/104),
  [#106](https://github.com/nuetzliches/croniq/pull/106)).
- **Differentiated empty-logs message in the Execution Detail panel** —
  the shared "No logs for this execution" line implied a missing-data
  bug for *every* zero-log execution, including completed runs whose
  runners simply produced no stdout. Operators interpreted silent
  healthy runs as broken instrumentation. The message now splits by
  state: `completed` → "Silent run completed (no stdout)", `failed`/
  `dead` → "No logs captured", anything else → "No logs yet"
  ([#107](https://github.com/nuetzliches/croniq/pull/107)).

## [0.10.1] - 2026-05-09

### Security

- **Bump `rmcp` ~1.3 → ~1.5 — patches DNS-rebinding in the Streamable
  HTTP transport** ([GHSA-89vp-x53w-74fx](https://github.com/modelcontextprotocol/rust-sdk/security/advisories/GHSA-89vp-x53w-74fx),
  CVE-2026-42559, CVSS 8.8). Croniq mounts rmcp's HTTP transport at
  `/mcp` via [`croniq-server::mcp::mcp_router`](crates/croniq-server/src/mcp.rs);
  rmcp < 1.4 did not validate the `Host` header, so a malicious public
  page could DNS-rebind a name it controls to the victim's local IP and
  invoke any MCP tool — including mutation tools — with the user's
  privileges. rmcp ≥ 1.4 ships a loopback-only `Host` allowlist by
  default (`localhost`, `127.0.0.1`, `::1`) and rejects mismatched
  hosts with HTTP 403 (f72da47).

  **Operator note for non-loopback deployments:** `croniq-server`'s
  default `--listen :4000` binds to `0.0.0.0`. If you currently reach
  `/mcp` via a public hostname, you will start receiving HTTP 403 from
  rmcp until an explicit allowlist is configured. Workaround until a
  Croniqfile-level `mcp { allowed_hosts … }` directive lands: front
  the server with a reverse proxy that rewrites `Host` to `localhost`,
  or wrap [`croniq_mcp::streamable_http_service`](crates/croniq-mcp/src/lib.rs)
  with an explicit `with_allowed_hosts(...)` call.

### Added

- **`SECURITY.md` published security policy** — establishes a private
  disclosure channel via GitHub Private Vulnerability Reporting (with
  email fallback), declares supported-versions matrix, and an initial
  response SLA. Surfaces a "Security Policy" tab on the repo landing
  page so researchers have a clear path that isn't a public issue
  (e9648c3).

## [0.10.0] - 2026-05-09

### Added

- **Free-form tags on jobs** — DSL syntax `tags "env=prod" "team=ops"` on
  `job:` blocks; `tags` column on `job_definitions` (migration 008); UI
  chip-bar filter (AND-semantics, multi-select) plus inline pills on the
  Jobs list and Job detail page; tags editable in the Edit-Job dialog
  for store-managed jobs. Tags are deliberately distinct from runner
  capabilities — they do NOT influence routing, only display + filter,
  so a typo in a tag can never break job dispatch
  (a42ad76).
- **Free-form tags on runners** — runners self-declare tags via
  `RUNNER_TAGS=env=prod,team=ops` env var (`croniq-shell-runner` and
  `croniq-demo-runner`); tags travel in every PollRequest so the server
  tracks them as live state, not registration-time snapshot; tag filter
  chips and per-card pills on the Runners page; tags shown in the
  Runner Detail panel
  (a5a5ec7).
- **`GET /v1/tags?entity={jobs|runners}`** — distinct tag values across
  the entity kind with usage counts, sorted by count desc then
  alphabetically. Powers the UI filter bars
  (a42ad76, a5a5ec7).
- **Runner detail Sheet panel** — clicking a runner card opens a slide-in
  with identity (id, status, last poll, capabilities, tags), the jobs
  this runner has actually handled recently (derived from execution
  history — Croniq routes by capability matching, so `assigned_runner_id`
  is null for most jobs), and the 10 most recent executions with
  click-through to the Execution Detail
  ([#93](https://github.com/nuetzliches/croniq/issues/93), 3cb4538, 57e4b7f).
- **Clickable Recent Executions on the Job detail page** — opens the
  same Execution Detail Sheet used on the Executions tab. The detail
  component is now extracted to `ui/src/components/ExecutionDetail.tsx`
  and reused across three pages
  ([#94](https://github.com/nuetzliches/croniq/issues/94), 472b93a).
- **Shell-runner stdout/stderr now reach the Execution Detail Logs
  section** — `handle_job` calls `ctx.push_log_events()` after
  `exec::run()`, capturing stdout as `info` and stderr as `warn` events.
  Failures to push are non-fatal (warned in tracing) so a flaky server
  never breaks a job run
  ([#92](https://github.com/nuetzliches/croniq/issues/92), 6d44dd0).
- **`ExecutionContext::push_log_events` + `log` SDK helpers** — narrows
  the runner-SDK API: `client` is now `pub(crate)`, external callers
  can no longer mis-call poll/ack/renew. `push_log_events` auto-injects
  `job_key` into every event's `fields` so log queries stay filterable
  by job even when the raw message doesn't carry it
  (6d44dd0).

### Fixed

- **Login error message disambiguates unreachable backend from wrong
  password** — a bare "Login failed. Check your credentials." led
  operators to chase password issues when the server was simply down.
  TypeError from `fetch()` (production network/CORS) and 5xx from the
  Vite dev-proxy (when upstream is gone) now surface as
  "Cannot reach server. Check that the Croniq backend is running."
  (89bf62d).
- **Executions page state-filter dropdown was empty** — the `STATES`
  constant was lost when `ExecutionDetail` was extracted to a shared
  component. Re-added in the same fix that derives Runner detail's
  job list from execution history instead of `assigned_runner_id`
  (which is null for most Croniq jobs in practice)
  (57e4b7f).

### Changed

- Demo `docker-compose.yml` seeds `RUNNER_TAGS=env=demo,role=worker` on
  demo runners so the Runners filter chip bar shows real data on first
  start. Override with `RUNNER_TAGS=` (empty) to clear.

## [0.9.1] - 2026-05-08

### Fixed

- **`POST /v1/trigger` now propagates DSL job metadata** to the runner. The
  manual-trigger endpoint built `WorkItem.metadata` from the HTTP request
  body only, discarding the DSL-compiled `__runner_exec` payload — so every
  manually triggered (and every retry of any) `runner shell { … }` or
  `runner exec { … }` job in v0.9.0 failed with the misleading
  `metadata is missing the __runner_exec payload` error. The trigger handler
  now seeds the metadata from `state.dsl_jobs` and overlays the caller's
  values on top, applying the same combined map to both the persisted
  `Execution` row and the dispatched `WorkItem`
  ([#89](https://github.com/nuetzliches/croniq/issues/89),
  [#90](https://github.com/nuetzliches/croniq/pull/90)).

## [0.9.0] - 2026-05-03

### Added

- **Generic shell runner** — new `crates/croniq-shell-runner` crate and
  `croniq-shell-runner` binary, shipped in the same `ghcr.io/nuetzliches/croniq`
  image. Picks up jobs declared with the new `runner shell { command "…" }`
  or `runner exec { args … }` Croniqfile blocks and dispatches them to a
  local subprocess — no Rust required for "run this shell command on a
  schedule" use-cases.

  ```croniqfile
  job ops:db-dump {
    every day at 03:00
    runner shell {
      command "pg_dump -U app app > /backups/app-$(date +%F).sql"
      workdir /opt
      env { PGPASSWORD secret-stuff }
    }
    timeout 10m
  }
  ```

  See [`README.md`](README.md#generic-shell-runner) for trust-model details
  and the recommended capability-based runner-pool layout.

### DSL

- `runner` now accepts a qualifier: existing `runner { require X }` keeps its
  placement-constraint meaning, and `runner shell { … }` / `runner exec { … }`
  carry execution payload (command, argv, workdir, user, env). Both blocks may
  coexist in the same job. The compiled payload is shipped to runners via the
  internal `__runner_exec` metadata key.
- New validation diagnostics: `runner shell` requires `command`; `runner exec`
  requires `args`; `command`/`args` are mutually exclusive between the two
  modes; unknown qualifiers (e.g. `runner http`) error out with a hint.

### Fixed

- **First-run init**: `croniq init` now validates the `--api-key` prefix (and
  `--scopes`) **before** any DB writes, so a malformed `CRONIQ_INIT_API_KEY`
  no longer leaves behind a half-initialized database (admin user created, no
  API key persisted) that masked the failure on subsequent boots
  ([#84](https://github.com/nuetzliches/croniq/issues/84),
  [#85](https://github.com/nuetzliches/croniq/pull/85)).
- **Docker entrypoint**: `docker-entrypoint.sh` now captures the exit status
  of `croniq init`, removes the partial `croniq.db` on failure, and exits
  non-zero — so the container crash-loops visibly instead of silently
  reporting healthy with broken auth. The error message also points the
  operator at the `croniq_` prefix requirement when applicable.

### Documentation

- README env-var table documents `CRONIQ_INIT_API_KEY`, including the
  `croniq_` prefix requirement and an `openssl rand -hex 32` example.
- `docker-compose.yml` clarifies the prefix requirement inline next to the
  demo `CRONIQ_INIT_API_KEY` value.

### CI / Dependencies

- Bump `actions/download-artifact` 7.0.0 → 8.0.1
  ([#79](https://github.com/nuetzliches/croniq/pull/79)).
- Bump `actions/upload-pages-artifact` 3.0.1 → 5.0.0
  ([#80](https://github.com/nuetzliches/croniq/pull/80)).
- Bump `docker/setup-qemu-action` 3.7.0 → 4.0.0
  ([#81](https://github.com/nuetzliches/croniq/pull/81)).
- Bump `docker/login-action` 3.7.0 → 4.1.0
  ([#82](https://github.com/nuetzliches/croniq/pull/82)).
- Bump `actions/deploy-pages` 4.0.5 → 5.0.0
  ([#83](https://github.com/nuetzliches/croniq/pull/83)).

## [0.7.0] - 2026-04-27

### Added

- **HTTP MCP transport** mounted at `/mcp` on the same port as the REST API.
  Streamable-HTTP per the MCP spec, behind the same JWT/API-key auth layer.
  Toggle via Croniqfile `mcp { enabled false }`; default is enabled when the
  block is absent. Available alongside the existing stdio transport
  (`croniq-mcp`).
- `mcp:read` and `mcp:write` scopes for HTTP MCP access. `mcp:read` gates any
  `/mcp` request (initialize, tools/list, tools/call); `mcp:write`
  additionally gates the 17 mutation tools (`enqueue_job`, `cancel_execution`,
  `job_trigger`, all `*_job` / `*_schedule` / `*_calendar` mutations,
  `delete_runner`, `delete_dead_letter`, `dlq_retry`). `admin` is a wildcard.
- `croniq-mcp` toolset expanded from 12 to 31 tools — full CRUD over jobs,
  schedules, calendars, and dead letters; queue observability; live forecast
  (`dashboard_forecast`, HTTP transport only); execution log access
  (`get_execution_logs`).
- `PUT /v1/jobs/{job_key}` patches mutable job metadata (`description`,
  `timeout`, `max_retries`, `dead_letter_enabled`); JSON object semantics —
  missing key keeps the value, explicit `null` clears it. DSL-managed jobs
  return 409 `JobError::DslManaged`.
- `PUT /v1/calendars/{id}` patches name, timezone, and rules. Rules are
  re-validated through the Croniqfile DSL parser; failures return 422.
- `PUT /v1/api-clients/{id}` patches `name`, `scopes`, `is_active`. Empty
  scope set is rejected.
- Schedule calendar gating: `RegisterJobRequest` and `UpdateTriggerRequest`
  accept a `calendar` field (calendar name); `UPDATE schedules` matches
  `managed_by != 'dsl'` so DSL-owned rows are not mutated by API edits.
- `EditJobDialog` UI component with separate JOB and SCHEDULE fieldsets,
  Builder/Advanced toggle for the cron expression, `TimezoneInput`
  typeahead, and a clarified "Execution timeout" label.
- `CalendarPicker` dropdown reused in Create Job and Create/Edit Schedule,
  driven by `useCalendars()`.
- Pencil / "Edit" buttons on `JobsPage`, `CalendarsPage`, and `SettingsPage`
  rows; dialogs seed from the selected row and submit to the new PUT
  endpoints.
- API-key reveal in Settings is gated behind a confirm dialog with a
  "shown only once" warning.

### Changed

- Forecast logic moved from `croniq-server::dashboard` to
  `croniq-scheduler::forecast` so the HTTP API (`GET /v1/dashboard/forecast`)
  and the MCP `dashboard_forecast` tool produce identical bucketing from a
  single implementation.
- `DynStore` is now a re-export of `croniq-store::traits::Store`. The local
  `StoreExt` supertrait shim in `croniq-server::store` is removed.
- `humanizeScheduleError` (UI) accepts a `managedBy` context so a 409 on a
  non-DSL row renders the correct ownership message instead of a generic
  conflict toast.
- 409 errors on edit dialogs render inline next to the field instead of
  surfacing as a toast; the dialog stays open so the user can correct.

### CI/Build

- `actions/setup-node` bumped from a v4 SHA (Node 20 entrypoint) to v6.4.0,
  removing the "Node.js 20 is deprecated" warning that was being emitted on
  every CI run after the GitHub Actions Node 20 deprecation took effect.

## [0.6.0] - 2026-04-27

### Added

- `PUT /v1/schedules/{trigger_id}` patches API-managed trigger fields
  (`cron_expression`, `timezone`, `enabled`); DSL-managed rows return 409.
  The live scheduler is updated atomically via `Remove + AddJob`.
- Schedule create/edit dialog: pencil icon on each row seeds the form from
  the existing trigger; Builder/Advanced toggle for the cron expression,
  shared with the DSL generator.
- Dashboard stale-data banner: when the most recent execution is older than
  5 minutes, a banner appears above the Live Activity feed (30-second tick)
  with a link to `/runners` for investigation.
- Silence dividers in the activity feed between rows more than 30 minutes
  apart (`silence · 4h` instead of stacked timestamps).
- Standalone Croniqfile DSL generator at `/generator.html` with live
  `<output aria-live="polite">` and Copy button — matches the in-app
  Schedule and Calendar panels.
- WASM bridge for `croniq-config` via `wasm-pack`; the React UI calls
  `format_calendar_rules` and `format_schedule_inner` for canonical DSL
  preview output.
- Animated terminal demo on the landing page (typewriter effect, two tabs:
  `croniq quickstart` / `croniq jobs list`, autoplay on scroll, replay
  button).
- Install tabs on the landing page replacing the static install list:
  docker / brew / cargo / curl with copy buttons.
- Landing page footer with DSL Generator link, Changelog, contact email,
  Impressum, Datenschutz.
- "Trigger now" button on the JobDetail header next to "Copy job key";
  disabled when the job is inactive.

### Changed

- **Calendar rule editor rebuilt** in both surfaces (in-app
  `CalendarRuleBuilder` and `/generator.html`). Weekly: 7 day-toggle buttons
  plus Weekday / Weekend / Every-day presets. Monthly: 31 ordinal toggles
  plus "last day" plus 1st / 15th / Last presets. Annual: month `<select>`
  plus day `<input>` with live "Jan 25" preview. Window: two
  `<input type="time">` joined "to". Timezone: typeahead via
  `TimezoneInput` (in-app) / shared `<datalist>` (standalone).
- **Active-day DSL expansion**: parser accepts `Mon..Fri` ranges and
  `weekday` / `weekend` aliases; expands inclusively (wraps for long-weekend
  rotations like `Fri..Mon`). Weekdays are case-insensitive in 3-letter and
  full forms. The formatter emits 3-letter capitalised aliases
  (`weekday`, `Mon..Wed`) instead of quoted full names — output is stable
  round-trip.
- JobDetail header: relabeled `UPDATED` → `LOADED` for DSL-managed jobs
  (detected via `schedules.managed_by`); `Runner` → `Assigned Runner`.
- Timezone combobox is portaled to `<body>` so it floats above modal
  dialogs. Free-text validation: non-IANA values render with inline error
  and red border; empty stays valid (server falls back to UTC).
- `/generator.html` emits DSL into `<output aria-live="polite">` (was
  plain `<pre>`) for screen-reader consistency.

### Fixed

- **Weekday range expansion bug**: `Mon..Fri` previously dropped middle
  days, so calendars using ranges fired only on Monday and Friday instead of
  all five. Fixed by computing inclusive weekday ranges.
- **Docker build regression in the WASM bridge**: added a `wasm-builder`
  stage pinned to `$BUILDPLATFORM`, fetches a pre-built `wasm-pack`
  binary, copies the WASM artefacts into `ui/src/lib/wasm/` before
  `npm run build`. `build-wasm.sh` trusts existing artefacts in the
  Docker context so CI does not re-build inside the container.
- Timezone combobox: option clicks now properly select; the outside-click
  predicate now checks `listboxRef` so listbox clicks no longer dismiss.
- UI polish bundle: copy buttons, confirm dialogs on destructive actions,
  relative-time + ISO timestamps in tooltips, theme follows OS by default,
  pagination on long lists, dead-letter id surfaced in the table row.
- Responsive sidebar on narrow viewports; live polling on executions and
  dead-letter pages refreshes without manual reload.
- Scope picker sync (form state stayed stale on add/remove); fragment keys
  on list rendering; mutation toasts on success and failure paths; dialog
  labels matching their bound fields.
- UTF-8 string lexing in the Croniqfile parser; the schedule pluralisation
  rule now produces correct singular forms (`every 1 minute`, not
  `every 1 minutes`).
- Release workflow clones the tap repo for the formula update; the local
  `Formula/croniq.rb` was deleted in v0.5.0 so the previous in-place edit
  path no longer existed.

### Performance

- Multi-arch Docker build split across native runners: `ubuntu-latest`
  (amd64) and `ubuntu-24.04-arm` (arm64 native, no QEMU). Each platform
  caches independently; a `docker-merge` job stitches the manifests by
  digest into a single multi-arch list. Wall time ~10–15 min, down from
  ~60 min.
- Docs-only PRs skip the Docker build and release-binary jobs by detecting
  changes against `docs/`, `site/`, `README*`, and `CHANGELOG*`.

### Documentation

- `croniq-server --help` documents the `RUST_LOG` env var for
  level/per-module log control.

## [0.5.0] - 2026-04-25

### Added

- Per-handler scope checks on every authenticated endpoint. Tokens must
  carry the matching scope (e.g. `jobs:write`, `dead-letters:write`,
  `runners:read`, `work:poll`) or the wildcard `admin` scope; missing
  scope returns 403. The scope catalog lives in `croniq_auth::Scope` —
  see the README's *Scopes* section for the full table. Auth-disabled
  mode (no `pull_api.auth` and no `CRONIQ_JWT_SECRET`) keeps working for
  local dev: the middleware injects a synthetic admin context so the
  per-handler checks pass through.
- `croniq init --scopes a,b,c` mints a default API client with a narrow
  scope set instead of the implicit `[admin]`. Demo + quickstart still
  default to admin so `docker compose up` is unchanged.
- SIGHUP signal triggers a Croniqfile reload without restarting the server
  (Unix only). Matches the long-standing `kill -HUP <pid>` daemon convention
  so `docker compose kill -s HUP croniq` picks up Croniqfile edits without
  disturbing lease-active executions.
- `POST /v1/admin/reload-config` endpoint re-reads the Croniqfile and
  reconciles the live scheduler. Supports `?dry_run=true` to validate and
  return a diff summary without applying. Requires the `admin` auth scope.
  Validation failures return `422` with `line` and `column` when available.
- `croniq_config_reload_total{result=...}` Prometheus counter with labels
  `success`, `validation_error`, and `apply_error`.
- Structured position info on parse errors: `LoadError::Parse` now carries
  optional `line` and `column` fields derived from the parser's source spans.
- `ExecutionStore::create_execution_and_advance_job_state` — new trait
  method that commits the execution row + the advanced `job_state`
  (`next_fire_at`, `fire_count`) in a single transaction. Used by the
  scheduler tick to close the duplicate-fire-on-restart race; see
  *Fixed* below.

### Changed

- **Scheduler tick is now atomic.** Persisting an execution and
  advancing the trigger's `next_fire_at` previously happened in two
  separate writes, so a crash between them left the execution in the DB
  while the trigger still pointed at the old fire time — on restart the
  trigger fired again and produced a duplicate. Both writes now commit
  in one transaction; if the persist fails the in-memory `mark_fired`
  advance is rolled back so the next tick re-attempts cleanly.
- **Scheduler queue-overflow check is now O(1) per trigger.** The tick
  used to call `peek_n(1000)` and filter on `job_key` to count queued
  executions per job — O(min(queue_len, 1000)) per trigger per second.
  `WorkQueue` now maintains a per-job counter HashMap that is updated
  in lockstep with `enqueue` / `dequeue` / `remove` / `drain`, and the
  scheduler reads it via a single `count_for_job` lookup. Side benefit:
  the previous 1000-item cap silently under-counted for jobs deeper in
  the queue — now correct for any depth.
- The `--watch` file-watcher reload path now preserves API-registered
  triggers through a Croniqfile swap. Previously these triggers were dropped
  on reload because the scheduler's in-memory trigger map was fully replaced
  without re-merging API-managed entries from the store.
- `SchedulerCommand` has a new `Reload { triggers, jobs, ack }` variant used
  by the admin endpoint to swap state atomically and await confirmation.
- `--data-dir` now falls back to `$CRONIQ_DATA_DIR` when not set explicitly,
  matching how the Docker entrypoint already resolves it. The `CMD` in the
  official image no longer hardcodes the path so `docker run -e
  CRONIQ_DATA_DIR=…` overrides apply consistently to first-run init *and*
  the running server.
- The release workflow rewrites the workspace `version` to match the pushed
  tag at build time, so `--version` output (and the MCP server's
  identification handshake) always reflects the released version without
  requiring a manual `Cargo.toml` bump per release.
- `parse_duration_secs` now returns `Result<u64, String>` instead of
  silently falling back to 120s on malformed input. The boot path
  bubbles a specific error so a typo in `pull_api.lease_ttl` fails
  loudly instead of becoming a 2-minute lease nobody asked for.

### Performance

- Migration `005_perf_indexes` adds covering indexes that the two hot
  query paths actually use. Measured on 50k executions:
  - `find_queued_executions` (scheduler restore on boot):
    `state-only index + TEMP B-TREE FOR ORDER BY` (~2.8 ms)
    → composite `(state, fire_at)` walked in order (~0.04 ms) — **~70× faster**
  - `GET /v1/executions ORDER BY created_at DESC LIMIT 50`:
    full `SCAN executions` (~16 ms)
    → walks `idx_executions_created_at` (~0.02 ms) — **~720× faster**

### Fixed

- `apiDelete()` in the React UI silently treated 4xx/5xx responses as
  success (it only branched on 401). React Query's mutation success
  path then invalidated the cache, leaving the user looking at a
  "deleted" item that still existed. It now throws on `!res.ok`,
  matching `apiFetch()`.
- `install.sh` was hard-failing on every existing release because v0.4.0
  shipped without `SHA256SUMS` (404 → `set -e` aborts) and the next
  release would have written wrong paths into the manifest anyway. The
  installer now treats a missing manifest as a soft warning, and
  `release.yml` writes basenames so `sha256sum --check` finds them.
- Dockerfile used `npm install --frozen-lockfile`, a yarn/pnpm flag that
  npm silently ignores. The lockfile was never enforced. Switched to
  `npm ci`.
- `croniq init --api-key` previously produced a client locked to the
  hardcoded `[admin]` scope; combined with the new scope enforcement,
  this made non-admin keys impossible to mint via the CLI. The new
  `--scopes` flag fixes that.

### Security

- Bumped `jsonwebtoken` from 9 to 10 (advisory GHSA-c9xv-9rwj-9whw —
  type confusion that could lead to authorization bypass) and pulled in
  the `rust_crypto` feature, which 10.x requires explicitly.
- Bumped transitive `rustls-webpki` to ≥0.103.13 (DoS via panic on
  malformed CRL BIT STRING).
- Bumped transitive `postcss` to ≥8.5.10 (XSS in CSS Stringify).

### Removed

- `Formula/croniq.rb` is no longer kept in this repo. The Homebrew formula
  lives in `nuetzliches/homebrew-tap` and is updated by the release
  workflow; the local copy was a stale template (`version "0.1.0"` and
  zero-`sha256` placeholders) that confused first-time contributors.

### CI

- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets
  -- -D warnings`, and `npm run lint` are now enforced. Test-code
  warnings (`unused must_use`, `unit_arg`, stale imports) that had
  accumulated under the old non-`--all-targets` clippy invocation are
  cleaned up.

[Unreleased]: https://github.com/nuetzliches/croniq/compare/v0.51.1...HEAD
[0.51.1]: https://github.com/nuetzliches/croniq/compare/v0.51.0...v0.51.1
[0.51.0]: https://github.com/nuetzliches/croniq/compare/v0.50.0...v0.51.0
[0.50.0]: https://github.com/nuetzliches/croniq/compare/v0.49.0...v0.50.0
[0.49.0]: https://github.com/nuetzliches/croniq/compare/v0.48.1...v0.49.0
[0.48.1]: https://github.com/nuetzliches/croniq/compare/v0.48.0...v0.48.1
[0.48.0]: https://github.com/nuetzliches/croniq/compare/v0.47.1...v0.48.0
[0.47.1]: https://github.com/nuetzliches/croniq/compare/v0.47.0...v0.47.1
[0.47.0]: https://github.com/nuetzliches/croniq/compare/v0.46.0...v0.47.0
[0.46.0]: https://github.com/nuetzliches/croniq/compare/v0.45.0...v0.46.0
[0.45.0]: https://github.com/nuetzliches/croniq/compare/v0.44.0...v0.45.0
[0.44.0]: https://github.com/nuetzliches/croniq/compare/v0.43.0...v0.44.0
[0.43.0]: https://github.com/nuetzliches/croniq/compare/v0.42.1...v0.43.0
[0.42.1]: https://github.com/nuetzliches/croniq/compare/v0.42.0...v0.42.1
[0.42.0]: https://github.com/nuetzliches/croniq/compare/v0.41.0...v0.42.0
[0.41.0]: https://github.com/nuetzliches/croniq/compare/v0.40.0...v0.41.0
[0.40.0]: https://github.com/nuetzliches/croniq/compare/v0.39.1...v0.40.0
[0.39.1]: https://github.com/nuetzliches/croniq/compare/v0.39.0...v0.39.1
[0.39.0]: https://github.com/nuetzliches/croniq/compare/v0.38.0...v0.39.0
[0.38.0]: https://github.com/nuetzliches/croniq/compare/v0.37.0...v0.38.0
[0.37.0]: https://github.com/nuetzliches/croniq/compare/v0.36.0...v0.37.0
[0.36.0]: https://github.com/nuetzliches/croniq/compare/v0.35.2...v0.36.0
[0.35.2]: https://github.com/nuetzliches/croniq/compare/v0.35.1...v0.35.2
[0.35.1]: https://github.com/nuetzliches/croniq/compare/v0.35.0...v0.35.1
[0.35.0]: https://github.com/nuetzliches/croniq/compare/v0.34.0...v0.35.0
[0.34.0]: https://github.com/nuetzliches/croniq/compare/v0.33.0...v0.34.0
[0.33.0]: https://github.com/nuetzliches/croniq/compare/v0.32.0...v0.33.0
[0.32.0]: https://github.com/nuetzliches/croniq/compare/v0.31.0...v0.32.0
[0.31.0]: https://github.com/nuetzliches/croniq/compare/v0.30.0...v0.31.0
[0.30.0]: https://github.com/nuetzliches/croniq/compare/v0.29.0...v0.30.0
[0.29.0]: https://github.com/nuetzliches/croniq/compare/v0.28.0...v0.29.0
[0.28.0]: https://github.com/nuetzliches/croniq/compare/v0.27.0...v0.28.0
[0.27.0]: https://github.com/nuetzliches/croniq/compare/v0.26.0...v0.27.0
[0.26.0]: https://github.com/nuetzliches/croniq/compare/v0.25.0...v0.26.0
[0.25.0]: https://github.com/nuetzliches/croniq/compare/v0.24.1...v0.25.0
[0.24.1]: https://github.com/nuetzliches/croniq/compare/v0.24.0...v0.24.1
[0.24.0]: https://github.com/nuetzliches/croniq/compare/v0.23.0...v0.24.0
[0.23.0]: https://github.com/nuetzliches/croniq/compare/v0.22.3...v0.23.0
[0.22.3]: https://github.com/nuetzliches/croniq/compare/v0.22.2...v0.22.3
[0.22.2]: https://github.com/nuetzliches/croniq/compare/v0.22.1...v0.22.2
[0.22.1]: https://github.com/nuetzliches/croniq/compare/v0.22.0...v0.22.1
[0.22.0]: https://github.com/nuetzliches/croniq/compare/v0.21.0...v0.22.0
[0.21.0]: https://github.com/nuetzliches/croniq/compare/v0.20.1...v0.21.0
[0.20.1]: https://github.com/nuetzliches/croniq/compare/v0.20.0...v0.20.1
[0.20.0]: https://github.com/nuetzliches/croniq/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/nuetzliches/croniq/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/nuetzliches/croniq/compare/v0.17.3...v0.18.0
[0.17.3]: https://github.com/nuetzliches/croniq/compare/v0.17.2...v0.17.3
[0.17.2]: https://github.com/nuetzliches/croniq/compare/v0.17.1...v0.17.2
[0.17.1]: https://github.com/nuetzliches/croniq/compare/v0.17.0...v0.17.1
[0.17.0]: https://github.com/nuetzliches/croniq/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/nuetzliches/croniq/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/nuetzliches/croniq/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/nuetzliches/croniq/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/nuetzliches/croniq/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/nuetzliches/croniq/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/nuetzliches/croniq/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/nuetzliches/croniq/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/nuetzliches/croniq/compare/v0.9.1...v0.10.0
[0.9.1]: https://github.com/nuetzliches/croniq/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/nuetzliches/croniq/compare/v0.7.0...v0.9.0
[0.7.0]: https://github.com/nuetzliches/croniq/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/nuetzliches/croniq/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/nuetzliches/croniq/releases/tag/v0.5.0
