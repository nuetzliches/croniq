# Changelog

## 0.9.1 - 2026-12-15

### Changed

- **The `schedule` docs no longer promise crontab syntax.** The doc comment
  said "a 5-field crontab expression", which the server never ran; it now
  names interval shorthand (`5m`, `1h`) and Croniqfile schedule lines
  (`every day at 02:00`), and says that the server refuses standard cron with
  `400 invalid_schedule` (from 0.52) and `croniq convert` translates it
  (#1004). No runtime change.
- **Published through npm Trusted Publishing.** The release workflow trades
  its GitHub OIDC token for a short-lived publish credential instead of a
  stored npm token; provenance stays attached.
- Dependency updates in the dev tooling (typescript-eslint, minimatch 11 via
  an `overrides` entry, cross-spawn, `@types/node` patch). No runtime
  dependency changed.

## 0.9.0 - 2026-10-26

### Changed

- **Node.js 22.12 is the minimum.** `engines` moves from `>=20.0.0` to
  `>=22.12.0`, and CI tests Node 22, 24 and 26 instead of 20, 22 and 24.
  Node 20 reached end of life on 2026-04-30, and the test toolchain (vitest 5)
  no longer runs on it, so a Node 20 install was about to become untested. No
  runtime code changed; stay on 0.8.x while you are still on Node 20. The
  README, which still said Node 18, now says 22.12. Dev dependencies: vitest
  and `@vitest/coverage-v8` 5, `@types/node` 22 (the types follow the lowest
  supported Node, so the SDK cannot start using APIs newer than its floor).

## 0.8.0 - 2026-10-26

### Changed

- **The poll retry delay is jittered by ±20 % (review 2026-10-24, K-9).** With
  a fixed `pollRetryDelayMs` every runner that saw the same outage retried in
  lockstep and hit a restarting server at the same moment. Each wait is now
  drawn uniformly from 0.8–1.2 × the configured delay.

### Fixed

- **A failed ack is retried instead of costing a second run of the job
  (review 2026-10-24, K-1).** The ack was sent once. A handler that had already
  succeeded and then lost its ack to a connection reset or a request timeout
  was dropped from the in-flight set, the server's stale-claim reaper requeued
  it, and the job ran again. The ack (also the failure ack for a refused
  assignment) now gets up to three attempts, about 1 s and then 2 s apart, on a
  transport error, a request timeout or a 5xx; a 4xx is the server's final
  answer and is not retried. The execution stays in flight until the ack is
  done. Pinned by conformance cases 23–25.
- **After the drain timeout the failure ack is still delivered (review
  2026-10-24, K-4).** Once `drainTimeoutMs` elapsed and the remaining handlers
  were hard-cancelled, `run()` waited a fixed 1 s for their acks and then
  returned, abandoning a slow ack and leaving the execution `claimed` until the
  reaper found it. It now waits until the acks (with their retries) are done,
  bounded by the request timeout times the number of attempts plus the retry
  pauses. Pinned by conformance case 26.
- **A dispatch that rejects no longer becomes an unhandled rejection.** The
  fire-and-forget dispatch chain had no `.catch`, so an exception escaping it —
  a throwing custom logger, for example — would terminate the process under
  Node's default unhandled-rejection mode. It is now logged.

### Removed

- **The unused `@opentelemetry/api` dependency (review 2026-10-24, K-7).** No
  module imported it, yet it was installed into every consumer's tree, and the
  README called the SDK "OpenTelemetry-ready". The SDK emits no spans; the
  README now says so.

## 0.7.2 - 2026-10-08

### Fixed

- **A freed slot ends the at-capacity back-off
  ([#845](https://github.com/nuetzliches/croniq/issues/845)).** At
  `maxInflight` the poll loop waited the full `capacityBackoffMs` before
  polling again, even when a handler finished a few milliseconds into it. With
  short handlers the back-off, not the work, set the pace of dispatch: a wave
  of jobs drained at `maxInflight` per back-off. The wait now ends as soon as
  an in-flight execution completes; `capacityBackoffMs` is an upper bound that
  still keeps a full runner from polling in a tight loop.

## 0.7.1 - 2026-10-06

### Fixed

- **Work delivered on an at-capacity poll is run instead of dropped
  ([#817](https://github.com/nuetzliches/croniq/issues/817)).** The poll loop
  skipped `response.work` whenever it was at `maxInflight`, assuming the
  server never hands out work then. The server had already claimed whatever
  it returned, so a dropped assignment stayed `claimed` until its timeout plus
  grace — for a `singleton` job, every later run waited behind it. The
  TypeScript SDK did not trigger this itself (its count and in-flight list are
  read synchronously together), but now dispatches every assignment the
  server returns before applying `capacityBackoffMs`, and derives the decision
  from the same snapshot the request carries.

## 0.7.0 - 2026-10-01

### Fixed

- **An ack can no longer hang forever and keep its execution in flight
  ([#792](https://github.com/nuetzliches/croniq/issues/792)).** The ack carried
  no timeout and a signal nothing ever aborted. An ack stuck on a half-open
  connection therefore never settled, the execution stayed in the in-flight set
  every poll reports, and the server kept renewing its lease. Ack, lease
  renewal, log-event push and job self-registration are now bounded by the new
  `requestTimeoutMs` runner option (default 30 000 ms).

## 0.6.0 - 2026-09-18

### Added

- **`coalesced` on the trigger result
  ([#763](https://github.com/nuetzliches/croniq/issues/763)).** `true` when the
  server folded this trigger into an execution that was already queued for the
  job, because the job declares `coalesce`
  ([#759](https://github.com/nuetzliches/croniq/issues/759)). The execution id
  is then that execution's and nothing was enqueued.

  Kept distinct from `deduplicated` even though both mean "no new execution": a
  dedup hit can name an execution that started *before* the call, while a fold
  only ever names one that starts after it, because a claimed execution is
  never a fold target. A producer deciding whether its signal still gets acted
  on needs that difference.

  Servers without `coalesce` support omit the field and it reads as `false`, so
  this is additive for every existing caller.

## 0.5.0 - 2026-09-02

### Fixed

- **Empty trigger optionals are omitted from the request body instead of being
  sent ([#553](https://github.com/nuetzliches/croniq/issues/553)).** `triggerJob` now checks emptiness, not just `undefined`.
  An explicitly empty `metadata` / `require` / `prefer`, or a blank `timeout`
  or `idempotency_key`, is now treated as absent rather than serialised.

  This matters because of what the server does with an absent value: since
  [#549](https://github.com/nuetzliches/croniq/issues/549) and
  [#551](https://github.com/nuetzliches/croniq/issues/551), omitting `require`
  or `timeout` means *inherit the job's configured value*, so an empty one on
  the wire was only a second spelling of a message that already had one — and
  `"timeout": ""` is not a parseable duration, so sending it handed the runner
  a broken value where omitting it inherits the job's own.

  As of [#559](https://github.com/nuetzliches/croniq/issues/559) the server
  rejects a non-blank unparseable `timeout` with `400`; a blank one still
  counts as absent, which is exactly what this release now sends.

## 0.4.0 - 2026-08-21

### Added

- **A ceiling on consecutive authentication failures
  ([#473](https://github.com/nuetzliches/croniq/issues/473)).** New `maxConsecutiveAuthFailures` option (default `3`, range `[1, 100]`) budgets
  consecutive `401 Unauthorized` responses to `POST /v1/work/poll`. On
  exhaustion the runner stops with the new exported `AuthFailedError`, which carries the streak length and
  names the remedy: restart with the current key. The counter resets on a
  successful poll and on any other failure — a 5xx says nothing about whether
  the credential is valid.

  **Behaviour change.** A `401` was previously classified as transient, so a
  runner whose key was revoked retried it every poll interval forever. The
  credential is read once, at construction, and never re-read, so retrying
  could not clear it: the process stayed up, looked healthy, did nothing, and
  never exited non-zero — which meant no supervisor ever restarted it, and
  restarting is exactly what would have picked up the new key.

  Unlike the `403` of #437 the first `401` is *not* fatal. Key rotation hands
  over by installing the new key and giving the old one an expiry
  ([#471](https://github.com/nuetzliches/croniq/issues/471)), so dying on a
  single rejection would turn a narrow race around that handover into an
  outage. Conformance case `17-poll-401-auth-ceiling.yaml` pins the contract on
  the wire across all five runner bindings.

- **A ceiling on consecutive poll conflicts ([#466](https://github.com/nuetzliches/croniq/issues/466)).** New `maxConsecutivePollConflicts` option (default `3`, range `[1, 100]`) budgets consecutive `409 Conflict` responses to `POST /v1/work/poll`. On exhaustion `run()` rejects with the new exported `PollInstanceConflictError`, which carries `runnerId` and `consecutiveCount` and names the remedy: stop the duplicate process or rotate the `runner_id`. The counter resets on a successful poll or on any non-409 failure (5xx, network, timeout), which say nothing about instance ownership.

  **Behaviour change.** A sustained `409` previously retried forever. One conflict is still transient — a deposed instance may win its identity back, and conformance case 11 pins that it is retried — but a *streak* of them is a duplicate deployment, two processes started with the same fixed `runnerId`, and retrying that forever left the misconfiguration behind a warning that scrolled past. The runner now exits so the process can fail non-zero and reach monitoring, matching what the Rust and .NET SDKs have done since [#134](https://github.com/nuetzliches/croniq/issues/134) sub-item 1. Set the option to `100` to get close to the old behaviour. The `403` half was already symmetric across the SDKs (#437/#458); this closes the `409` half.

  Conformance case `16-poll-409-conflict-ceiling.yaml` pins the contract on the wire and now runs green in all five bindings — including .NET, whose implementation had no corpus coverage until now.

### Fixed

- **A `403` on the work endpoints is fatal ([#437](https://github.com/nuetzliches/croniq/issues/437)).** Since server issue #436 bound a runner's identity to the authenticated caller, `/v1/work/*` answers `403` when the credential does not own the `runner_id` the request names. The poll loop retried that forever on `pollRetryDelayMs`, so a fenced-out runner looked idle rather than misconfigured. A `403` is permanent — no retry can clear it — so `run()` now rejects with the new exported `RunnerOwnershipDeniedError` on the first one. It carries `runnerId` and names both fixes: give the runner its own `runner_id`, or release the existing binding with `DELETE /v1/runners/{id}`. The drain step still runs first, so in-flight handlers get their grace period before the rejection surfaces.

- **A `403` on ack, renew or log events is visible ([#437](https://github.com/nuetzliches/croniq/issues/437)).** These paths never inspected the status, so an ownership refusal was indistinguishable from a 5xx: `logger.debug` for renew, `logger.warn` for a dropped log batch. Each now logs at `logger.error` with the remedy, because each has its own consequence — an unacked execution stays claimed until its lease expires, a refused renew means the lease expires mid-handler, and a refused batch means the execution produces no log output. Renew's `404`/`409` — routine when a renew races the runner's own completion, see server issue #438 — stay at `debug`.

### Security

- **HTTPS is required for a non-loopback `serverUrl` ([#440](https://github.com/nuetzliches/croniq/issues/440)).** `serverUrl` was only checked for parseability, so an operator who kept the documented `http://localhost:4000` shape and swapped in a real host shipped the API key as a cleartext `Authorization` header on every poll — and, because undici honours `HTTP_PROXY` by default, through any configured proxy as well. `resolveOptions` (i.e. `createRunner`) and the `CroniqTriggerClient` constructor now validate the scheme up front, so a misconfiguration fails fast instead of on the first poll. `https://` is always accepted; `http://` only when the host is loopback (`localhost`, `127.0.0.0/8`, `::1`, including `[::1]`), keeping the documented quickstart working; anything else throws a `TypeError` naming the URL and the opt-in. The new `allowInsecureHttp: true` option accepts a cleartext URL deliberately and emits one loud `logger.warn` instead. `CroniqTriggerClientOptions` gained a `logger` option so that warning can be routed; `isLoopbackHostname` is exported for callers that want the same classification.

- **`job_key` and `execution_id` no longer reach log messages, and are validated
  on ingest ([#441](https://github.com/nuetzliches/croniq/issues/441)).**
  `dispatcher.ts`, `runner.ts` and `log-writer.ts` interpolated both identifiers
  into their messages via template literals, and `consoleLogger` then wrote the
  message to the console verbatim — so a server-supplied value carrying CRLF
  forged log records and one carrying ANSI escapes reached the operator's
  terminal raw. Both identifiers now travel only in the `fields` map, which is
  rendered with `JSON.stringify` and therefore already escaped, and
  `consoleLogger` escapes control characters (C0 including ESC, DEL, and C1) in
  the message before writing. The runner additionally validates both identifiers
  before dispatching. A `job_key` is refused only for containing a control
  character — C0, DEL or C1 — or exceeding 256 scalar values; every printable
  character in any script is accepted, interior spaces included, because
  `job "billing:monthly invoice" { … }` is legal DSL and `POST /v1/jobs`
  constrains the key not at all. Execution ids keep a narrow
  `a-z A-Z 0-9 - _ . :` charset up to 64 characters, which the server's v4
  UUIDs satisfy strictly. A refused assignment with a *valid* `execution_id` is
  acked as a failure naming the offending field, so it dead-letters rather than
  looping; one whose `execution_id` is itself unsafe is dropped, since nothing
  safely addresses the server.

## 0.3.0 - 2026-07-18

- **`ExecutionContext.scheduledFor`** exposes the trigger's original logical fire time (`Date | null`), stable across retries and dead-letter replays. Use it for time-relative job logic (e.g. the month a report covers) instead of `new Date()`. `null` when the server predates the field — the SDK never falls back to the queue fire time.

## 0.2.0 - 2026-07-15

- First-class producer **trigger client** ([#284](https://github.com/nuetzliches/croniq/issues/284), parity with the .NET SDK [#277](https://github.com/nuetzliches/croniq/issues/277)): `createTriggerClient(...)` / `CroniqTriggerClient.trigger(jobKey, { metadata, require, prefer, timeout, idempotencyKey })` wraps `POST /v1/trigger` and returns `{ executionId, queued, deduplicated }`. Independent of the runner and carries its own `jobs:trigger`-scoped credentials. Unset optionals are omitted from the body; `idempotency_key` drives server-side dedup ([#279](https://github.com/nuetzliches/croniq/issues/279)) with a missing `deduplicated` flag parsed as `false`. A `429` per-job queue-overflow ([#299](https://github.com/nuetzliches/croniq/issues/299)) surfaces as `QueueOverflowError` (subclass of `HttpError`, with `retryAfterMs`); other non-2xx surface as `HttpError`.
- Conformance against the producer trigger cases in [`sdks/conformance/cases-trigger/`](../conformance/cases-trigger) ([#287](https://github.com/nuetzliches/croniq/issues/287)).

## 0.1.0 - 2026-05-25

Initial release. Implements the Croniq runner protocol:

- Poll / ack / renew / events / register endpoints (`/v1/work/*`, `/v1/jobs/register`).
- ESM-first, Node 20+, native `fetch` and `AbortController`.
- Streaming `LogWriter` with batch-by-count, batch-by-time, drain-before-ack semantics.
- Per-execution `AbortSignal` honouring `PollResponse.cancel`.
- Self-registration of schedule-bearing handlers at startup.
- `Authorization: ApiKey {key}` and `Bearer {token}` precedence.
- Persistent runner-id resolution (env → state file → generated).
- Conformance against every runner case in [`sdks/conformance/cases/`](../conformance/cases).
