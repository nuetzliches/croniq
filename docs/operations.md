# Operations

Operational notes for Croniq deployments — environment variables, public
endpoints, and conventions you'll want to know when running a non-toy
instance.

## Public endpoints

These endpoints are reachable without authentication. They are safe to expose
to pre-login UI and to external uptime probes; they return no secrets.

| Endpoint | Purpose |
|---|---|
| `GET /health` | Liveness + queue/runner counters and the maintenance state (see [Maintenance mode](#maintenance-mode)). Used by load balancers and the dashboard. |
| `GET /version` | Build and environment metadata (see below). |

### `GET /version`

```
GET /version  →  200
{
  "version":    "0.23.0",                 // from CARGO_PKG_VERSION
  "git_sha":    "f3aea44",                // short SHA, "unknown" outside a checkout
  "build_time": "2026-05-23T12:35:00Z",   // RFC 3339 UTC, baked in at build
  "env":        "production"              // from CRONIQ_ENV, defaults to "unknown"
}
```

The UI uses this to render the version chip on the login page and a colored
environment badge in the topbar (so an operator doesn't confuse staging with
production at a glance). Operators can also curl it during deploys to
confirm the rollout has actually replaced the previous build.

`version`, `git_sha`, and `build_time` are stamped at compile time by
[`crates/croniq-server/build.rs`](../crates/croniq-server/build.rs); only
`env` is read at request time, so changing `CRONIQ_ENV` does not require a
rebuild — just a restart.

`version` is the same string `croniq-server --version`, the MCP handshake and
alert payloads report, and it tells you which kind of build you are running:

| `version` | Build |
| --- | --- |
| `0.51.1` | A release (tarball, Homebrew, image tag `:0.51.1` / `:latest`). |
| `0.51.1+main.a1c20f2` | An image built from `main` (`:main`, `:<sha>`): the last release plus the commit. Anything after `+` is build metadata, so semver ranks it equal to `0.51.1`. |
| `0.0.0-dev` | Anything else built from source: `cargo build`, devstack, `cargo install --git`. `git_sha` names the commit. |

Non-release builds from 0.49.0 and earlier reported `0.4.0`.

## Image tags

`ghcr.io/nuetzliches/croniq` (and `croniq-server`, `croniq-ui`) is published
under these tags:

| Tag | Moves on | Use |
| --- | --- | --- |
| `:<version>`, `:v<version>` | never | Production. Pin this. |
| `:latest` | every final release (no `-` in the tag) | Trying it out. Never a pre-release, never `main`. |
| `:main` | every push to `main` | Testing unreleased fixes. Not a release. |
| `:<commit sha>` | never | Pinning one `main` build. |

Through 0.49.0, every push to `main` also moved `:latest`, so `:latest` pointed
at whichever had run last, a release or an untagged `main` build. If you
relied on it tracking `main`, switch to `:main`.

## HTTP hardening

### CORS

The server emits CORS headers only when a public app URL is configured
(`server { app_url "…" }` in the Croniqfile, or `CRONIQ_APP_URL`). In the
standard setup — croniq-server serves both the API and the dashboard SPA,
as in the official Docker image — everything is same-origin, no CORS headers
are needed, and none are sent; browsers enforce the same-origin policy
unaided.

When an app URL *is* configured, exactly its origin (scheme + host + port)
is allowed, with the methods and headers the dashboard uses (`GET`, `POST`,
`PUT`, `PATCH`, `DELETE`; `Authorization`, `Content-Type`). There is no
wildcard and `Access-Control-Allow-Credentials` is never set — cross-origin
authentication is Bearer-header only. (The refresh cookie introduced by #454 is
`SameSite=Strict` and same-origin only, so it never participates in a
cross-origin request either; see *Where the dashboard keeps its tokens*.)
Consequences worth knowing:

- Any browser app on a different origin — a custom UI, a status page, an
  embedded panel — needs this server's `app_url` set to that origin, or its
  calls will be blocked. The croniq dashboard itself is never in this
  position: it is same-origin only.

- Non-browser clients (runners, the CLI, curl, SDKs) are unaffected — CORS
  is a browser-side read gate, not authentication.
- `server.app_url` is boot-only (see *Reload vs. restart*): changing it
  requires a restart, and the CORS allowlist follows suit.

### Security headers

Every response — API, dashboard, and `/mcp` — carries:

| Header | Value |
|---|---|
| `X-Content-Type-Options` | `nosniff` |
| `X-Frame-Options` | `DENY` |
| `Referrer-Policy` | `no-referrer` |
| `Content-Security-Policy` | see below |

The CSP is scoped to what the dashboard bundle actually needs: `default-src
'self'`, `script-src 'self' 'wasm-unsafe-eval'` (the schedule builder runs
the DSL parser as WebAssembly), `style-src 'self' 'unsafe-inline'` (style
attributes), `img-src 'self' data:`, `connect-src 'self'`,
`frame-ancestors 'none'`, `object-src 'none'`, `base-uri 'self'`,
`form-action 'self'`. The exact value and per-directive rationale live in
[`hardening.rs`](../crates/croniq-server/src/api/hardening.rs).

The dashboard's `index.html` carries the same policy as a
`<meta http-equiv="Content-Security-Policy">` tag, without `frame-ancestors`
(which a meta tag cannot express), so a `dist/` served by a web server of your
own still runs under a CSP. The header is the one that counts: browsers apply
both, and the two are kept identical. If you serve `dist/` yourself, send
`frame-ancestors 'none'` (or `X-Frame-Options: DENY`) as a header there.

`Strict-Transport-Security` is **not** set by croniq-server: it does not
terminate TLS itself, and HSTS sent over plain HTTP is ignored by browsers
anyway. If you terminate TLS in front of Croniq (reverse proxy, ingress,
load balancer), add HSTS there, e.g.
`Strict-Transport-Security: max-age=31536000` once you are confident the
host will stay HTTPS-only.

### Where the dashboard keeps its tokens

A password or SSO login mints two credentials with very different lifetimes:
an access token (a stateless JWT, one hour) and a refresh token (opaque,
seven days, stored hashed server-side). Until #454 the dashboard kept both in
`localStorage`, which meant any XSS — or a compromised npm dependency
executing at runtime — could lift the refresh token and hold the account for a
week, surviving reloads and outliving the access token that `token_generation`
makes cheap to revoke.

In the standard setup — croniq-server serving both the API and the dashboard,
as the official Docker image does — the split is now:

| Credential | Where it lives | Reachable from JavaScript |
|---|---|---|
| Access token | Memory only (never persisted) | Yes, by design — it is sent as `Authorization: Bearer …` |
| Refresh token | `croniq_refresh` cookie: `HttpOnly; SameSite=Strict; Path=/v1/auth` | **No** |

The cookie's name is `croniq_refresh` unless `CRONIQ_REFRESH_COOKIE` says
otherwise. Browsers keep cookies per host, not per port, so two croniq servers
reached under one host name — staging on `:4001` beside production on `:4000`,
or devstack lanes on `localhost` — share a single `croniq_refresh` slot: a
login on one replaces the other's cookie, and the other's next refresh presents
a token its own database has never issued, so its user is signed out. Give each
server its own name (`CRONIQ_REFRESH_COOKIE=croniq_refresh_staging`). A server
reads and clears only its own cookie and ignores the others. The name must be a
cookie-name token — letters, digits, `-`, `_`, `.` and the other RFC 9110
token characters — and not start with `__Host-` or `__Secure-`, which browsers
honour only on cookies croniq cannot promise to make; anything else stops the
server at boot, and `croniq-server doctor` reports it as critical. Renaming it
on a running deployment signs everyone out once, since the browsers still hold
the token under the old name. The old cookie is not cleared, and the token in
it stays valid until it expires (seven days by default): the browser still
sends it to `/v1/auth`, where the renamed server ignores it. Nothing in the
dashboard changes: the cookie is `HttpOnly`, so the SPA never sees its name.

Consequences worth knowing:

- **A reload starts with no access token.** The dashboard silently calls
  `POST /v1/auth/refresh`, which the browser answers with the cookie, and gets
  a fresh access token. This is why a reload briefly shows a spinner rather
  than the login page.
- **A session now survives past the access token's hour.** A 401 mid-session
  triggers a refresh and a retry instead of dropping the user at the login
  screen.
- **Logging out is a server round-trip.** Clearing a cookie does not revoke
  the token behind it, so `POST /v1/auth/logout` revokes it server-side and
  clears the cookie in the same response.
- **There is still no CSRF surface.** `SameSite=Strict` means the cookie is
  never attached to a cross-site request, only `/v1/auth/refresh` accepts it,
  and the token it mints goes into a response body that a foreign page cannot
  read (CORS is origin-locked — see *CORS* above). Every other API call
  authenticates with an `Authorization` header, so no ambient authority exists
  anywhere else.
- **`Secure` is set only when the server can tell the page is on HTTPS**
  (`Origin`, `X-Forwarded-Proto`, or an `https://` `app_url`). Browsers never
  send a `Secure` cookie back over plain HTTP, so setting it on a plain-HTTP
  deployment would lock everyone out rather than harden anything. Terminate
  TLS in front of Croniq and the flag appears by itself.
- **Non-browser clients are unaffected.** The CLI, curl, the SDKs and any
  scripted flow keep receiving `refresh_token` in the login response body and
  keep passing it in the refresh request body. Cookie delivery is opt-in per
  request (`"refresh_cookie": true`), and a cookie-sourced refresh is the only
  thing that omits the body field.

#### Cross-origin dashboards

A `SameSite=Strict` cookie cannot reach a dashboard served from a different
origin than the API, so such a build would have to keep the refresh token in
`localStorage` — with exactly the exposure described above.

**There is no such build.** The dashboard has no API-base setting: it always
talks to its own origin (`ui/vite.config.ts`). Serve it from
`croniq-server --ui-dir`, or from the `croniq-ui` container behind a proxy
that routes `/v1` to the API on the same hostname — see below. Both are
same-origin and both get the cookie.

Earlier releases shipped a `VITE_API_URL` escape hatch guarded by a
`VITE_ALLOW_LOCALSTORAGE_REFRESH` acknowledgement. The Vue rebuild dropped the
flag rather than carry the guard: an option that always wants talking out of is
better removed than defended. If you genuinely need a cross-origin dashboard,
open an issue — it needs the guard designed back in with it, not the flag alone.

(Local development is unaffected: `npm run dev` proxies `/v1` through the Vite
dev server, so the browser sees a single origin and gets the cookie.)

### Running the dashboard in its own container

The published images are three, built from one `Dockerfile` and always pushed
under the same tags:

| Image | Contains | Target |
|---|---|---|
| `ghcr.io/nuetzliches/croniq` | server binaries **and** the dashboard | `combined` |
| `ghcr.io/nuetzliches/croniq-server` | server binaries only | `server-runtime` |
| `ghcr.io/nuetzliches/croniq-ui` | the dashboard behind nginx | `ui-runtime` |

`ghcr.io/nuetzliches/croniq` is unchanged and remains the supported default —
one container, `--ui-dir` wired up, the quickstart in the README. The other two
exist for deployments that already terminate at a reverse proxy.

#### The rule that is not optional

**A reverse proxy must put the dashboard and the API on one origin.** This is
not a deployment preference; it is what the refresh cookie requires. The cookie
is `HttpOnly; SameSite=Strict; Path=/v1/auth` and a browser will not send it to
a different origin, so a dashboard served from its own hostname falls back to
keeping the refresh token in `localStorage` — the exposure removed in
[#454](https://github.com/nuetzliches/croniq/issues/454), where any XSS can
lift a seven-day credential. See *Where the dashboard keeps its tokens* above.

`croniq-ui` therefore proxies nothing itself. It serves files on `:8080` and
that is all; routing is the front proxy's job. Putting a `proxy_pass` inside it
would create a second, undocumented route to the API from a container whose job
is HTML.

#### A worked example

```yaml
services:
  proxy:
    image: caddy:alpine
    ports: ["8080:80"]
    volumes: ["./Caddyfile:/etc/caddy/Caddyfile:ro"]
    depends_on: [ui, server]

  ui:
    image: ghcr.io/nuetzliches/croniq-ui:0.51.1   # same tag as the server
    restart: unless-stopped

  server:
    image: ghcr.io/nuetzliches/croniq-server:0.51.1
    restart: unless-stopped
    volumes:
      - croniq-data:/var/lib/croniq
      - ./Croniqfile:/etc/croniq/Croniqfile:ro
    environment:
      CRONIQ_DATA_DIR: /var/lib/croniq
      # Pin the public URL so invitation and reset links are not derived from
      # forwarded headers.
      CRONIQ_APP_URL: https://croniq.example.com

volumes:
  croniq-data:
```

```caddy
:80

# Everything the API owns, by prefix. `handle` (not `handle_path`) leaves the
# path untouched — croniq-server serves these paths as-is.
handle /v1/* {
	reverse_proxy server:4000
}
handle /health {
	reverse_proxy server:4000
}
handle /version {
	reverse_proxy server:4000
}
# Only if the MCP HTTP transport is enabled in the Croniqfile.
handle /mcp* {
	reverse_proxy server:4000
}

# Everything else is the dashboard.
handle {
	reverse_proxy ui:8080
}
```

`/metrics` is deliberately absent: it belongs on an internal interface, not
behind the public proxy — see the next section.

Terminate TLS at the proxy. The refresh cookie only gains its `Secure` flag
when the server can tell the page is on HTTPS, which it reads from `Origin`,
`X-Forwarded-Proto`, or an `https://` `app_url`.

#### Keep the tags in lockstep

All three images are published together under the same tags by the same
workflow run, and they are meant to be deployed that way. Pinning
`croniq-ui:0.51.1` against `croniq-server:0.51.0` gives you a dashboard calling
endpoints its server may not have; the failure is a scattering of 404s rather
than a clear message.

The combined image cannot have this problem — one digest, both halves — which
is one of the reasons it stays the default.

The dashboard also **tells you** when the two do not match. Each
released bundle is stamped with its version at build time and compares that
against `GET /version` on load; a mismatch raises a dismissible banner naming
both, and a line on the sign-in page in case the mismatch is what is stopping
you signing in.

It is a warning, not a refusal. A mismatched pair is usually still mostly
functional, and locking you out of your own dashboard over a version string
would be worse than the skew. Dismissing it is remembered for *that pair only*
— change either half into a different mismatch and it comes back.

Two things it deliberately does not do. It says nothing when either side's
version is unknown, so a dashboard built from source and a pre-`/version`
server both stay quiet rather than crying wolf. And it compares exactly rather
than by major or minor: all three images ship under one tag from one run, so
any difference at all means they were pinned apart by hand, and treating a
patch difference as fine would invent a compatibility promise this project has
not made.

#### What the dashboard container serves

`croniq-ui` sends the same response headers croniq-server does when it serves
the bundle itself: `Content-Security-Policy` identical to
`croniq_server::api::hardening::CONTENT_SECURITY_POLICY` (a unit test asserts
the two have not drifted), `nosniff`, `DENY`, `no-referrer`, a year of
`immutable` on `/assets/*` and `no-cache` on the document. It answers
`/healthz` for container health checks without reaching through to the API.

### Keep `/metrics` on an internal interface

The Prometheus endpoint is unauthenticated by design (the standard scrape
pattern) and lives on its own opt-in listener
(`observability { metrics { listen :9900 } }`). It exposes job keys, queue
depths, and runner names — operational data, not secrets, but nothing that
belongs on the public internet either. Bind it to an internal address
(`listen "127.0.0.1:9900"` or an internal network interface) or restrict it
with firewall/network-policy rules; a bare port form like `listen :9900`
binds `0.0.0.0`.

## Environment variables

A complete table of supported variables lives in
[the project README](../README.md#environment-variables). The ones below are
specific to operational concerns and may be worth calling out separately.

### `CRONIQ_ENV`

Free-form label identifying the deployment environment. Surfaced by
`GET /version` as the `env` field and rendered as a badge in the UI when the
value is anything other than `production`.

| Value | Default | Notes |
|---|---|---|
| `CRONIQ_ENV` | `unknown` | Conventional values: `production`, `staging`, `dev`, `preview`. The UI treats `production` as the implicit default and shows no badge for it. |

The label is non-sensitive (no hostnames, no internal IPs) and is exposed
publicly via `/version`. Don't put credentials, infrastructure tags, or
anything you wouldn't print on a sticker into this variable.

### Login throttling behind a reverse proxy (`CRONIQ_TRUSTED_PROXIES`)

`POST /v1/auth/login` and `POST /v1/auth/login/totp` are rate-limited in
memory, per client address, over a sliding five-minute window:

- at most **30 failed attempts** for one (client address, username) pair;
- at most **300 failed attempts** from one client address, all usernames
  together.

Only failures count: an attempt that ends in a sign-in (or in the TOTP or
enrolment step that follows a correct password) is given back. A refused
attempt gets `429` with `"error": "rate_limited"`. The per-account lockout
applies independently: five failed attempts in a row — a wrong password, or a
wrong TOTP or recovery code after the right password — lock the account for
15 minutes. Each second-factor failure is audited as `auth.totp_failed`.

The client address is the TCP peer. Behind a reverse proxy that peer is the
proxy, so every user shares its budget unless Croniq is told to believe the
proxy's `X-Forwarded-For` header:

```sh
CRONIQ_TRUSTED_PROXIES="10.0.0.0/8, 127.0.0.1"
```

The value is a comma-separated list of addresses and CIDR ranges (IPv4 and
IPv6). For a request whose peer is in the list, Croniq walks
`X-Forwarded-For` from right to left, skips entries that are themselves
trusted, and uses the first one that is not. A request from any other peer is
keyed on that peer, whatever headers it carries — on a directly exposed
server the header is whatever the client wants it to be. List only proxies
you run, and make sure each one appends to `X-Forwarded-For` rather than
passing a client-supplied value through unchanged (nginx:
`proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`). An entry
that does not parse stops the server at boot.

Without `CRONIQ_TRUSTED_PROXIES`, the per-username key still keeps one
attacked account from using up the budget of every other user behind the
same proxy, but the 300-attempt total is shared. Throttling at the proxy as
well remains a good idea.

### PostgreSQL TLS (`CRONIQ_PG_SSLMODE`, `CRONIQ_PG_ROOT_CERT`)

Applies to the Postgres backend only (built with the off-by-default
`croniq-store/postgres` feature).

Before issue #431 the driver was handed `NoTls` unconditionally. Against a local
database that is harmless; against a remote one the connection password and
every row the auth tables return — password hashes, wrapped TOTP secrets,
API-key hashes — crossed the network in cleartext. The connector is now
rustls-based (no OpenSSL, no C toolchain).

The mode is resolved highest-first from:

1. `sslmode=` in the connection string (libpq spelling, so existing connection
   strings keep working);
2. `CRONIQ_PG_SSLMODE`;
3. the default — see the breaking-change note below.

| Mode | Behaviour |
|---|---|
| `disable` | No TLS. Sane only for a unix socket or a trusted local host. |
| `prefer` | TLS when the server offers it, cleartext when it does not. |
| `require` (also `verify-ca`, `verify-full`) | TLS or no connection at all. |

**Default:** `require` when every host in the connection string is remote,
`prefer` when it is loopback or a unix socket.

**Certificate verification is always on when TLS is used.** There is no
"encrypt but don't check who you're talking to" mode — it stops none of the
attacks this closes. This is stricter than libpq, where plain `require` skips
verification; a Croniq `require` behaves like libpq's `verify-full`.

Roots come from the platform trust store plus the Mozilla bundle.
`CRONIQ_PG_ROOT_CERT` points at a PEM file of additional CAs — an internal PKI,
or Amazon RDS's `rds-ca-…` bundle. An unreadable or empty file is a hard error
rather than a silent fallback, so a typo surfaces at boot instead of as a
confusing handshake failure.

**In the container, "the platform trust store" is one file:**
`/etc/ssl/certs/ca-certificates.crt`, the current Debian bookworm bundle — 150
roots. The image installs no certificate package at all: `ca-certificates` on
Debian pulls in openssl and libssl3, 8.3 MB for a library nothing here links
against, since every TLS path is rustls (issue #599).

The runtime is Alpine, which ships a bundle of its own, and the image
deliberately replaces it. Alpine's carries 119 roots to Debian's 150; 37
certificates are in Debian and not in Alpine, among them DigiCert Global Root
CA, Baltimore CyberTrust Root, GlobalSign Root CA and GTS Root R2 — which is to
say most of what a managed Postgres chains to. Moving the base image was not
also a decision to change who the product trusts, so the bundle was held
constant across the move. CI asserts before publishing that what ships is
byte-identical to a freshly apt-installed Debian bundle.

The practical consequence is that `update-ca-certificates` is not in the image.
To trust a private CA, in order of preference:

1. **`CRONIQ_PG_ROOT_CERT`** — mount the PEM and point at it. This is the
   supported route and the only one scoped to the connection that needs it.
2. **`SSL_CERT_FILE`** — point at a bundle of your own. Read by
   `rustls-native-certs`, so it replaces the platform store wholesale.
3. **Mount over `/etc/ssl/certs/ca-certificates.crt`** — same effect as 2,
   without an environment variable. Remember that you are then pinning the
   whole trust store to whatever you mounted, including as it ages.

Nothing else in the image reads that file. Outbound HTTPS for OIDC discovery
(reqwest) and SMTP (lettre) carry the Mozilla roots compiled in, so they are
unaffected by any of the three.

> **Breaking-ish.** A remote Postgres that does not speak TLS, or presents a
> certificate from a CA the host does not trust, now fails to connect where it
> previously connected in cleartext. The connection error names both escape
> hatches. To keep the old behaviour: `CRONIQ_PG_SSLMODE=prefer` (or `disable`).
> To fix it properly: enable TLS on the server, and add its CA via
> `CRONIQ_PG_ROOT_CERT` if it is privately issued.

### Shell-runner job environment (`CRONIQ_RUNNER_ENV_PASSTHROUGH`)

`croniq-shell-runner` used to copy its entire process environment into every
`runner shell {}` / `runner exec {}` job, so any job author could read the
runner's own `CRONIQ_API_KEY`. Since issue #431 jobs inherit an allowlist
instead: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`, `TZ`, the `LC_*`
/ `LANG` locale set, and the Windows variables a subprocess cannot start without
(`SYSTEMROOT`, `COMSPEC`, `PATHEXT`, `TEMP`, `TMP`, `APPDATA`, `PROGRAMFILES`,
…). `env {}` in the Croniqfile is applied afterwards and still overrides any of
them.

`CRONIQ_*` is never inherited implicitly — that prefix is where the runner's own
credentials live.

`CRONIQ_RUNNER_ENV_PASSTHROUGH` widens the list, as a comma-separated value:

| Value | Effect |
|---|---|
| `MY_TOKEN,OTHER_VAR` | Inherit these names in addition to the allowlist. Naming a `CRONIQ_*` variable explicitly *does* pass it through — that is a deliberate operator act. |
| `*` | Inherit the runner's whole environment, i.e. the pre-#431 behaviour. `CRONIQ_*` is still withheld: a blunt wildcard must not hand out the runner's credentials. |

> **Breaking-ish.** A job that silently relied on an inherited variable —
> `AWS_ACCESS_KEY_ID`, `JAVA_HOME`, a proxy setting — stops seeing it. Declare
> it in the job's `env {}` block, or add it to
> `CRONIQ_RUNNER_ENV_PASSTHROUGH`.

In the same change, a `user` directive the runner cannot honour now **fails the
job** instead of running it as the runner's own user. A non-numeric `user` on
unix, or any `user` off unix, was previously logged and ignored — which meant
the job ran with *more* privilege than it asked for, possibly root. Set a
numeric uid, or drop the directive and run the runner process itself as the
desired user.

`user` switches the group as well. `user 1000` runs the job with the primary
group `/etc/passwd` records for uid 1000, or gid 1000 when the uid has no entry
there; `user "1000:2000"` names the group explicitly. Before that, only the uid
changed, and a root runner started the job with gid 0. Switching accounts needs
a runner running as root, and the published image no longer starts as root:
under the default `croniq` user a job with a `user` directive fails to spawn
with `Operation not permitted`. Run such a pool with `user: "0"` and keep jobs
without a `user` directive out of it, because those run as root.

### Shell alert channel environment (`CRONIQ_ALERT_ENV_PASSTHROUGH`)

A `shell` alert channel runs its command on the server, through `sh -c`. It
does not inherit the server's environment — that holds `CRONIQ_JWT_SECRET`,
the OIDC client secret and every other credential the server was started
with. It gets the same kind of allowlist as a shell-runner job (`PATH`,
`HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`, `TZ`, the locale variables and
the Windows essentials) plus the `CRONIQ_JOB_KEY`, `CRONIQ_EVENT`, … variables
described under the alert rules.

A script that reads something else from the server's environment — a chat
webhook URL, say — needs it named in `CRONIQ_ALERT_ENV_PASSTHROUGH`, a
comma-separated list of exact variable names (no wildcard).

### Shell-runner cancel and timeout behaviour

Since issue #576 a shell/exec job's subprocess is bound to the execution that
owns it. Two operator-visible guarantees follow:

- **Cancelling an execution stops the command.** Before #576 the cancel button
  aborted the runner's bookkeeping only: the execution went to `cancelled`, the
  slot was released, and the command kept running to completion. It now gets
  `SIGTERM` and, if it is still alive 5 s later, `SIGKILL`.
- **The job's `timeout` is enforced by the runner**, with the same
  SIGTERM → 5 s → SIGKILL sequence, and the execution fails with
  `timed out — the command was terminated`. Previously nothing enforced it: the
  server's stale-claim reaper eventually requeued the attempt, which meant a
  *second* copy of a command whose first copy had never stopped — bypassing
  `singleton` and `concurrency_group`, both of which count `claimed` rows.

Two details worth knowing:

- Termination targets the job's **process group**, not just the spawned
  process. This is what makes it work for `runner shell { … }`, where the
  direct child is `sh -c` and the command itself is a grandchild. A side effect
  is that jobs no longer share the runner's process group, so a `Ctrl-C` in an
  interactive runner no longer forwards `SIGINT` into running jobs.
- **On Windows only the spawned process is terminated** — anything it spawned
  in turn survives. The published runner images are Linux, so this affects
  runners built and run on Windows.

A job that deliberately backgrounds a long-lived process and exits is
unaffected on the success path (nothing is signalled when the command exits on
its own), but that background process is inside the group and *will* be
terminated if the execution is cancelled or times out.

### Runner shutdown, lost leases and failed acks

These hold for `croniq-shell-runner`, `croniq-demo-runner` and anything built
on the Rust runner SDK (review 2026-10-24):

- **`SIGTERM` / `Ctrl-C` drain the runner.** It stops polling, gives running
  jobs `RUNNER_DRAIN_TIMEOUT_SECS` (default 8, inside Docker's 10 s stop grace)
  to finish, terminates the rest the way a cancel does and acks them as
  failed ("runner shutting down"), then exits 0. Before, `docker stop` killed
  the runner mid-job: no ack, the claims stayed `claimed` until the stale-claim
  reaper requeued them, and outside a container the commands kept running in
  their own process groups. Raise the drain timeout together with
  `stop_grace_period`.
- **A lost lease stops the job.** When a lease renewal is answered with `404`
  or `409`, the server no longer holds the execution for this runner — the
  claim was reaped after a network partition longer than `timeout + grace`, or
  released at a server restart — and may already have dispatched it
  elsewhere. The runner now terminates the command and acks the execution as
  failed ("lease lost") instead of letting both copies run. A `403` on renewal
  stops renewing after one error line.
- **A failed ack is retried.** A transport error or a 5xx is retried after 1 s
  and 2 s (three attempts); a 4xx is not. Before, one dropped connection on
  the ack made the reaper requeue an execution that had already succeeded.
- **Cleartext needs an opt-in.** A `CRONIQ_SERVER_URL` with `http://` and a
  host other than `localhost`, `127.0.0.0/8` or `::1` stops the runner at
  startup unless `CRONIQ_ALLOW_INSECURE_HTTP=1`. The API key is on every
  request, so set it only on a network you trust, such as a Compose network.
- **Output lines are capped.** The shell runner splits job output on `\n` and
  on `\r`, so each redraw of a progress bar is its own line, and cuts any line
  at 64 KiB. Before, output without newlines accumulated in memory as one
  line until the runner ran out of memory.
- **Job output in the runner's own log.** Every output line is also logged
  under the tracing target `shell_runner::pipe`.
  `RUST_LOG=info,shell_runner::pipe=off` keeps it out of the runner's log. The
  execution's log panel still shows it.

### SMTP (`CRONIQ_SMTP_*` + `smtp {}` block)

The alert `email` channel, invitation mails, and password-reset mails all
route through a single SMTP transport, assembled at boot from two layers:

1. The Croniqfile `smtp {}` block — non-secret connection settings only
   (`host`, `port`, `security`, `from`).
2. The `CRONIQ_SMTP_*` environment — fills any field the block omits, and is
   the **only** place credentials may live (the Croniqfile is a read-only
   mount, so it must never carry a password).

The binary must be built with `--features smtp`. The official image and the
release binaries (tarballs, Homebrew) are; a plain `cargo build` or
`cargo install` from source is not unless you pass the feature. Without it the
transport degrades to a `NoopSender` that logs the recipient but sends
nothing, and the API returns the raw invite/reset URL in its response so an
admin can deliver it out-of-band. Boot diagnostics flag the mismatch as
`email.smtp_feature_missing` (critical) when `CRONIQ_SMTP_*` is set but the
feature is absent.

| Variable | Default | Notes |
|---|---|---|
| `CRONIQ_SMTP_URL` | — | Legacy composite URL (`smtp://user:pass@host:587/?tls=required`). When set it **wins** over everything below. |
| `CRONIQ_SMTP_HOST` | — | Relay host. Overridden by `smtp { host }`. Required (via either layer) for the decomposed path to activate. |
| `CRONIQ_SMTP_PORT` | `587` | Overridden by `smtp { port }`. |
| `CRONIQ_SMTP_SECURITY` | `starttls` | `starttls` \| `tls` \| `none`. Overridden by `smtp { security }`. |
| `CRONIQ_SMTP_FROM` | — | From address. Required for any real send. Overridden by `smtp { from }`. |
| `CRONIQ_SMTP_USERNAME` | — | Auth username. **Env-only.** |
| `CRONIQ_SMTP_PASSWORD` | — | Auth password. **Env-only.** |

**Precedence**, highest first: `CRONIQ_SMTP_URL` → per-field `smtp {}`
directive → matching `CRONIQ_SMTP_<FIELD>` env var → built-in default.

**`<VAR>_FILE` convention** — `CRONIQ_SMTP_URL`, `CRONIQ_SMTP_HOST`,
`CRONIQ_SMTP_USERNAME`, `CRONIQ_SMTP_PASSWORD`, `CRONIQ_INIT_API_KEY`, and
`CRONIQ_ADMIN_PASSWORD` each accept a `…_FILE` sibling that points at a file
whose trimmed contents supply the value. This is the recommended way to feed
Docker/Kubernetes mounted secrets without exposing them in the process
environment. If both the direct var and its `_FILE` are set, the direct var
wins.

**Two of those are seed-only.** `CRONIQ_ADMIN_PASSWORD` and
`CRONIQ_INIT_API_KEY` are read by `croniq init` when the Docker entrypoint
creates `$DATA_DIR/croniq.db`, and never again — the server itself never sees
either value. Listing them beside the SMTP variables makes them look like live
settings; they are not. Setting a new `CRONIQ_ADMIN_PASSWORD` on an existing
deployment does nothing at all: **rotate the admin password in the app**
(Settings in the UI, or `POST /v1/users/me/change-password`), and manage API
keys under Settings → API Keys or with `croniq api-keys`.

That distinction matters most when these values move into a secret manager.
Because nothing reads them after the first boot, "the entry matches the
password in force", "it was rotated in the app months ago" and "it was never
right, and the database was seeded with the generated fallback" are
indistinguishable from the outside — and all three appear to work. Since 0.35.0
the entrypoint says so on every start where the database already exists and
either variable is set (issue #530):

```
NOTE: CRONIQ_ADMIN_PASSWORD is set but the database already exists;
      it is only read when seeding a new database and is ignored here.
      Rotate it under Settings in the UI, or via POST /v1/users/me/change-password.
```

An entry in a secret store that nothing validates is worse than no entry — it
will be trusted during an incident. Once the deployment is seeded, either drop
these two from the store or label them as bootstrap-only.

## Authentication

Croniq supports two UI sign-in methods: username + password (the default),
and OIDC/SSO. Each can be turned off independently — operators on SSO-only
installs typically disable password login so it isn't an exposed attack
surface; the symmetric flip (SSO off, passwords on) is also supported by
simply not configuring an OIDC provider.

### `auth.password.enabled`

```hcl
auth {
  password {
    enabled false   # default: true
  }
}
```

When `false`, the public password-flow endpoints all return
`403 password_login_disabled` with the standard error envelope:

| Endpoint | Behaviour |
|---|---|
| `POST /v1/auth/login` | `403 {"error":"password_login_disabled", …}` |
| `POST /v1/auth/login/totp` | same (TOTP is step 2 of the password flow) |
| `POST /v1/auth/password-reset/request` | same |
| `POST /v1/auth/password-reset/confirm` | same |

API-key auth (`POST /v1/api-clients/{id}/tokens`) and personal access
token minting (`POST /v1/users/me/tokens`) keep working — those don't
involve the password endpoints. Existing JWTs and refresh tokens are
unaffected; the gate only blocks the path that issues new ones from a
username/password pair.

#### Env override: `CRONIQ_PASSWORD_LOGIN_ENABLED`

Set the env var to `false`/`no`/`off`/`0` to disable. Any other value
(including empty, garbage, or unset) leaves password login on — a typo
won't silently lock everyone out. The DSL block wins where set.

#### Boot-time guard

If `auth.password.enabled = false` **and** no OIDC provider can be
assembled from `CRONIQ_OIDC_*` env vars (or the `oidc {}` DSL block),
`croniq-server` refuses to start. A clear error message tells the
operator to either re-enable password login or finish the OIDC config —
quietly booting into a state where nobody can sign in would be a much
worse failure mode.

#### Transport requirement

The configured issuer, and every endpoint its discovery document
advertises (`authorization_endpoint`, `token_endpoint`, `jwks_uri`,
`userinfo_endpoint`), must use `https://`. Discovery fails with a
message naming the offending endpoint otherwise.

The strict part is `jwks_uri`: it decides whose signature counts as a
valid ID token, so a plaintext fetch lets anyone on the path mint
logins. `token_endpoint` carries the `client_secret`. Endpoints are
*not* required to share the issuer's host — real providers split them
(Google's issuer is `accounts.google.com`, its JWKS lives on
`www.googleapis.com`).

Loopback issuers are exempt, so a local `http://localhost:8080`
Keycloak or Authentik still works for development. The token exchange
and the userinfo call also refuse to follow HTTP redirects, so the
credentials they carry cannot be bounced to another host.

### `auth.totp.required` — enforced 2FA

```hcl
auth {
  totp {
    required true   # default: false
  }
}
```

When `true`, every password login must present a valid TOTP (or recovery)
code. The login UI reads this from `GET /v1/auth/config` and shows the code
field up-front, so an enforced login is a **single request**:
`POST /v1/auth/login` with `username` + `password` + `code`.

**Accounts without a confirmed TOTP secret are sent into inline enrolment**
at login: once the password is verified, `POST /v1/auth/login` returns
`{ "enrollment_required": true, "enroll_token": … }`, and the UI walks the
user through TOTP setup (`POST /v1/auth/login/enroll/totp/begin` then
`…/confirm`) before completing the sign-in. No one is locked out merely for
not having enrolled yet.

#### Env override: `CRONIQ_REQUIRE_TOTP`

Set to `true`/`yes`/`on`/`1` to enforce. Any other value (including empty,
garbage, or unset) leaves enforcement off — mirroring
`CRONIQ_PASSWORD_LOGIN_ENABLED`, a typo won't silently lock everyone out.
The DSL block wins where set.

#### Rollout

You can switch `required true` on at any time: password users who haven't
enrolled are guided through TOTP setup on their next sign-in (inline
enrolment, above) rather than locked out. Users can also enrol ahead of time
via **Settings → Two-factor authentication**. `croniq-server` logs a `WARN`
at boot whenever enforcement is on. SSO/OIDC and API-key callers are
unaffected — enforcement gates the password login flow only.

### JWT secret and stored TOTP secrets

Stored TOTP seeds are encrypted at rest with AES-256-GCM under a key derived
(HKDF-SHA256) from the **JWT secret**. The two are therefore coupled: change the
JWT secret and every stored TOTP secret becomes undecryptable.

The secret is resolved as `CRONIQ_JWT_SECRET` → `$DATA_DIR/jwt.secret`
(auto-created on first boot).

`jwt.secret` is created restricted to the account that runs the server: mode
`0600` on Unix, and since issue #431 a single non-inherited ACE on Windows
(applied with `icacls /inheritance:r /grant:r`). Previously the Windows branch
was a plain write, so the file inherited the data directory's ACL — typically
`Users:(RX)` under `C:\ProgramData`, i.e. readable by every local account. Since
this one file both signs every token and derives the TOTP at-rest key, that was
the file in the tree that least deserved a permissive ACL. If `icacls` cannot
run, the server fails to start rather than writing the key unprotected; supply
`CRONIQ_JWT_SECRET` instead and no file is written at all. Before 0.29.0, `pull_api { auth <value> }` came
first in that chain — it was never an auth on/off switch, its value was used
verbatim as the signing secret (issue #371). The directive was removed in
0.29.0, so **upgrading a deployment that relied on it** falls through to a
freshly generated `$DATA_DIR/jwt.secret`, silently rotating the wrap key
(issue #408).

A leftover `pull_api { auth … }` line is consequently a hard config error, not
an ignored line — the message names the migration. To upgrade:

1. Copy the value from `pull_api { auth <value> }` into the `CRONIQ_JWT_SECRET`
   env var (or write it to `$DATA_DIR/jwt.secret`).
2. Delete the `auth` line from the Croniqfile.
3. Start the server and check that `doctor` does not report
   `totp.secrets_undecryptable`.

If TOTP secrets have already become undecryptable, affected users get a bare
`500` from `POST /v1/auth/login` when they submit a code, and the server logs
`stored TOTP secret could not be unwrapped`. **Recovery codes still work** —
they are SHA-256 hashed, not wrapped — so the way back in is:

1. Restore the old secret via `CRONIQ_JWT_SECRET` if you still have it. That
   alone fixes everything.
2. Otherwise: sign in with a recovery code, then re-enrol under
   **Settings → Two-factor authentication**.
3. With no recovery code left either, an admin has to reset the user's second
   factor.

#### Rotating `CRONIQ_JWT_SECRET` without a re-enrolment campaign

Rotating the signing secret ends every session in flight. That is the ordinary,
accepted cost of rotating a signing key. What used to make it much more
expensive is that the same value derives the at-rest key for stored TOTP seeds,
so a rotation also destroyed data that *users*, not operators, had to restore.
The documented procedure was to relax enforcement, rotate, have everyone
re-enrol, then re-enable — which lowers the security posture during exactly the
window where it should be highest (the usual reason to rotate is a suspected
leak) and scales with the number of users rather than the number of operators.
In practice it did not happen, and the secret stayed as old as the deployment.

Since 0.35.0, name the outgoing value in **`CRONIQ_JWT_SECRET_PREVIOUS`**
(issue [#531]). It is used to *unwrap* only — it never signs a token, never
validates one, and never wraps a new secret:

```bash
CRONIQ_JWT_SECRET=<the new value>
CRONIQ_JWT_SECRET_PREVIOUS=<the value being retired>
```

At boot, before the server accepts any traffic, it reads every stored TOTP seed
with the old key and writes it back under the new one, then reports what it did:

```
INFO re-wrapped stored TOTP secrets under the current JWT secret
     rewrapped=7 already_current=0 write_failed=0 undecryptable=0
INFO CRONIQ_JWT_SECRET_PREVIOUS can now be removed.
```

So a rotation is: **set both → restart → confirm the log (or `doctor`) reports
nothing left under the old key → drop `CRONIQ_JWT_SECRET_PREVIOUS`.** Enforced
2FA stays on throughout, and nobody re-enrols.

`CRONIQ_JWT_SECRET_PREVIOUS` accepts the `_FILE` sibling like every other
credential variable. It is read at boot only.

A few properties worth knowing:

* **The sweep is idempotent and never fails the boot.** Leaving the variable
  set across several restarts re-examines the rows and changes nothing. A row
  the store refuses to write is logged and skipped rather than taking the
  server down — a failed convenience migration should not become an outage.
* **Rows the sweep missed still authenticate.** The login path falls back to
  the previous key, logs a `WARN` naming the user, and re-wraps the row on the
  way through. `doctor` reports the remainder as
  `totp.secrets_under_previous_key`; while that finding is present, the
  variable has to stay set.
* **Nothing new is ever written under the old key.** Anything enrolled after
  the rotation is under the current key by construction, so dropping the
  variable after a clean sweep cannot break it.
* **A wrong value fails closed.** If `CRONIQ_JWT_SECRET_PREVIOUS` is not the
  value the rows were stored with, they stay `totp.secrets_undecryptable` —
  the fallback authenticates nothing it could not already decrypt.
* **Multi-replica deployments want a full restart, not a rolling one.** The
  first replica to boot re-wraps the shared rows under the new key, which the
  not-yet-restarted replicas cannot read. Rotating a signing secret already
  invalidates every session across all replicas, so a rolling restart buys
  nothing here.

This is also the cheap way out of the #408 upgrade path above: a deployment
that fell through to a freshly generated `jwt.secret` can name the old
`pull_api { auth … }` value in `CRONIQ_JWT_SECRET_PREVIOUS` and recover every
enrolment, instead of re-enrolling everyone.

`doctor` and `GET /v1/system/diagnostics` report the state as a positive once
it is clean — `N stored TOTP secret(s), all decryptable under the current key`
— so a completed rotation is visible, not merely un-complained-about.

[#531]: https://github.com/nuetzliches/croniq/issues/531

### Session invalidation: `token_generation` (issue #431)

Access tokens are stateless JWTs valid until `exp` — an hour by default. That
used to mean a password change, a password reset, or deactivating an account
did **not** end sessions already in progress: refresh was correctly blocked
(it re-checks `is_active`), but every access token minted beforehand kept
working for up to an hour. "I reset the password to lock the attacker out" is a
reasonable operator expectation and it did not hold.

Each user row now carries a `token_generation` counter (migration `025`). It is
stamped into every access token as a claim and compared against the row on
every JWT-authenticated request, and it is incremented on exactly four events:

| Event | Endpoint |
|---|---|
| Password change | `POST /v1/users/me/change-password` |
| Password reset completed | `POST /v1/auth/password-reset/confirm` |
| User deactivated | `PATCH /v1/users/{id}` with `is_active: false` |
| Refresh token replayed | `POST /v1/auth/refresh` with a token rotated or logged out more than 60 s earlier |

**Refresh-token replay.** A refresh token is single-use: every refresh revokes
it and issues a new one. When a revoked token comes back more than 60 seconds
after it was revoked — longer than any race between two tabs refreshing at
once — two parties hold the session and the server cannot tell which is the
user. It ends all of them: every refresh token of the account is revoked, the
counter is bumped, and `auth.refresh_reuse_detected` is audited. The user signs
in again.

Everything else — profile edits, role changes, `PATCH /v1/users/me` — leaves the
counter alone. Signing someone out is a real cost, so it is spent only where the
credential itself changed or the account was disabled; a role change already
propagates on the next refresh.

Operational notes:

* **Cost.** One primary-key lookup per JWT-authenticated request. The API-key
  and PAT paths already did store I/O per request; this brings the JWT path in
  line. That is the price of making a stateless token revocable.
* **API keys and PATs are unaffected.** Neither carries the claim — both are
  already re-checked against their own revocation columns on every request.
  A PAT's scopes are also cut to what its owner's *current* role grants on
  every request, so demoting a user takes effect for their PATs at once: a
  PAT minted with `admin` loses it, and keeps only those of its scopes the
  new role grants.
* **Access tokens minted for an API client are not re-checked.** A JWT
  issued through `POST /v1/api-clients/{id}/tokens` carries no generation and
  its client is not looked up per request. Deactivating the client or
  narrowing its scopes stops the next refresh, but an access token already
  issued keeps working until its `exp` — one hour. To cut a client off at
  once, rotate `CRONIQ_JWT_SECRET` as well, which ends every session.
* **Rolling restarts are safe.** Tokens minted by an older binary carry no
  claim and are read as generation `0`, which is what every existing row was
  backfilled to. Nobody is signed out by the upgrade itself; the first bump on
  a given account invalidates its older tokens along with the rest.
* **A deleted user's tokens stop working immediately** — no row means no
  generation to match.

### Probing from the UI: `GET /v1/auth/config`

```jsonc
GET /v1/auth/config  →  200
{
  "oidc": {
    "enabled": true,
    "provider_name": "Authentik",
    "login_url": "http://localhost:4000/v1/auth/oidc/login"
  },
  "password": { "enabled": false },
  "totp": { "required": false }
}
```

The login UI hits this endpoint before any authentication happens and
uses the response to:

* hide the password form when `password.enabled === false`
* hide the SSO card when `oidc.enabled === false`
* show the 2FA code field up-front (single-request login) when
  `totp.required === true`
* show a "no sign-in method configured" blocker if both are off
  (mostly a defence-in-depth — the server refuses to boot in that
  state, so this branch is mainly for misconfigured load-balancers
  that hide one endpoint from the client)

The older `GET /v1/auth/oidc/config` continues to return its original
flat shape (`{enabled, provider_name, login_url}`) and is unaffected
by `auth.password.enabled` — keep using it if you have an external
probe that only cares about the SSO half.

### Declaring API clients in the environment

A deployment that renders its environment before the stack comes up can pin
its machine credentials by value, including scoped ones:

```yaml
environment:
  # The runner only needs the pull protocol.
  CRONIQ_API_CLIENT_RUNNER_KEY: croniq_<runner secret>
  CRONIQ_API_CLIENT_RUNNER_SCOPES: work:poll,work:ack,work:renew
  # The producer only needs to fire jobs — its own key, not the runner's.
  CRONIQ_API_CLIENT_PRODUCER_KEY: croniq_<producer secret>
  CRONIQ_API_CLIENT_PRODUCER_SCOPES: jobs:trigger
```

Boot the stack and both clients exist with those scopes. Nothing has to be
created through the API afterwards, and no credential has to be copied back
into the deployment.

`<NAME>` is `[A-Z0-9_]`, lowercased with `_` → `-`, so
`CRONIQ_API_CLIENT_RUNNER_POLL_KEY` declares the client `runner-poll`. Every
key variable also accepts the `_FILE` form (`CRONIQ_API_CLIENT_RUNNER_KEY_FILE`).

For a single admin credential the short form still works and names the client
`default`:

```
CRONIQ_API_KEY=croniq_...          # or CRONIQ_API_KEY_FILE
CRONIQ_API_KEY_SCOPES=admin        # required for CRONIQ_API_KEY to declare
```

**`CRONIQ_API_KEY` declares a client only when `CRONIQ_API_KEY_SCOPES` is set.**
That variable has two jobs: on a client host it is the credential the CLI and
the SDKs *present* (`croniq --api-key`, `CroniqRunner`), and on the server host
it declares. Exporting a narrow key on the server so you can run `croniq` there
— which the CLI's own help suggests — used to declare an `admin`-scoped
`default` client, and since keys resolve by hash, that same narrow key then
authenticated as admin. Naming the scopes is what separates "this is my
credential" from "this is the client I want to exist".

`CRONIQ_INIT_API_KEY` remains an alias and needs no scopes variable: it is not
a client-side variable, so it carries no such ambiguity. What it cannot do is
*create* a client — see below. It is deprecated but not going away.

**A declaration that names no scopes rotates, but never creates.** A key on its
own says which credential should be live, not what a client is for, so it
brings an existing client's key up to date and stops there. If the client does
not exist, the reload reports `skipped` and logs why, rather than inventing an
`admin` client from a value that never asked for one — the case that matters is
a stale key left in a deployment after the client was deliberately deleted. On
a fresh install `croniq init --api-key` seeds the client, so the usual
first-run flow is unaffected.

It also never changes an existing client's scopes: if you narrowed `default` in
the dashboard, a reconcile with no scopes variable set leaves that alone rather
than putting it back. To change scopes from the environment, name them.

**Scopes are mandatory for a named client.** Omitting them is an error rather
than a fall-back to `admin` — silently granting the wildcard is the problem
this feature exists to remove. An unknown scope (`job:reed`) is also a boot
error: it would otherwise produce a credential that authorises nothing and
fails at first use, in some other service, far from the file that caused it.

**One key value belongs to one client.** Give each declared client its own
key: declaring the same value for two clients is a boot error naming both
variables. Keys resolve by hash, so one value can only ever authenticate as
one client — reconciling both declarations would create both clients and both
keys, and the credential would then answer as whichever one the database
returned first, carrying only that client's scopes. The other client would
exist, be active, hold the scopes it was declared with, and get `403`s. That is
also why the example above gives each client a secret of its own (issue #520).

`CRONIQ_API_KEY` without `CRONIQ_API_KEY_SCOPES` is not a declaration, so
exporting a declared client's key on the server host to run `croniq` there is
fine — it is the same credential being *presented*, not a second client.

The same rule holds when only one side is in the environment — the colliding
key was seeded by `croniq init --api-key`, or belongs to a client the
environment used to declare. The reconciler reports `conflicted` for that
declaration, names the client that already holds the value, and writes nothing:
no client created, no key rotated, no scopes or ownership changed. It is
reported rather than fatal because the colliding row is stored state, not a
mistake in the declaration you just booted with, and it is reported on *every*
pass — an already-collided pair needs no write, so `unchanged` would otherwise
be the answer to the one state only the reconciler can see. The fix is to give
the declared client a value of its own, or to end the other key with
`DELETE /v1/api-keys/{id}` — a revoked or already-lapsed row never resolves, so
it is not a collision and moving a value between clients that way works
(issue #522).

**What is fatal at boot, and what is only logged.** A malformed *current*
declaration stops the server: a key that does not begin with `croniq_`, a
named client without scopes, an unknown scope, the same client declared twice
with different values, or one key value declared for two clients. All of those
are a declaration written wrong, and booting past one means running without the
credential that was asked for.

Two things are logged and skipped instead:

- A `CRONIQ_API_CLIENT_*` variable with an unrecognised suffix. Croniq does not
  read it, so refusing to start would claim the whole namespace for a variable
  it has no use for. The typo that would actually change behaviour — a
  misspelled `_SCOPES` — still fails, as the missing-scopes error above.
- A `CRONIQ_INIT_API_KEY` whose value is not a `croniq_` key. The deprecated
  variable behaved this way before v0.34, and a leftover placeholder from an
  old template should not turn a version bump into a restart loop.

#### What the reconciler will and will not do on its own

| Situation | Without `CRONIQ_API_KEY_RECONCILE=1` | With it |
|---|---|---|
| Client does not exist, scopes named | created | created |
| Client does not exist, no scopes named | skipped (logged) | skipped (logged) |
| Store matches the declaration | no-op | no-op |
| Declared key differs | logged, **not** rotated | rotated (see grace window) |
| Declared scopes differ | logged, **not** changed | updated |
| No scopes variable set | no-op | no-op (the stored scopes stand) |
| Client exists but is API-owned | logged, ownership unchanged | ownership moves to the environment |
| Declared key is another client's live key | reported `conflicted`, nothing written | reported `conflicted`, nothing written |

Creating a client is additive — it cannot break a credential that is already
working — so it needs no flag. Everything that rewrites existing state does,
because an env value changed by accident should not be able to take a running
deployment offline.

#### Ownership

A client the environment created is stored with `managed_by: "env"`. From then
on the environment is its source of truth, and the API refuses to edit it,
delete it, or mint keys for it — each with a 409 naming the variable to change
instead. The dashboard shows those clients with an `env-managed` badge and
disabled controls.

Without that rule a scope change made in the dashboard would survive until the
next reconcile and then revert, with nothing linking the two events.

Ownership never moves silently: a client that already exists as `managed_by:
"api"` — one created in the dashboard, or seeded by `croniq init --api-key` —
stays API-owned until an operator sets `CRONIQ_API_KEY_RECONCILE=1`. Upgrading
a deployment whose client names happen to collide with new declarations
therefore changes nothing on its own. To hand a client back to the API, remove
its declaration and restart.

#### Rotating without a restart

The direct environment of a running process cannot be changed from outside, so
`CRONIQ_API_CLIENT_..._KEY` only takes effect at boot. The `_FILE` form does
not have that limit: the file can be rewritten under a live process, which is
what a Kubernetes Secret volume or a Vault sidecar does.

Two triggers re-read it — both explicit:

```bash
kill -HUP <pid>
# or
curl -X POST -H "Authorization: ApiKey $ADMIN_KEY" \
  "$CRONIQ_URL/v1/admin/reload-config"
```

```json
{
  "applied": true,
  "credentials": [
    { "client": "runner", "action": "rotated" },
    { "client": "producer", "action": "unchanged" }
  ]
}
```

`?dry_run=true` reports the same `credentials` block without writing anything.

The `--watch` file watcher deliberately does **not** re-read credentials. It
fires on every write, including the partial one a secret manager makes halfway
through replacing a file, and installing whatever that file happened to contain
at that instant is not a risk worth taking for a convenience.

### Rotating an API key without downtime

`CRONIQ_API_KEY` (or any `CRONIQ_API_CLIENT_<NAME>_KEY`) plus
`CRONIQ_API_KEY_RECONCILE=1` rotate a declared client's key from
configuration. Two things are worth knowing before relying on it.

**The direct env var only rotates at boot.** The environment of a running
process cannot be changed from outside — setting a new value in Compose or
a Deployment means a new container, not a new value in the old one. To
rotate a *running* server, use the `_FILE` form and point it at a mounted
secret (a Kubernetes Secret volume, a Vault/Infisical sidecar target, a
bind-mounted file). That file *does* change under a live process, and
`SIGHUP` or `POST /v1/admin/reload-config` re-reads it — see
[Declaring API clients in the environment](#declaring-api-clients-in-the-environment).

**The superseded key is retired, not revoked.** A rotation installs the new
key and stamps the old one with `expires_at = now + CRONIQ_API_KEY_ROTATION_GRACE`
(default `15m`). It keeps authenticating until then.

That window exists because the server is not the only holder of the
credential. A runner in another container has the old value in memory: the
SDK reads its API key once, at construction, and never re-reads it, so a
running process cannot pick up the new key at all. Revoking instantly
therefore does not produce a brief blip — every poll from that runner fails
until something restarts it. The grace window covers the secret-volume
refresh and the consumer rollout.

A runner no longer retries a rejected credential forever — it exits, so a
supervisor can restart it with the new key. That changes "never recovers" to
"recovers on restart", but it does not remove the need for the window: it puts
a clock on it. See [How long a runner survives a rejected
key](#how-long-a-runner-survives-a-rejected-key).

Inspect the handover:

```bash
curl -H "Authorization: ApiKey $ADMIN_KEY" \
  "$CRONIQ_URL/v1/api-keys?client_id=$CLIENT_ID"
```

```json
[
  { "key_id": "9f3…", "key_prefix": "croniq_a1b2c", "created_at": "2026-08-20T09:00:00Z" },
  { "key_id": "1c8…", "key_prefix": "croniq_0f9e8", "created_at": "2026-05-02T11:20:00Z",
    "expires_at": "2026-08-20T09:15:00Z" }
]
```

The row carrying `expires_at` is the outgoing key. Once that instant passes
it stops working; the row stays for audit.

**Rolling a rotation back.** Re-declare the previous key and reload with
`CRONIQ_API_KEY_RECONCILE=1`: the reconciler finds the row it had superseded,
clears its deadline *and* its revocation, retires the key that had replaced it,
and reports `key_revived`. That is one path whether the old key was merely
dated or already revoked — a rollback under
`CRONIQ_API_KEY_ROTATION_GRACE=0s`, or after the outgoing key was ended by
hand, lands on the same restore.

The row is restored rather than re-created, so a rolled-back key keeps its
`key_id` and there is never a second row for one secret. Without the opt-in
nothing is written and the reload reports what is pending, so a rollback never
looks like a no-op while the key quietly runs out its grace window.

**A leaked key is a different problem.** The grace window deliberately keeps
the old value alive, so it is the wrong tool. Either:

- rotate normally, then end the old key immediately with its `key_id` from
  the listing above:
  ```bash
  curl -X DELETE -H "Authorization: ApiKey $ADMIN_KEY" \
    "$CRONIQ_URL/v1/api-keys/1c8…"
  ```
- or set `CRONIQ_API_KEY_ROTATION_GRACE=0s`, which restores the pre-v0.34
  behaviour of revoking every superseded key as part of the rotation. Use
  this where a policy requires that revocation be instant.

Note that revoking a key alone does not un-leak an env-declared credential:
if the declared value is unchanged, the next reconcile with
`CRONIQ_INIT_API_KEY_RECONCILE=1` puts it back — it restores the very row that
was revoked, and reports `key_revived` for it. Change the declared value first,
then rotate. Without the opt-in the reload says the restore is pending instead
of doing it, which is the signal that a declaration still names the value you
just revoked.

### How long a runner survives a rejected key

A runner that gets `401` on `POST /v1/work/poll` counts it. After
`max_consecutive_auth_failures` in a row — **default 3** — it stops with a
fatal authentication error instead of polling on. The credential is read once
at construction and never re-read, so retrying cannot clear a rejection;
exiting non-zero is what lets a supervisor restart the process and pick up the
new key.

There is no backoff on `401`, so the budget is spent at the poll interval:

| poll interval | budget | time to exit |
|---|---|---|
| 5s (default) | 3 (default) | ~10s |
| 5s | 10 | ~45s |
| 30s | 3 | ~60s |

The counter resets on any successful poll and on any other error — a 5xx or a
timeout says nothing about whether the key is valid.

**This assumes the runner is supervised.** Under Kubernetes, a Compose
`restart:` policy, or systemd, the exit is the mechanism: the process dies, the
supervisor restarts it, construction re-reads the environment, and the new key
takes effect. Crash-looping for as long as the credential is genuinely gone is
the intended, visible behaviour.

**A runner with nothing to restart it needs a different setting.** A bare
process, a `nohup`-ed script, a developer's laptop — there the default turns a
10-second credential hiccup into a runner that is simply gone, with no
schedule running and nothing reporting why beyond a log line. Either put it
under a supervisor, or raise the budget so the process outlives the handover:

```rust
CroniqRunner::builder(url, "worker-1")
    .max_consecutive_auth_failures(60)   // ~5 min at the default interval
    .build();
```

The equivalent option exists in all six SDKs (`max_consecutive_auth_failures`,
`maxConsecutiveAuthFailures`, `MaxConsecutiveAuthFailures`). Note that `0` does
**not** disable the budget: the threshold is checked as "streak >= limit", so
the first `401` trips it immediately — the opposite of what you want. Use a
large finite value.

**Sizing it against the rotation grace.** A runner only sees `401` once its key
has actually stopped working, which during a normal rotation means the grace
window closed before the rollout reached it. So the two settings answer
different halves of the same question: `CRONIQ_API_KEY_ROTATION_GRACE` should
cover how long a full consumer rollout takes, and the auth budget only has to
cover the gap between a runner's key dying and its supervisor restarting it. If
you find yourself raising the budget to survive routine rotations, the grace
window is the setting that is too small.

### Demo-only seed flags

The docker entrypoint understands two opt-in env vars for the
marketing demo image. **Neither belongs in any production deployment.**

| Variable | Effect |
|---|---|
| `CRONIQ_DEMO_MODE=1` | Marks the deployment as the local demo stack. It no longer weakens the password rules: `CRONIQ_ADMIN_PASSWORD=admin` is refused with or without it, because `croniq init` enforces the same 8–72 byte policy as every other password path (issue #428). The demo stack ships `demo-admin`. |
| `CRONIQ_DEMO_MFA=1` | Pre-enables TOTP on the seeded admin and bakes the literal recovery code `123456` into all 10 slots. `admin/demo-admin` then lands on the MFA prompt; typing `123456` completes login. The TOTP secret itself is still randomly generated, so a real authenticator code (if the secret is retrieved out-of-band) keeps working. |

`CRONIQ_DEMO_MFA=1` set on its own (without `CRONIQ_DEMO_MODE=1`)
emits a warning at first-boot init but still runs — the demo flag
isn't gated by the demo-mode guard so the warning is the only line
of defence against accidental production use.

Both flags are read by `croniq init` at first-boot only; they do
nothing on subsequent restarts where the database already exists.

#### Demo mode cannot be exposed to the network (issue #431)

The credentials above are published in this repository, so the only thing
protecting a demo instance is that nobody else can reach it. That used to be a
comment in `docker-compose.yml`; it is now enforced in two places:

* **`croniq-server` refuses to start** with `CRONIQ_DEMO_MODE=1` if `--listen`
  (or `--metrics`) resolves to anything other than a loopback address. The
  default `--listen :4000` means `0.0.0.0`, so a demo-mode server started
  directly on a host now fails with an explanatory error instead of publishing
  `admin/demo-admin` to every interface. Bind `127.0.0.1:4000`, or drop
  `CRONIQ_DEMO_MODE` and configure real credentials.
* **`docker-compose.yml` publishes to `127.0.0.1` only.** A container has its
  own network namespace and *must* bind `0.0.0.0` for a published port to reach
  it at all, so the in-process rule cannot apply there — `docker-entrypoint.sh`
  sets `CRONIQ_DEMO_CONTAINER_BIND=1` to say so, and the server logs a warning
  instead of refusing. What decides exposure for the compose stack is the
  host-side publish. **Removing the `127.0.0.1:` prefix from the `ports:`
  entries re-exposes the demo credentials** — on a cloud VM, to the internet.

## Configuration validation

Every path that loads a Croniqfile — server boot, `croniq-server doctor`, a
hot-reload, and the `croniq validate` CLI — runs the same semantic validation
and **fails closed** on any error (issue #402). Before this, only
`croniq validate` did, so the server quietly accepted configs that
`croniq validate` rejected: a duplicate job key dropped one of the jobs, a job
without a schedule was never scheduled, an unknown runner type compiled to
nothing, and `doctor` exited `0` for all of it.

What that means in practice:

- **Boot** — the server refuses to start and prints every error at once.
- **`doctor`** — one critical finding, exit `1`, so it works as a CI/pre-deploy
  gate.
- **Reload** — the reload is rejected and the previously running config stays
  active, exactly like a syntax error. `POST /v1/admin/reload-config` answers
  `422` with the message.

Unknown **directives** are errors too (issue #403), including inside
`server { }`, `pull_api { }`, `defaults { }`, `auth { }`, `observability { }`,
`mcp { }`, `policy { }`, `smtp { }` and `oidc { }` — with a did-you-mean
suggestion:

```console
$ croniq-server --config Croniqfile doctor
[CRITICAL] Croniqfile cannot be loaded
    invalid configuration:
      - unknown directive 'execution_retentionn' in `server { }` — did you mean 'execution_retention'?
    Run `croniq validate <Croniqfile>` for exact locations.
```

A typo used to be a silent no-op, which is the worst outcome for a setting whose
absence is invisible in the short term: a mistyped `execution_retention` left
run history growing forever and nothing misbehaved.

Two things are deliberately *not* boot failures:

- **Calendar problems** — a calendar whose rules don't compile, and a
  `calendar` reference that resolves to nothing, fail per job: the job loads
  **paused** with a `config_error`, under `policy { strict_calendars }`
  (issue #361). One broken calendar must not take the whole scheduler down.
- **Job time values** — a `window`, `not_before` or `not_after` that does not
  parse, or an impossible `once at` date, also pauses just that job with a
  `config_error` (regardless of `strict_calendars`). `croniq validate` reports
  them as errors. Before, the first three were dropped and the job ran
  unbounded, and a bad `once at` date stopped the boot.
- **Warnings** — e.g. an interval shorter than the runner poll cycle. They are
  logged at `WARN` and the config loads.

## Which timezone applies where

Three things carry a zone, and they are resolved independently. Getting this
wrong changes *when* jobs fire, so croniq says which zone it ended up with
rather than leaving it implied.

| what | zone it is read on | resolution order |
|---|---|---|
| a job's wall-clock schedule (`every day at 02:00`, `every weekday at …`, `every Nth of month at …`) | the job's | schedule option > job-level `timezone` > `defaults { timezone }` > UTC |
| a job's `window HH:MM..HH:MM` directive, and `not_before` / `not_after` | the job's | as above |
| a `calendar { }` block's rules — `weekly` / `monthly` / `annual` / `dates` **and** `window` | the **calendar's** | `calendar { timezone }` > `defaults { timezone }` > UTC |

The calendar's zone is deliberately not inherited from whichever job consults
it (issue #450). A calendar is a named, shared resource: "this holiday calendar
is Austrian" has to hold for every job that references it, otherwise the same
calendar would mean a different set of instants per consumer and neither
`GET /v1/calendars` nor the dashboard could say which zone it is in. So a job
in `America/New_York` firing at 22:00 that consults a `Europe/Vienna` calendar
is asking about the *Vienna* day — which, at 22:00 New York time, is already
tomorrow:

```
calendar business-days {
  timezone Europe/Vienna
  include weekly monday tuesday wednesday thursday friday
}

job report:nightly {
  every day at 22:00 { calendar business-days }
  timezone America/New_York   # ← covers the 22:00, not the calendar
}
```

Friday 22:00 in New York is Saturday 04:00 in Vienna, so the gate stays shut
and the job's next fire is the tick whose *Vienna* day is a weekday. Each zone
also follows its own DST switch: the two are three weeks apart in spring, and
during those weeks the same job time lands an hour differently on the
calendar's clock.

Neither zone falls back to the host's `TZ` — one Croniqfile fires at the same
instant in every environment. What croniq does instead is name the zone it
resolved:

- `croniq validate` warns when a wall-clock job (issue #427) **or** a calendar
  with rules (issue #450) has no zone from anywhere: *"its rules are
  interpreted as UTC"*. A warning, never an error — exit stays `0`.
- An unknown IANA name is an error in `validate`/`compile`, a `400` on the
  write that introduced it, and a load fault at the server — never a silent
  fallback (issue #426). The one exception is a `calendar_definitions.timezone`
  row written before that column was validated: it is logged at `WARN` and
  evaluated in UTC rather than pausing every job that consults the calendar.
- The job detail shows the effective job zone next to next-fire, and the
  calendars list shows each calendar's effective zone (`UTC` when unset).

None of the above is a *display* zone. Timestamps are stored and sent as UTC;
the dashboard renders them in the browser's zone. That includes the live
console (`/console`), which names the zone in its toolbar and keeps the UTC
instant in each row's hover title. Copying lines and the NDJSON download keep
the raw UTC `ts`.

### Fires missed while the server was down

A restart resumes every job where the last process left it: the pending fire
is read back from `job_states`, for Croniqfile jobs and for jobs registered
through the API or an SDK alike (the latter only since #850). A job gets its
row when the scheduler takes it — at registration, at boot or on the reload
that adds it — not at its first fire, so a first fire that falls into the
downtime is covered too (#1005).
What happens to
fires that fell due while the server was down is `catch_up`'s call, and only
when it is written out — in the job or in `defaults { }` (issue #851):

| `catch_up` | Missed fires | Scheduled runs queued at shutdown |
|---|---|---|
| not set | the earliest runs once, then the schedule continues | all kept |
| `all` | each runs, oldest first, one per scheduler tick — at most `max_queue_depth` (default 10), the most recent ones | all kept |
| `latest` | the earliest runs once | only the newest kept |
| `none` | none runs; the job waits for its next fire | cancelled |

A run somebody asked for — a trigger (`POST /v1/trigger`, MCP) or a
dead-letter replay — is not a missed fire. It is restored whatever
`catch_up` says, with its own metadata, timeout override and capabilities, as
it was queued (issue #855). Such runs are marked `__requested` on their row; a
trigger queued by an earlier version has no mark, so on the first restart
after the upgrade `catch_up` still applies to it — its metadata is kept
either way.

An hourly job with `catch_up all` on a server down from 01:45 to 06:30 runs
02:00, 03:00, 04:00, 05:00 and 06:00 right after the restart, each execution
carrying its own `scheduled_for`, then continues on its hourly cadence. Not
setting `catch_up` keeps the single catch-up run that earlier versions
made, so a deploy's downtime does not turn into a burst of runs nobody
asked for. Ephemeral jobs always run a missed fire once. The boot log names
each replay (`catch_up all — replaying fires missed while the server was
down`, with `count` and `dropped`) and each skip.

A hot reload is not a restart: it carries the pending fire of a process that
never stopped, so nothing counts as missed.

### Reload vs. restart

A reload (`--watch`, `SIGHUP`, `POST /v1/admin/reload-config`) re-reads the
whole file but only applies **jobs, calendars, triggers and the `policy { }`
flags**. Everything else — `server { }`, `pull_api { }`, `observability { }`,
`mcp { }`, `oidc { }`, `smtp { }`, `auth { }` and `alerts { }` — is read at boot
only.

Changing a boot-only setting and reloading is therefore a no-op, and used to be
a *silent* one: the reload reported success, so with `--watch` there was no
signal that part of the edit hadn't landed. This bites hardest in container
deployments, where a config-only change doesn't recreate the container and so
never restarts the process. Each changed boot-only setting is now named in a
`WARN` (issue #406):

```
WARN server.execution_retention changed in the Croniqfile (30d → 90d); this
     setting is applied at boot only and needs a server restart to take effect
```

They are also counted in the reload summary (`pending_restart=2`) and returned
by `POST /v1/admin/reload-config` as `pending_restart`, so a caller can report
"applied, with N settings pending restart" instead of a plain success. The
`alerts { }` block is compared as a fingerprint, never by value — a channel can
carry an HMAC signing key, which must not reach the log.

#### Checking what a process started with

The live console (`/console`) opens with a **Startup** section: everything the
server logged before it began serving. That includes `loading Croniqfile`,
`configuration loaded jobs=… triggers=… calendar_faults=…`,
`failure-alert evaluator armed` with the rule names (or `… idle` when there
are none), and the boot diagnostics. The server keeps these lines apart from
its 1000-event replay buffer and never evicts them, so they are still there
days after a restart (issue #810). After a restart the section describes the
new process, even in a console that stayed open across it.

Reload lines (`Croniqfile reload requested`, the reload summary, the
`pending_restart` warnings above) are not part of it. They come after startup
and go to the regular tail, so the Startup section always shows what the
process booted with, not what it has reloaded since.

#### When a changed schedule takes effect

A job that is already running carries a *pending fire time* — the instant its
next run is due. A reload (and a restart, which reads it back from the
`job_states` table) keeps that instant rather than recomputing it, so neither
skips nor double-fires a job that happened to be between runs.

That carry-over is skipped when the pending instant cannot belong to the
schedule just loaded — specifically when it is **later than the new schedule's
own next fire**. Shortening an interval used to leave the job silent until the
old, longer fire elapsed: `every 1 hour` → `every 1 minute` cost up to an hour,
`every 1 day` → `every 1 hour` up to a day, with the Croniqfile, the reload log
line, `GET /v1/schedules` and `GET /v1/jobs` all reporting the new schedule as
active throughout (issue #535). The recompute is logged:

```
INFO reload: pending fire outlived its schedule (shortened?) — recomputed
     (#535) job_key=etl:sync pending=2026-08-27T22:45:12Z
     next_fire_at=2026-08-27T22:05:31Z schedule="every 1 minute"
```

The restart-time path logs the same thing as `trigger restore: stored
next_fire_at outlived its schedule (shortened?) — recomputed (#535)`, and
writes the corrected instant back to `job_states` immediately.

It only ever moves a pending fire *earlier*, so nothing due can be lost this
way. A pending fire that is already **overdue** is untouched — that is a missed
fire, and the job's `catch_up` decides what happens to it. Lengthening an
interval needs no heal: the pending fire is sooner than the new interval would
produce, it runs as the old schedule promised, and the new cadence takes over
from there.

The effective instant is readable per job as `next_fire_at` in
`GET /v1/jobs` / `GET /v1/jobs/{job_key}`, and exported as
`croniq_job_next_fire_timestamp`.

#### Reconciling at deploy time (`run_on_register`, issue #555)

Keeping the pending fire is right for a job whose schedule is the whole
contract. It is wrong for one that reconciles state which changes *at deploy
time* — pushing a rotated credential to an external component, warming a cache
from new config. There, the deploy is the event, and waiting for the next
scheduled fire is a blind window: a 10:00 deploy of a job that runs
`every day at 04:20` leaves 18 hours of the receiving component holding the
old value. `catch_up` does not cover it — it replays *missed* fires, and a
newly registered job has none.

The `run_on_register` job directive closes that window:

```
job integration:credential-sync {
  every day at 04:20
  run_on_register
  singleton
  runner { require credentials }
}
```

It fires once when the job key is first seen, and again whenever the job's
compiled definition changes. It does **not** fire on every reload or restart:
croniq records a hash of the definition it last fired for, per job key, so a
restart storm and a `--watch` save that changes nothing both fire nothing.

Any behavioural change counts — schedule, timezone, runner placement or shell
command, timeout, retry, dead-letter, metadata, execution mode, catch-up, the
queue and concurrency knobs. Reformatting, moved `import`s, re-ordered
directives, a reworded `description` and edited `tags` do not: the hash is over
the *compiled* job and skips its prose and labels, so a doc edit never
re-runs a rotation.

The fire takes the same path a manual `POST /v1/trigger` does — an execution
row, then a work item — so `singleton` / `max_concurrent`,
`runner { require … }`, `timeout`, retry and dead-letter all apply exactly as
for a scheduled fire, and it appears in run history like any other execution.
It does not consume the trigger's pending fire: a deploy never delays the next
scheduled run.

What it does when something is in the way:

| Situation | Behaviour |
| --- | --- |
| `calendar` / `window` closed, or `not_before` in the future | Deferred to the first permitted instant (the #391 rule), logged at `INFO` |
| Past `not_after` | Skipped, logged at `WARN` — there is no later instant to defer to |
| Job paused by an unresolved `calendar` reference (#361) | Not fired; nothing is recorded, so the reload that fixes the fault fires it |
| Global maintenance active | *Held*, not advanced past — it fires when the freeze clears. Scheduled fires, by contrast, are skipped; see [Maintenance mode](#maintenance-mode) |
| Job's queue at its `max_queue_depth` | Held, retried each tick until the queue drains |

Every dispatch is logged, with which of the two events caused it:

```
INFO run_on_register: adoption fires armed count=1
     job_keys=integration:credential-sync
INFO run_on_register: adoption fire dispatched
     job_key=integration:credential-sync execution_id=… reason=config_changed
     config_hash=…
```

Adoption is **at-least-once**: the record is written only after the fire is
dispatched, so a crash in between leaves the job un-reconciled and the next
boot fires again. For a job whose purpose is to reconcile external state that
is the safe direction to fail in — but the job must be idempotent, which a
reconciler is by nature.

Removing the directive makes croniq forget the record, so adding it back later
counts as a fresh adoption and fires. Commenting the *job* out does not: that
pass cannot tell "deleted" from "temporarily absent", and a job restored
unchanged a week later has not changed. To force a re-fire by hand, delete the
job's row from `job_register_fires` (or just trigger the job —
`croniq trigger <job_key>`, which is what the directive automates).

Nothing to do when upgrading: an existing deployment has no records, so a job
fires once on the first boot after the directive is added to it.

## Configuration diagnostics

croniq surfaces recommended-but-missing configuration in three places, all
backed by the same checks:

- **At boot** — each finding is logged (`WARN`/`ERROR`) when the server starts.
- **`croniq-server doctor`** — an offline preflight that loads the Croniqfile +
  env, prints the report, and exits non-zero on any critical finding. It does
  not bind ports or open the database, so it is safe to run before a deploy:
  ```sh
  croniq-server --config Croniqfile doctor
  ```
- **`GET /v1/system/diagnostics`** — admin-only JSON, consumed by the
  Settings → System panel in the dashboard.

Current checks:

| id | severity | meaning |
|---|---|---|
| `email.delivery` | warning | No SMTP configured — invitation / password-reset links are returned in the API/UI response only and must be delivered manually. |
| `email.smtp_feature_missing` | critical | `CRONIQ_SMTP_*` is set but this build lacks the `smtp` feature, so mail is silently dropped. |
| `links.app_url` | warning | No public base URL pinned (`server { app_url }` / `CRONIQ_APP_URL`); links are derived from request headers and the public password-reset link falls back to localhost on a directly-exposed server. |
| `totp.enforced_without_enrollment` | info | Enforced 2FA (`require_totp`) is on and one or more active users have no confirmed TOTP secret — they will be walked through [inline enrolment](#authtotprequired--enforced-2fa) at their next sign-in. Expected right after switching enforcement on; nobody is locked out. (Live surfaces only; `doctor` can't evaluate it offline.) |
| `totp.secrets_undecryptable` | critical | One or more confirmed TOTP secrets no longer decrypt with the active JWT secret, so those users get a `500` from `POST /v1/auth/login` when they submit a code. See [JWT secret and stored TOTP secrets](#jwt-secret-and-stored-totp-secrets). (Live surfaces only.) |
| `retention.unbounded_history` | info | Neither `server { execution_retention }` nor any `keep_last` is set, so run history grows without bound. See [Data retention](#data-retention). Informational by design — it never makes `doctor` exit non-zero. |

Findings report posture only — never secrets.

A Croniqfile that fails to load at all is reported by `doctor` as a single
critical finding (and exits `1`) — see [Configuration
validation](#configuration-validation).

## Alert rule overrides

Alert rules and channels are defined in the Croniqfile (`alert {}` / channel
blocks) and are read-only at runtime. **Operational overrides** let an admin
temporarily change a rule's behaviour during an incident without editing the
Croniqfile, redeploying, or losing the original definition. They are gated by
the admin-only `alerts:write` scope and every set-action requires a `note`
(captured at write time, surfaced in the audit log).

Three intents, one per rule — they are not composable; setting one replaces any
existing override for that rule:

| action | endpoint | effect |
|---|---|---|
| snooze | `POST /v1/alerts/rules/{name}/snooze` | suppress the rule until `until`; auto-clears at that instant |
| disable | `POST /v1/alerts/rules/{name}/disable` | suppress the rule open-ended (or until `expires_at`) |
| throttle | `POST /v1/alerts/rules/{name}/throttle` | **replace** the DSL throttle window with a new duration |

Inspect with `GET /v1/alerts/rules/{name}/override`, clear with
`DELETE …/override`, and see all active overrides inline on
`GET /v1/alerts/config`. Expired overrides are inert immediately and swept by
the watchdog; overrides for rules that no longer exist in the Croniqfile are
pruned at boot.

### When to override vs. when to edit the Croniqfile

```
Is this a permanent change to how the rule should behave?
├─ Yes → edit the Croniqfile (alert {} block) + redeploy. Overrides are
│        for temporary, incident-scoped deviations only.
└─ No (temporary / incident-scoped) →
   ├─ Planned maintenance window with a known end time?
   │     → snooze (until = end of the window). Auto-clears, no follow-up.
   ├─ Rule is firing on a known false positive you're actively debugging?
   │     → disable (set expires_at if you have a deadline; otherwise
   │       open-ended, but clear it when done — open-ended disables are
   │       the thing most likely to be forgotten).
   └─ Rule is correct but too noisy right now (flapping dependency)?
         → throttle with a LONGER window. Note this REPLACES the DSL
           throttle rather than taking the min — the operator use-case is
           "this is too aggressive, widen it", so the override wins
           outright. To go back to the DSL window, clear the override.
```

Rule of thumb: if you'd want the change to survive a redeploy, it belongs in
the Croniqfile, not an override.

One job failing for a reason you can only wait out — an upstream outage — is
neither: don't snooze the rule, [acknowledge the job](#acknowledging-a-failing-job).
It quiets that job alone and ends on its own.

## Acknowledging a failing job

A job that fails over and over because of something you cannot fix — the
payment provider is down, a partner's SFTP is unreachable — keeps alerting
while there is nothing to do but wait. A rule override is the wrong tool for
that: it quiets every job the rule matches, and it lasts until a time someone
guessed, or until someone remembers to lift it.

An **acknowledgement** is scoped to one job and ends by itself:

- the job's **next successful run** ends it and sends a **recovery** — to
  the job's `job_recovered` rules when it has any (see
  [Failures in a row, and the recovery](#failures-in-a-row-and-the-recovery)),
  otherwise to the channels of its `job_failed` rules;
- if it **runs out** before that — it always has a deadline, 72 hours unless
  you set one, at most 7 days — the watchdog ends it and alerts that the job
  is **still failing**;
- or someone ends it by hand.

While it lasts, the job's alerts are not sent. Each is recorded in the
delivery log with the state `acknowledged`, and the acknowledgement counts the
failed runs it held back (per run: one failure that three rules match counts
once). Every other job alerts as before. It covers all of the job's alerts —
`job_failed`, `job_sla_missed`, `job_missed_fire`, `job_blocked` — since all
of them say the same thing about a job someone is already watching.

| action | endpoint | scope |
|---|---|---|
| acknowledge | `POST /v1/jobs/{job_key}/alert-ack` with `note` (required) and `until` (optional) | `alerts:ack` |
| look | `GET /v1/jobs/{job_key}/alert-ack`, `GET /v1/alerts/acks` | `alerts:read` |
| end now | `DELETE /v1/jobs/{job_key}/alert-ack` | `alerts:ack` |

`alerts:ack` is part of the `operator` role; admins have it through the
wildcard, and an API client needs it granted explicitly. In the dashboard the
control sits on the job's overview, next to its last failure: *Acknowledge
failure*, then *Renew* or *Resume alerts* while it lasts.

Only a failing job can be acknowledged: when the job's latest finished run did
not fail, the request is refused with `409` (`job_not_failing`). There is
nothing to wait out, and a recovery would announce the end of a failure
nobody saw. Acknowledging again replaces the acknowledgement — new note, new
deadline, count from zero — which is how an outage that outlasts seven days is
carried on: with a fresh note that says it is still being waited for.

Ending it by hand sends no recovery; the job has not recovered. An
acknowledgement whose job is deleted runs out without an alert.

**What the channels receive.** A recovery is its own event, so a receiver that
pages on failures can tell it apart:

| | shell | webhook | email subject |
|---|---|---|---|
| recovery | `CRONIQ_EVENT=job_recovered`, `CRONIQ_REASON=job_recovered` | `"event": "job_recovered"` | `[Croniq] <job> recovered (rule: …)` |
| ran out | `CRONIQ_EVENT=job_failed`, `CRONIQ_REASON=ack_expired` | `"event": "job_failed"`, `"reason": "ack_expired"` | `[Croniq] <job> failed (rule: …)` |

`CRONIQ_EVENT` is new for shell channels and set on every alert: `job_failed`,
`maintenance_active` or `job_recovered`, the same values a webhook's `event`
carries. The recovery names who acknowledged, their note and how many failed
runs were held back; the ran-out alert adds the last error.

A rule that is snoozed or disabled sends no recovery either. A recovery is not
throttled, and it closes the throttle windows the incident left open: the
job's next failure alerts at once rather than waiting out a window opened by
the outage. The ran-out alert is not throttled either; it comes once per
acknowledgement.

**Watching acknowledgements.** `/metrics` exports, per acknowledged job,
`croniq_job_alert_ack_since_timestamp` and `croniq_job_alert_ack_suppressed`.
`time() - croniq_job_alert_ack_since_timestamp > 86400` finds an outage that
has been waited out for a day. The audit log records `alerts.ack.set`,
`alerts.ack.cleared`, and — with the system as actor — `alerts.ack.recovered`
and `alerts.ack.expired`.

## Failures in a row, and the recovery

Croniq counts, per job, how many runs **in a row have failed for good** — run
out of retries and been dead-lettered or dropped. A run that fails and then
succeeds on retry is not counted; it never failed for good. The job's next
successful run ends the count. The count is stored, so a restart in the middle
of an outage neither starts it over nor forgets that a recovery is owed.

Two things use it.

**`min_consecutive N` on a `job_failed` rule** fires from the Nth failure in a
row on, not before. For a job that talks to a flaky provider and usually
manages on the next run, that is the difference between paging on every blip
and paging when it has stayed broken:

```
alerts {
  rule "provider-down" {
    when job_failed
    job_key "billing:*"
    min_consecutive 3   # the 3rd failed run in a row, and every one after
    throttle 1h
    channels "ops"
  }

  rule "provider-back" {
    when job_recovered
    job_key "billing:*"
    min_consecutive 3   # only after a streak someone was told about
    channels "ops"
  }
}
```

It is not `min_attempts`: that counts the attempts of one run (its retries),
`min_consecutive` counts runs. Both can be set; a rule fires only when both
are met.

**`when job_recovered`** is the good news: it fires on the success that ends a
streak, once per streak, when the streak was at least the rule's
`min_consecutive` long (default 1, any streak). Give it the same
`min_consecutive` as the failure rule it answers, so it never announces the
end of a failure nobody was told about. It needs no `expected_within`;
`throttle` works as on any rule, so a job flapping between failure and success
announces its recovery at most once per window.

The recovery names how many runs failed in a row, since when, and the last
error. Channels see it as a recovery, not a failure: shell
`CRONIQ_EVENT=job_recovered` / `CRONIQ_REASON=job_recovered`, webhook
`"event": "job_recovered"`, email subject `[Croniq] <job> recovered (rule: …)`,
and the delivery log marks it `recovery`.

Once a recovery has gone out, the incident is over: the job's `job_failed`
windows are cleared, so the next failure alerts at once instead of waiting
out a window the outage opened. A `job_recovered` rule keeps its own window.

**With an acknowledgement.** When an
[acknowledgement](#acknowledging-a-failing-job) ends because the job
succeeded, its recovery goes to the job's `job_recovered` rules — whatever
the streak, since someone is waiting for exactly that news — and carries who
acknowledged and why. A job that has no `job_recovered` rule sends it to the
channels of its `job_failed` rules instead. Without an acknowledgement and
without a `job_recovered` rule, a streak ends in silence, as it always has.

## Operator notes

Operators can leave notes on a job and on its runs, so a colleague opening a
failure sees that someone has already looked at it — and what they found.
A note has one of four kinds:

| kind | meaning | text |
|---|---|---|
| `ack` | seen and checked | optional |
| `question` | needs someone's attention | required |
| `idea` | a possible fix or prevention | required |
| `note` | anything else worth knowing | required |

Reading needs `executions:read`; writing needs `notes:write`, which the
`operator` role has by default and `viewer` does not. Admins have it through
the wildcard; an API client needs it granted explicitly. A note can be deleted
by whoever wrote it or by an admin. Both writes land in the audit log as
`note.created` / `note.deleted`.

The author's display name is stored with the note when it is written, so a
note still reads correctly after the user is renamed or removed. For an API
key, which has no user, it is the name of the key's API client (*Settings →
API clients*; the client `croniq init --api-key` seeds is called `default`, and
`PUT /v1/api-clients/{id}` renames it), or the client id when the client has no
row or a blank name. Notes an API key wrote while the client id was stored
instead keep showing it.

Notes are **not** subject to execution retention. A note keeps the id of the
run it was written about after `execution_retention` or `keep_last` has pruned
that run — what was learned about a failure stays readable on the job's
*Notes* tab once the run and its log are gone. Notes of a deleted job are kept
too. Nothing prunes notes automatically; delete them through the dashboard or
`DELETE /v1/notes/{id}`.

### The Notes inbox

*Notes* in the sidebar (under *Runs*, or `g` then `o`) lists every **thread**
with a note in it, newest activity first. A thread is the notes on one run,
or a job's own notes — the ones written on the job rather than on one of its
runs. A run's thread opens beside the list with the run detail; a job's
thread, and the thread of a run retention has since deleted, open with just
their notes, the deleted run's read-only.

Three quick filters, kept in the URL as `?show=`:

| filter | lists |
|---|---|
| Mine | threads you have written in, with what colleagues answered |
| Unread | threads with a note by someone else since you last opened the inbox |
| All | everything (the default) |

A note of any kind counts as news, a plain *checked* included; your own notes
never do. The badge on the sidebar entry is the number of unread threads,
shown up to 99 and then as "99+".

**Opening the inbox marks everything read.** Each user has one marker: the
newest note their inbox has shown (`user_notes_seen`, migration 033). It is
kept on the server, so having read the notes in one browser counts in every
other. It only moves forward and never past the server's clock, and it is
removed with the user. Threads that were new when you arrived stay marked —
and listed under Unread — until you leave the inbox or reload; the next visit
starts from where this one left off. Because it is one instant rather than a
mark per thread, opening the inbox on *Mine*, or with more new threads than
one page shows, also marks the ones not on screen as read. Moving the marker
is your own view state, so — like starring a job — it is not audit-logged.

Through the API:

- `GET /v1/notes/threads?mine=1&unread=1&seen_at=…&limit=…` — the inbox, for
  any caller with `executions:read`. `seen_at` (RFC 3339; use a `Z` offset or
  percent-encode the `+`) is what "unread" is measured from; without it every
  note by someone else counts. Each thread carries its newest ten notes and a
  `note_count`; a page holds 50 threads by default and 200 at most, and a
  longer page is asked for with a larger `limit`. `latest_note_at` is the
  newest note there is.
- `GET /v1/users/me/notes-seen` — the marker and the unread count.
- `PUT /v1/users/me/notes-seen` with `{"seen_at": …}` — move the marker,
  usually to a page's `latest_note_at`.

Both `notes-seen` routes need `executions:read` and a user: an API key or an
API-client token keeps no marker and gets `403`. For such a caller "mine" in
the inbox is the notes written with that same credential.

## Favorite jobs

Each user can star jobs — in the job detail or on the Jobs list. The live
timeline on the dashboard sorts starred jobs first (switchable per browser
with the star button in its header), and the Runs and Jobs screens have a
"Favorites" filter. The Runs filter is `GET /v1/executions?favorites=1`,
resolved on the server, so paging back through history stays complete.

Favorites are stored per user (`user_favorite_jobs`, migration 032) and
managed through `GET /v1/users/me/favorites` and
`PUT`/`DELETE /v1/users/me/favorites/{job_key}`, all needing `jobs:read`. An
API key or API-client token has no user and therefore no favorites: the
endpoints answer `403`, and `favorites=1` on the executions list answers `400`
instead of silently listing everything.

A star belongs to the user, not to the job. It is keyed by job key, so it is
untouched by a Croniqfile reload, survives adopting the job, and comes back
if a deleted job is declared again; it is removed when the user is deleted.
Starring is not audit-logged — it changes nobody else's view. A user may
star at most 500 jobs.

## Maintenance mode

`PUT /v1/maintenance` (admin) freezes dispatch: the scheduler emits no new
work and the work poll hands out nothing. It is either a manual toggle
(`manual_active: true`, on until turned off) or a scheduled
`[window_start, window_end)` window that opens and clears by itself.
`GET /v1/maintenance` returns the state, with `active` and `active_since`
computed server-side, to any authenticated caller.

```sh
# Before the stack is recreated
curl -X PUT https://croniq.example.com/v1/maintenance \
  -H "Authorization: Bearer $CRONIQ_ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"manual_active": true, "note": "deploy 2026-09-28"}'

# Once the health checks pass
curl -X PUT https://croniq.example.com/v1/maintenance \
  -H "Authorization: Bearer $CRONIQ_ADMIN_TOKEN" -H 'Content-Type: application/json' \
  -d '{"manual_active": false}'
```

### What is held and what is skipped

The freeze treats work differently depending on whether it already exists:

| Work | During maintenance |
| --- | --- |
| Executions already running | Finish normally; completions and cancels are processed, and a retry they schedule is queued and held |
| Work already queued | Held in the queue; handed out once maintenance clears |
| `POST /v1/trigger`, event triggers | Accepted and queued; dispatched once maintenance clears |
| `run_on_register` adoption fires | Held, fired once maintenance clears |
| **Scheduled fires** | **Skipped.** The schedule moves past them; nothing catches up afterwards |

Skipping is deliberate — a window of several hours must not end in a burst of
every fire it covered — but it means a daily job due at 02:45 does not run
that day if maintenance stays on overnight. Each skipped fire is:

- logged once per scheduler tick at `INFO`:
  `maintenance active: skipped scheduled fires count=2 job_keys=billing:invoice,ops:cleanup`;
- counted in `croniq_maintenance_skipped_fires_total{job_key}` on `/metrics`,
  so after the window you can tell which jobs need a manual trigger;
- persisted: the job's `next_fire_at` in the store advances with the
  in-memory schedule. A restart during maintenance therefore does not treat
  the skipped fire as a misfire and catch it up, and the skipped fire does not
  show up as overdue afterwards. It is not recorded as a fire: `fire_count`
  and `last_fired_at` stay as they were.

### Knowing that maintenance is still on

A deploy that fails is often meant to leave maintenance on until someone has
looked (fail-closed). Three signals say so:

- **`GET /health`** reports it without authentication, next to — not instead
  of — `status`, which stays `ok` so an image healthcheck does not restart a
  server for doing what it was told:

  ```json
  { "status": "ok", "maintenance": { "active": true, "since": "2026-09-28T09:00:00Z" }, … }
  ```

  The operator note is not included; `/health` is public. `croniq status`
  prints the same.
- **A `maintenance_active` alert rule** fires once maintenance has been on
  longer than `expected_within`:

  ```
  alerts {
    rule "maintenance-too-long" {
      when maintenance_active
      expected_within 30m
      throttle 1h        # optional: repeat every hour while it lasts
      channels "ops"
    }
  }
  ```

  It fires once per activation; with `throttle` it repeats every throttle
  window until maintenance clears. `job_key` does not apply. Channels see
  `CRONIQ_REASON=maintenance_active` and an empty `CRONIQ_JOB_KEY`; webhooks
  get `"event": "maintenance_active"`; the email subject reads
  `[Croniq] maintenance still active (rule: …)`.
- **`active_since`** on `GET /v1/maintenance` (and `since` on `/health`) is
  the start of the current activation. A `PUT` that keeps maintenance on — to
  reword the note, say — carries it over, so editing does not restart the
  clock the alert measures against. A window that opens by itself starts at
  its `window_start`.

### Liveness alerts stand down

While maintenance is active the watchdog does not evaluate `job_missed_fire`,
`job_sla_missed` or `job_blocked` rules. Late fires are the point of the freeze, and a run
whose runner was stopped for the deploy is not a scheduler fault. Neither is
dropped: nothing is marked as alerted meanwhile, so a run still past its SLA
alerts on the first sweep after maintenance clears. Skipped fires are
persisted (above), so they do not alert as missed afterwards.

Before this, a window longer than a rule's `expected_within` raised a false
"missed fire" for every active job — which also made it the only sign that
maintenance had been left on. The `maintenance_active` rule replaces that
signal; add one before relying on the quieter behaviour.

## Where runners keep their `runner_id`

A runner that is not given an id generates one on first start and writes it to
a state file named `runner-id`, so a restart keeps the identity. Every SDK
resolves the id in the same order: explicit configuration, then the
`RUNNER_ID` environment variable, then that state file. The file's directory
is `CRONIQ_RUNNER_DATA_DIR` when set; otherwise each SDK uses its platform's
convention:

| SDK | Default directory when `CRONIQ_RUNNER_DATA_DIR` is unset |
|---|---|
| Rust (`croniq-runner-sdk`, `croniq-shell-runner`), Go | `/var/lib/croniq-runner` |
| Python | `$XDG_STATE_HOME/croniq`, else `~/.local/state/croniq` |
| TypeScript | `$XDG_STATE_HOME/croniq-runner`, else `~/.local/state/croniq-runner`; `%LOCALAPPDATA%\croniq-runner` on Windows |
| .NET | `<LocalApplicationData>/croniq-runner` (`~/.local/share/croniq-runner` on Linux) |
| Java | `$XDG_DATA_HOME/croniq-runner`, else `~/.local/share/croniq-runner` |

The defaults differ and stay that way on purpose: moving one would orphan the
state file of every runner already deployed with it, and each of those would
come up under a new `runner_id` — which, under the identity binding below,
is a new identity bound on its first poll. **In a container, set
`CRONIQ_RUNNER_DATA_DIR` to a mounted volume** (or set `RUNNER_ID`) rather than
relying on any default, since none of them survives a container recreate.

If the state file cannot be written, the runner still starts, with an id that
will not survive the next restart, and logs a warning naming the path (Python
and Java logged nothing visible before review 2026-10-24, K-6). That is the
usual cause of a runner whose id changes on every restart; every SDK's
warning starts with `could not persist` (case varies).

## Runner identity ownership

A `runner_id` is bound to the credential that first used it in the work
protocol (first-writer-wins); see the README's *Runner identity in the work
protocol* section for the semantics and the
`pull_api { runner_identity_binding … }` switch. Operationally:

- **Symptom of a mismatch**: work requests return `403 Forbidden` and the
  server logs `work request refused — this runner_id is bound to a different
  credential`, plus a `runner.identity_rejected` audit event (target = the
  runner id). The refusal happens before the registry is touched, so the
  incumbent runner is unaffected: its lease is not extended by the stranger,
  its claims are not requeued, and it is not fenced out with `409`.
- **Runner SDKs treat a `403` as fatal** and stop on the first one, surfacing an
  error that names the `runner_id` and the fix. Retrying cannot clear a `403` —
  unlike the `409` of an instance takeover, where a deposed runner may
  legitimately win its identity back — and a runner that retried anyway looked
  merely *idle*, which was the diagnostic trap issue
  [#437](https://github.com/nuetzliches/croniq/issues/437) closed. The
  behaviour is pinned for every SDK by conformance case
  `15-poll-403-ownership-fatal`. So the symptom is a runner that **exits**; the
  server log and the audit trail say why.
- **Two causes worth distinguishing.** Either two runners genuinely share a
  `runner_id` and hold different credentials (give each its own id — the same
  advice as for identity flapping above), or a `runner_id` is legitimately
  moving to a new credential (a re-keyed runner pool, a runner migrated to
  another team's client). For the second case, release the binding:

  ```sh
  curl -X DELETE http://localhost:4000/v1/runners/shell-runner-vps-prod \
    -H "Authorization: ApiKey croniq_…"
  ```

  This deregisters the runner *and* frees its id, so the next poll binds it to
  whoever polls first. Requires the `runners:write` scope.
- **Upgrading an existing deployment** needs no preparation: the table starts
  empty, so every runner binds itself on its first poll after the upgrade. The
  window worth knowing about is that first poll — whoever polls first wins the
  id. If an id is bound to the wrong credential, release it as above.
- **A store failure fails closed**: if the binding cannot be read or written,
  work requests get `503` rather than being waved through. Runners retry, so
  this self-heals when the store recovers.

## Dispatch order and `priority`

When a runner polls, the server hands it the queued executions it may run in
this order:

1. **Highest effective priority first.** A job declares `priority low`,
   `normal` (the default) or `high` (issue #819); `defaults { priority … }`
   sets it for the jobs declared after the block.
2. **Queue position among equals** — FIFO, which is all there was before
   `priority` existed and all there still is for a Croniqfile that never
   uses it.

```hcl
job orders:sync      { every 1 minute;  priority high }
job reports:rebuild  { every 15 minutes }
job orders:reconcile { every 1 hour;    priority low }   # safety net
```

This matters when a **backlog drains**: after a runner restart, a stall or a
saturated pool, the fires that piled up used to be dispatched in fire order, so
an hourly safety-net reconcile competed on equal terms with the job whose
latency someone cares about. With the levels above, the backlog drains
`orders:sync` first, `orders:reconcile` last. Nothing in flight is pre-empted —
priority only decides which waiting execution goes next.

**Aging bounds starvation.** An execution's effective level is its declared
level plus one for every **five minutes** it has been waiting since its
`fire_at` (capped at a day's worth). A `low` execution that has waited ten
minutes competes as a fresh `high` one and wins the tie on queue position. Put
the other way round: each level is a five-minute head start. A steady stream of
`high` work can delay a `low` job, but not indefinitely. Because every item in
a backlog ages at the same rate, a backlog that formed during one long stall
still drains by level — aging only reorders items whose wait differs by more
than five minutes per level.

Aging applies whether or not any job declares a priority. In a Croniqfile that
never uses the directive the queue is still FIFO, with one exception: an
execution that has waited more than five minutes longer than the ones queued
ahead of it goes first. In practice that is an execution the watchdog requeued
to the *back* of the queue (a stale claim, a runner takeover) — it keeps its
original `fire_at`, so it no longer waits behind work that fired after it.

**Jobs that fire together are ranked together.** The scheduler writes every
fire that falls due in one tick before it queues any of them, so a runner that
is already waiting sees the whole wave at once and takes its `high` jobs first.
Up to v0.47.0 each fire was queued as soon as it was written: an idle or
partly idle runner took a wave in the scheduler's internal order, the same in
every wave, and `priority` only ranked what happened to be queued together
(issue #841).

What it composes with:

- **The concurrency guards still win.** A `high` execution held back by its
  own `singleton` / `max_concurrent` or by its `concurrency_group` is skipped
  in place, exactly like before: it keeps its queue position, it does not hold
  back the lower-priority work behind it, and it goes first once its slot
  frees. Priority orders the executions that *may* run; it never lets one past
  a guard.
- **Capabilities still filter first.** A runner is only ever offered work it
  can execute, so a `high` item requiring `gpu` does not delay anything for a
  runner without that capability.
- **Every fire path carries it.** The level is stamped into the job's compiled
  metadata as the reserved `__priority` key, so scheduled fires, `POST
  /v1/trigger`, MCP fires, retries, watchdog requeues and dead-letter replays
  are all ranked alike. Caller-supplied metadata cannot set it — the `__`
  namespace is stripped at every ingress — so a client cannot move its own
  trigger to the front. `metadata { priority high }`, the label some
  Croniqfiles used before the directive existed, stays a plain label and ranks
  nothing.
- **`coalesce` is unaffected.** A trigger folds into the *oldest* queued
  execution of its job, as before.
- **`ephemeral` jobs are ranked too.** Their single queued item is a queued
  item like any other; priority needs no persisted row.
- **Jobs created via the API or registered by an SDK
  (`POST /v1/jobs/register`) are `normal`.** `priority` is a Croniqfile
  directive only, for now.

A server restart rebuilds the queue from the store, so queue position among
equals is not preserved across it (see the caveats below) — but the levels
are, because they travel on each execution row.

## Serializing jobs against a shared upstream limit

`singleton` / `max_concurrent` are **per job**: they cap how many executions of
*that one job* may be in flight. They do not compose across jobs, so they
cannot express "these N jobs share one budget" — the shape you get whenever
several jobs call the same third-party API under one account-wide rate limit,
where any two of them running at once blows the quota regardless of *which*
two.

What expresses it today is runner topology: pin the whole set to a capability
that exactly one runner advertises, and give that runner a capacity of one.

1. **Require the same capability on every job in the set.**

   ```hcl
   job sync:tickets  { every day at 03:00; runner { require api-x } }
   job sync:contacts { every day at 03:15; runner { require api-x } }
   job push:status   { every 15 minutes;   runner { require api-x } }
   ```

   It must be `require`, not `prefer`. Dispatch matches on `require` alone;
   `prefer` travels to the runner as metadata and never influences which
   runner receives an item.

2. **Run exactly one runner advertising `api-x`, with an inflight capacity of
   one.** That single slot *is* the shared budget. The setting is
   `max_inflight` (Rust, Python), `maxInflight` (TypeScript, Java),
   `WithMaxInflight` (Go) or `MaxInflight` (.NET); the demo runner image reads
   `RUNNER_MAX_INFLIGHT`. **It defaults to 5 in every SDK**, so leaving it
   unset gives the set five concurrent slots, not one.

3. **Keep the jobs in `queued` mode** (the default) — see the ephemeral caveat
   below.

### What this guarantees

Within such a pool the jobs are **serialized, not merely throttled**: the work
queue is FIFO and the poll hands out at most one item at a time, so a job
enqueued after another one runs after it. That is a stronger property than the
rate limit you were reaching for, and it is worth knowing you have it — it is
what lets a status-push job be ordered after the sync job whose row it would
otherwise overwrite. It holds among jobs of equal [`priority`](#dispatch-order-and-priority):
give the set one level, or a `high` member enqueued later overtakes the rest.

Pinning a set of jobs to a saturated pool does **not** stall anything else.
An item the requesting runner cannot execute is skipped in place rather than
blocking the queue head, so other runners keep draining their own work while
the `api-x` pool is busy.

### Caveats

Each of these is invisible from the Croniqfile, which is why they are listed
here rather than left to be discovered:

- **A second runner advertising the same capability silently doubles the
  budget.** There is no validation error and no warning: capabilities are
  announced by runners at poll time, so nothing at config-compile time can
  know how many processes claim `api-x`. The limit is a property of the
  upstream API but lives in your deployment topology — scaling the pool and
  honouring the quota are the same knob, pulled in opposite directions. Treat
  the replica count of that runner as a documented invariant, not a capacity
  dial.
- **The pool is a single point of failure.** One runner is the whole capacity,
  so while it is down the set does not run at all. The work is not lost —
  queued executions wait, and the watchdog sweeps recover anything that was
  claimed — but there is no failover, by construction. Supervise the process.
- **FIFO means *enqueue* order, not `scheduled_for` order.** A watchdog
  requeue of a stale claim, or a runner takeover that requeues a lost
  session's claims, puts the execution at the *back* of the queue. So a
  retried job can land after work that was scheduled later than it — unless
  it has been waiting five minutes longer than that work, at which point
  [aging](#dispatch-order-and-priority) moves it ahead again. If you need
  ordering by logical time, this recipe does not give it.
- **`ephemeral` jobs do not belong in such a pool.** They are subject to the
  runner's capacity like anything else, but an ephemeral job keeps only its
  latest fire: when the next one fires, any earlier still-unclaimed item for
  that job is dropped from the queue (issue #263). Waiting behind a serialized
  pool is exactly the situation that makes a fire wait, so fires will be
  discarded silently and leave no execution row to notice them by. Use
  `queued` whenever every fire has to run. (Relatedly, `singleton` /
  `max_concurrent` on an `ephemeral` job is rejected at config-validation
  time — issue #302.)
- **The queue is in-memory; a server restart re-derives it from the store.**
  Queued rows are re-enqueued by the watchdog's reconcile sweep, so the set
  resumes, but the pre-restart enqueue order is not preserved.

The declarative alternative below does not depend on runner topology, and it
is what to reach for in new configuration; this recipe stays documented because
it is the only option for `ephemeral` jobs and for pinning work to specific
hardware.

## Shared concurrency budgets (`concurrency_group`)

A `concurrency_group` names a budget several jobs draw on, so the constraint
lives in the Croniqfile instead of in the deployment:

```hcl
concurrency_group api-x {
  max_concurrent 1
}

job sync:tickets  { every day at 03:00; concurrency_group api-x }
job sync:contacts { every day at 03:15; concurrency_group api-x }
job push:status   { every 15 minutes;   concurrency_group api-x }
```

The cap applies to the **set**: at most one execution across all three may be
claimed at a time, regardless of which. `max_concurrent N` on a group allows N.
The two guards compose — a job may cap itself with `singleton` and still draw
on a shared budget — and the group is checked at claim time, on the same code
path as the per-job guard, so it applies to scheduled fires, manual
`POST /v1/trigger` calls and retries alike.

Compared with the runner-pool recipe above:

- **The invariant is in the file, and it is enforced.** An undefined group name
  is a config error, not a silent no-op, and adding a second runner cannot
  double the budget — no runner topology can.
- **Any runner may execute the work.** The pool recipe's single point of
  failure is gone: capacity and the upstream limit are separate knobs again.
- **It requires `queued` mode.** The guard counts persisted `claimed` rows, so
  `concurrency_group` on an `ephemeral` job is rejected at validation time
  (following issue #302). For an ephemeral job the runner-pool recipe remains
  the only option.

### Failure behaviour: fail-closed

If the store cannot be read at claim time, a grouped item is **not**
dispatched: it keeps its queue position and the next poll retries it. This is
deliberately different from the per-job guard, which dispatches on a store
error because a rare self-overlap is the lesser evil. A group protects a budget
that is not local — a third-party quota — where one execution too many buys a
`429` with an escalating `Retry-After` that can abort an entire run. The same
applies if the claim itself fails to persist: the item is dropped from that
batch rather than handed out without a `claimed` row (which the next poll's
count would not see), and the watchdog's reconcile sweep re-enqueues the still
`queued` row.

The practical cost is one poll interval of delay while the store is unavailable
— during which nothing else is running either.

### Ordering: a rate limiter, with FIFO under conditions

A group at `max_concurrent 1` releases its members in **enqueue order**, so a
status-push job queued after a sync job runs after it. That property is pinned
by a test (`concurrency_group_releases_in_enqueue_order`), but it is
*conditional*, and the conditions matter more than the guarantee:

- **Every member must be claimable by the polling runner.** Items whose
  `require` a runner does not satisfy are skipped in place, so a group whose
  members carry different capabilities can be released out of order — the
  runner that cannot execute the head item claims the one behind it.
- **No member may be blocked by another guard.** A member held back by its own
  `singleton` is skipped the same way, and the next member goes first.
- **Every member must share one `priority`.** A higher-priority member is
  handed out ahead of members queued before it (see
  [Dispatch order and `priority`](#dispatch-order-and-priority)).
- **Nothing may have been requeued in between.** A watchdog requeue or a runner
  takeover moves an execution to the *back* of the queue, and a server restart
  rebuilds the queue from the store without preserving cross-job order at all
  (same caveat as the recipe above).

Treat a group as a **rate limiter that happens to be FIFO** among equally
eligible members. Where ordering is a hard requirement, keep the members'
`require` sets identical and do not add per-job guards on top — or use the
runner-pool recipe, whose single one-slot runner enforces order structurally
rather than by convention.

## Event triggers next to a periodic job

A job on a schedule that consumers also fire out of band — a webhook lands, a
row changes, and something calls `POST /v1/trigger` to have the work done now
instead of at the next tick:

```hcl
job inbox:sync {
  every 1 minute
  singleton
  runner { require worker }
}
```

What follows is what happens when the schedule and the trigger collide, and
which knobs are the right ones when many consumers trigger at once.

### `singleton` gates dispatch, it does not suppress fires

The guard is not "do not fire again". The scheduler keeps firing every minute
and keeps writing `queued` execution rows; only the *dispatch* is held back,
against a count of `claimed` rows taken from the store and therefore shared
across every runner. The gate does not distinguish a scheduled fire from a
manual one — both carry the same `__max_concurrent` out of the job's compiled
metadata.

A blocked item is **skipped in place**: it keeps its queue position rather than
being dropped or starving the items behind it (`dequeue_for_where`, issue
#278). And every processed completion calls `work_notify.notify_waiters()`
precisely because a `claimed → terminal` transition frees a slot, so a runner
sitting in a long poll re-evaluates at once instead of waiting out its poll
timeout.

So the default is already the behaviour you want: a trigger arriving mid-run
queues behind the run and starts a round-trip after it finishes. The guard
never cancels it.

### Alerting on a fire that waits too long

Because a held slot queues fires silently, a run that never finishes stalls
the job without any other alert firing: the scheduler *did* enqueue every fire,
so `job_missed_fire` is satisfied, and nothing failed (issue #796). A
`job_blocked` rule covers that gap:

```
alerts {
  rule "stuck-queue" {
    when job_blocked
    job_key "example:*"
    expected_within 2h   # how long a fire may wait undispatched
    throttle 6h          # optional: repeat every 6h while it stays stuck
    channels "ops"
  }
}
```

The watchdog judges each job's **oldest** queued execution, measured from when
it became due (`max(created_at, fire_at)`, so a retry waiting out its backoff
is not counted). Past `expected_within` the rule fires once for that execution
— again every `throttle` window when the rule sets one — and once it leaves
the queue the next stuck one starts afresh. The message names the claim holding
the job's slot (execution id, runner, claim time), which is what to cancel, and
how many fires are queued. With no claim of the job's own it says so: then no
eligible runner is taking the work, or a `concurrency_group` slot is held by
another job. Channels see `CRONIQ_REASON=job_blocked`; webhooks keep
`"event": "job_failed"` with `"reason": "job_blocked"`, like the other
job-scoped triggers. The rule stands down while maintenance is active.

Pick `expected_within` above the job's normal queueing delay: for a `singleton`
that is roughly its longest run plus one schedule interval.

### What the wait actually costs

The queue is FIFO among equal [`priority`](#dispatch-order-and-priority) and the
trigger joins at the back:

```
wait ≈ remaining run time + (scheduled fires already queued × run duration)
```

With a two-second job on a one-minute schedule the queue is empty in practice
and the event run starts almost immediately. The formula only bites when a run
can outlast its own interval: the backlog then grows until `max_queue_depth`
(default 10), after which the scheduler logs `skipping execution — queue
overflow` and a trigger is answered `429` with a `Retry-After`. That is the
signal to stretch the schedule and let the trigger be the fast path, with the
schedule demoted to a reconciler for missed signals.

Keep the job's `timeout` tight for the same reason. The slot is held for as
long as an execution stays `claimed`, so an unbounded downstream call turns
"the event run waits two seconds" into "the event run waits until the reaper
gets to it". A manual trigger without `timeout` inherits the job's; with
neither, it is five minutes.

### Four ways the event run disappears anyway

1. **An `idempotency_key` that is stable per entity.** The dedup lookup matches
   `queued` and `claimed` rows *and* anything created within
   `trigger_dedup_window` (default 10 m). Two consequences, both silent: a
   trigger during a run is answered with the id of an execution that started
   *before* the event and therefore cannot contain it, and a trigger minutes
   after a finished run does nothing at all. Use an event-scoped key (the event
   id) or none — the key is for deduplicating a retrying producer, not for
   collapsing distinct events.
2. **`max_queue_depth`** — see above; the trigger is rejected, not deferred.
3. **`ephemeral`** — `singleton` is rejected there outright (issue #302), and
   its replace-latest semantics apply only to scheduled fires: the trigger path
   always enqueues a persisted, non-ephemeral item, while `ephemeral` forces
   `max_queue_depth` to 1, so the second trigger gets a `429`.
4. **A `queue_ttl` shorter than the backlog** — the watchdog cancels queued
   executions once they exceed it.

### Many producers, one work list

Now the burst: twenty participants produce the same signal within a minute,
and the job drains a work list rather than processing one named item. One run
per burst is the goal. None of these gets there:

- **`max_queue_depth 1`** collapses by rejecting. It keeps the oldest rather
  than the newest, reports the collapse as an error, and races — the queued
  item can be claimed between the depth check and the commit of the last event,
  which is then only picked up at the next scheduled tick.
- **A coarse `idempotency_key`** collapses for real, but backwards, into
  running and recently finished executions. It loses exactly the events that
  arrive during a run.
- **A debounce in the consumer** collapses per process. Twenty producers each
  debounce their own stream and still send twenty triggers.

The server-side answer is `coalesce` (issue #759), described in the next
section. Without it — or alongside it — the one consumer-side collapse that
survives distribution is to make the trigger conditional on the work list's
`0 → 1` transition: trigger only when the insert took the list from empty to
non-empty, in the same transaction as the event itself. That collapse works
because every producer sees the same table. The job then reads the work list
**at start**, never at enqueue, so a run that is still queued covers every
event that arrives before it is claimed — the same forward-only property the
guard gives you, one layer up.

Around either: keep the job `singleton` and `queued`, `max_queue_depth` at 2–3
as a net, no `idempotency_key`, a tight `timeout`, and let the schedule tick
slowly.

### `coalesce`: one run per burst

```hcl
job inbox:sync {
  every 5 minutes
  singleton
  coalesce
  runner { require worker }
}
```

A trigger on a job that declares `coalesce` folds into an execution of that
job that is **already queued and not yet claimed**, instead of enqueuing its
own. What the operator gets is trailing-edge collapsing with no timer and no
new scheduler state:

| State when the trigger arrives | Behaviour |
| --- | --- |
| Nothing queued, nothing in flight | Enqueue, exactly as without the directive |
| An execution is **queued** | Fold into it: `200`, its `execution_id`, `coalesced: true` |
| An execution is **claimed**, nothing queued | Enqueue one follow-up; the rest of the burst folds into that |

So twenty events during a run produce at most two runs: the one in flight,
plus one that starts after it. Latency is unchanged — the follow-up starts as
soon as the slot frees.

The fold is **forward-only**, and structurally so rather than by a rule
someone has to remember. Only queued items are candidates, and an item leaves
the queue and has its claim persisted under the same lock the fold decides
under. A trigger can therefore never be answered with an execution that has
already started — which is exactly the failure a coarse `idempotency_key` has,
and the reason that knob is not the answer here.

It composes with the guards rather than replacing them. `coalesce` decides
whether an item is *created*; `singleton` / `max_concurrent` and
`concurrency_group` decide when it is *dispatched*. A job may declare
`coalesce` without a guard — the fold then happens against the queue only,
since nothing bounds the in-flight count. `max_queue_depth` still applies, so
the directive is a collapse, not an exemption.

Scheduled fires are fold *targets* but, with the bare directive, are never
themselves folded: the scheduler keeps firing on its own schedule. A trigger
arriving while a tick's run is still queued folds into it, because that run has
not read the work list yet.

#### `coalesce schedule`: fold scheduled fires too

```hcl
job mail:inbox-poll {
  every 1 minute
  singleton
  timeout 5 minutes
  coalesce schedule
}
```

For a **level-triggered poller** — the handler drains "whatever is open now" —
every scheduled fire that queues up behind a stuck run is wasted: once its turn
comes, the first one has already drained everything. Eight minutes of stall
used to mean eight runs afterwards, all but the first finding nothing.

`coalesce schedule` (issue #818) folds a scheduled fire into an execution of
the job that is **already queued and not yet claimed**, by the same rule a
trigger folds: never into a claimed run, and never into a run a parameterised
trigger created. After a stall at most one scheduled run waits behind the stuck
one. A folded fire creates no execution row and no work item; the schedule
advances as for any fire, and the scheduler logs
`scheduled fire coalesced into a queued execution`. It includes the trigger
fold of the bare `coalesce`, since a parameterless trigger asks for exactly
what such a fire asks for.

Compared with the other levers: `max_queue_depth 1` also bounds the backlog,
but it rejects the newest fire *and* rejects triggers with `429`, and it keeps
the oldest queued run. `queue_ttl` cancels by age, including a parameterised
trigger's run. `ephemeral` replaces the queued fire but keeps no history and
cannot be `singleton`. `coalesce schedule` only ever folds unparameterised
work into unparameterised work that has not started.

Two things it deliberately does not do. It does not accumulate the collapsed
payloads into a list — that would change the shape the job sees. And it is
never inferred: nothing on the server can tell whether two payloads mean the
same thing, so it is an opt-in declaration on the job.

`ephemeral` jobs reject it at validation time, for the reason #302 gives for
the concurrency guard: they keep at most one queued fire, which the next
scheduled one replaces outright, while the trigger path enqueues a persisted
item regardless.

The MCP `job_trigger` tool folds by the same rule, sharing the predicates that
decide it, so an agent firing a job in a loop collapses exactly as an HTTP
producer does. Its answer is prose rather than a response body, and it names
the execution that absorbed the call.

The response field is `coalesced`, distinct from `deduplicated`. Both mean
"no new execution", but `deduplicated` can hand back a run that started before
the event, and `coalesced` never does. A producer that retries on one and not
the other needs to tell them apart. SDK support for the field lands per
language as a follow-up; a client that does not know it yet still sees the
absorbing `execution_id` and a `200`.

### Parameterised triggers are never collapsible

A trigger's `metadata` is arbitrary JSON, forwarded to the runner and persisted
on the execution row, so a trigger can name the item it is about. That is the
dividing line:

- **Parameterless trigger** — "there is work, run soon". Two of them are
  interchangeable, so collapsing them loses nothing.
- **Parameterised trigger** — "process *this*". Every one must produce its own
  run; collapsing two drops work that nothing afterwards can show.

Croniq does not infer which kind a job receives, and deliberately so: nothing
on the server can tell whether two payloads mean the same thing. Whichever
collapse you use — the `0 → 1` recipe above, or `coalesce` — applies to the
parameterless case only.

`coalesce` enforces that itself, and this is the part an operator cannot get
wrong by setting a flag: **a trigger carrying caller `metadata` is never
folded**, on any job. It is not eligible to fold, and the execution it creates
is not eligible to absorb a later signal either — so the parameterised run
never ends up carrying work it was not asked to do.

Croniq holds three more caller fields to the same rule, though they are not
payload: a trigger that sets `require`, `prefer` or `timeout` is not folded
either. Each says something specific about the run being asked for, and a fold
would drop it silently — an explicit `require` would end up routed to whatever
runner the queued item was bound for. The burst this directive exists for
sends a job key and nothing else, so the narrower rule costs it nothing.

`idempotency_key` is not on that list. It identifies the call, not the run, and
its own dedup lookup has already run and missed by the time a fold is
considered.

## Orphaned claims (issue #374)

A `claimed` execution whose runner process vanished is recovered by
complementary mechanisms — no operator action needed:

- **Runner restart (same `runner_id`, new `instance_id`)**: the first poll of
  the new process takes the identity over and the old session's claims are
  requeued immediately. Each takeover logs a warning and records a
  `runner.takeover` audit event (target = the runner id). The deposed
  instance id is fenced — if the old process is actually still alive
  (duplicate deployment sharing one `runner_id`), its polls get
  `409 Conflict` and the SDK exits after its conflict streak — three
  consecutive conflicts by default, tunable per runner as
  `max_consecutive_poll_conflicts` (issue #466 brought the budget to the Go,
  Python, TypeScript and Java SDKs; the Rust and .NET ones had it already,
  and the other four retried forever until then).
  Consequence for rolling deploys with overlap: the draining old instance's
  in-flight claims are requeued at takeover and may run twice — prefer
  stop-before-start, or give each replica its own `runner_id`.

  **Identity flapping (duplicate deployment + restart policy)**: the fencing
  above converges to a stable winner only when the fenced loser *stays*
  exited. Under a container restart policy (`restart: always` & co.) the
  loser comes back with a fresh `instance_id`, immediately takes the
  identity over, fences the other process, which crashes out, restarts, and
  takes over again — an endless alternating takeover ping-pong. Jobs keep
  running, so this is easy to miss, but every switch requeues the loser's
  claims (churn, possible double runs). The server detects it: **3 or more
  takeovers of the same `runner_id` within 10 minutes** log a
  `runner identity flapping` warning and record a `runner.identity_flapping`
  audit event (throttled to once per window while the flapping lasts). If
  you see either, two live deployments almost certainly share one
  `runner_id` — give each replica its own `runner_id` (or stop one). A
  steady stream of `runner.takeover` events with no matching deploys points
  at the same root cause.
- **Unreported claims** (on every poll, issue #817): each poll lists the
  executions the runner holds in its `inflight` array, and the first poll
  after an assignment arrives already lists it. A claim the runner has not
  listed — and not renewed — for **60 seconds** was never started: the poll
  response carrying it was lost (client-side poll timeout, dropped
  connection through a proxy) or the runner discarded it. The poll handler
  requeues it with the same attempt number, logs
  `requeued claimed execution its runner no longer reports in flight`, and
  records an `execution.unreported_claim_requeued` audit event plus a `warn`
  line in the execution's own log. Without this, such a claim waited for the
  stale-claim reaper below, and a `singleton` job held every fire behind it
  for `timeout + grace`. A custom runner that does not send `inflight` loses
  its claims after 60 s this way and its work is run twice, so a runner must
  report every execution it holds on every poll — all Croniq SDKs do. After a
  server restart the lease map is empty, so claims from before the restart
  fall to the reaper.
- **Stale-claim reaper** (watchdog sweep, every 30 s): any execution still
  `claimed` after the job `timeout` (default `5m`) plus a grace window of
  `max(2 × lease_ttl, 120 s)` is requeued with the same attempt number,
  regardless of runner liveness — this also catches claims orphaned across a
  server restart. Claims with a **fresh lease** are exempt, so a
  slow-but-alive handler is never double-run — but only up to **twice**
  `timeout + grace` (issue #792). A runner that honours `timeout` cannot
  hold a claim that long, so one that still reports it in flight is wedged
  on its own bookkeeping (typically an ack stuck on a half-open connection),
  and the claim is reaped with a
  `runner still reports the execution in flight` warning. Before this cap
  such a claim stayed exempt for as long as the runner kept polling, and a
  `singleton` job behind it stalled until a server restart.
  Each reap logs a `watchdog: requeued stale claimed execution` warning and an
  `execution.stale_claim_requeued` audit event; recurring reaps for the same
  job are the signal to investigate that runner's stability.

  **Leases are per execution** (issue #438). An execution's lease is stamped
  when the work is dispatched and refreshed by either of two things the
  runner does: a poll that lists the execution in its `inflight` array, or a
  `POST /v1/work/renew` naming it. A lease refreshed inside the same
  `max(2 × lease_ttl, 120 s)` window exempts *that* execution and nothing
  else — a runner wedged on some of its claims no longer keeps the reaper off
  all of them because one renew timer is still ticking. The renew endpoint
  enforces the same shape: it verifies the named execution exists, is
  `claimed`, and is held by the calling runner, answering `404` / `409`
  instead of reporting success for an execution it did not consult. Runner
  SDKs run one renew timer per execution, so no runner configuration changes.

  Lease state is in memory: after a server restart it is empty and refills
  from the runners' next polls, well inside the grace window, so a restart
  cannot cause a premature reap.
- **Queued-reconcile sweep** (same watchdog cadence): a row that is `queued`
  in the store but missing from the in-memory dispatch queue (e.g. a requeue
  that could not be re-enqueued right away, or a server restart between store
  write and dispatch) is re-enqueued. Rows queued less than 60 s ago are left
  alone: their producer writes the row first and enqueues it right after (the
  scheduler for a whole tick at once), so a younger row is not stranded yet.
  A WARN `re-enqueued stranded queued execution` therefore means work really
  went missing; its `queued_for_secs` says for how long. If the row's job no
  longer exists in the DSL or the store, the execution is cancelled instead, with an
  `execution.stranded_queued_cancelled` audit event.

The claim sweeps list the **oldest claims first**, so with more than 500
concurrent in-flight claims the overflow only defers the newest claims to a
later sweep — the orphaned/SLA-breached claims the sweeps target are always
inside the window (no starvation). The reconcile sweep likewise processes up
to 500 rows per tick, oldest-due first; a larger backlog drains across ticks.

A `singleton` job wedged by such an orphan therefore self-heals within one
sweep after `timeout + grace` at the latest — or `2 × (timeout + grace)`
when its runner keeps reporting the claim in flight.

The `timeout` these bounds are computed from is the one the job compiles to,
so write it as a duration: `timeout 4h` or `timeout 4 hours`. Until #792
the compiler read only the first word, so `timeout 4 hours` became `4` — four
*seconds* — and the reaper's threshold showed up as `threshold_secs=124`
(4 s + 120 s grace) in its log line. `croniq validate` now rejects a
`timeout` or `queue_ttl` it cannot read.

### A fire only just due is not overdue

`croniq_job_overdue` and the `overdue` flag of `GET /v1/jobs/states` (the
dashboard's red "overdue") are set only once an active job's next fire is
more than **30 seconds** past due.

The scheduler ticks once a second and writes the new next fire when it takes
the old one. Every job is therefore briefly past due right before it fires.
With no margin, a scrape or a dashboard read in that instant saw a healthy
job as overdue, and the recommended `croniq_job_overdue == 1` alert could
trip at random. A scheduler that has really stopped is still flagged within
half a minute. `job_missed_fire` alerts are unaffected: they have their own
grace, the rule's `expected_within`.

### Removed jobs stop being reported

`croniq_job_last_fire_timestamp`, `croniq_job_next_fire_timestamp` and
`croniq_job_overdue` are emitted only for jobs the running configuration
defines — and so are `GET /v1/jobs/states` (what the dashboard reads), the
watchdog's `job_missed_fire` alerts, and the MCP `list_jobs` tool. All four
read the same table, so all four apply the same rule.

Their source, `job_states`, outlives the job that created it — nothing deletes
a row when a job is removed from the Croniqfile. Until
[issue #470](https://github.com/nuetzliches/croniq/issues/470) the exporter read
straight from that table, so a job deleted months earlier kept reporting
`croniq_job_overdue{job_key="demo:smoke"} 1` forever. Anyone following the
recommended `croniq_job_overdue == 1` alert got a permanent false positive they
could only clear with direct SQL against a stopped server.

The rows themselves are still kept — a job commented out for a week should keep
its state, and the loader cannot tell "removed" from "temporarily absent". It
does log them once at startup, naming the keys. To clear one deliberately:

```bash
curl -X DELETE -H "Authorization: ApiKey $ADMIN_KEY"   "$CRONIQ_URL/v1/jobs/demo:smoke"
```

which now removes the `job_states` row along with the definition.

A server with no trigger map to consult — an embedding, or a store-only mode —
reports **everything** rather than nothing. Losing every per-job signal is a
worse failure than showing a stale one, and it would be silent.

### Disabled jobs stop being reported as overdue

The same table tells the same half-truth about a job that is still defined but
switched off. `job_states` is written when a job *fires*, so a job that ran on
a real schedule and was then changed to `disabled` keeps the row its last fire
wrote: status `active`, `next_fire_at` at the fire that never came. That
instant recedes further into the past every minute and never advances — the
exact signature of a stalled scheduler.

So the four consumers above project the running configuration over the stored
row: a job whose live schedule is `disabled` reports `status: disabled` with no
next fire on `GET /v1/jobs/states`, emits no `croniq_job_next_fire_timestamp`
and no `croniq_job_overdue`, and never trips a `job_missed_fire` alert
([issue #752](https://github.com/nuetzliches/croniq/issues/752)).
`croniq_job_last_fire_timestamp` still reports — that fire did happen.

Booting also **heals** the row (status `disabled`, no next fire), because a
disabled job never fires again and so has no other chance to correct itself. A
hot reload does not write to the store at all, which is why the projection
exists as well as the heal.

### Watchdog metrics

The frequency of these recovery actions is the operator signal, so `/metrics`
exposes them as cumulative Prometheus counters (process lifetime):

- `croniq_watchdog_requeued_total{reason="dead_runner"|"stale_claim"|"reconciled"}`
  — executions requeued by the dead-runner sweep + inline takeover, the
  stale-claim reaper, and the queued-reconcile sweep respectively. A rising
  `dead_runner`/`stale_claim` rate means unstable runners.
- `croniq_watchdog_cancelled_total{reason="queue_ttl"|"stranded"}` — queued
  executions cancelled on `queue_ttl` expiry, and stranded rows cancelled
  because their job was deleted with work still in flight.
- `croniq_watchdog_sla_missed_total` / `croniq_watchdog_missed_fires_total` —
  `job_sla_missed` / `job_missed_fire` alerts fired by the sweep.
- `croniq_watchdog_maintenance_alerts_total` — `maintenance_active` alerts
  fired by the sweep (see [Maintenance mode](#maintenance-mode)).
- `croniq_watchdog_blocked_alerts_total` — `job_blocked` alerts fired by the
  sweep (see [Alerting on a fire that waits too long](#alerting-on-a-fire-that-waits-too-long)).

## Data retention

The server's watchdog runs a housekeeping sweep every 30 s. Two sources of
row growth are capped there; both apply to the SQLite and Postgres backends.

### Dead letters

Per-job `dead_letter { retention <dur> }` (default `30d`). Each dead-letter row
is stamped with an `expires_at = created_at + retention` at write time; the
sweep deletes rows past their `expires_at`. Set `retention 0` (or
`dead_letter { enabled false }`) to disable.

Rows without an `expires_at` are **never auto-purged** — deliberately so. That
covers `retention 0` rows and the one-time cohort backfilled by migration 009
(orphaned `dead` executions from before the #104 fix), where stamping a
retention retroactively would have silently deleted triage data nobody chose a
TTL for. If such rows have piled up, clear them explicitly: bulk-delete in the
Dead Letters UI, `DELETE /v1/dead-letters/{id}`, or
`POST /v1/dead-letters/bulk-delete` (optionally scoped to a `job_key`).

### Terminal executions (issue #344)

Non-`ephemeral` executions are persisted for run history and would otherwise
accumulate forever. Two **opt-in** knobs cap them; both prune terminal
executions (`completed` / `failed` / `cancelled`) together with their logs.

A `dead` execution is pruned by these knobs **only when no dead-letter row
references it**. One that has a letter is left to dead-letter retention above,
as before. One that never produced a letter — or whose letter has already been
purged — used to fall through every retention path and grow without bound,
because dead-letter retention only ever deletes from `dead_letters`
([issue #470](https://github.com/nuetzliches/croniq/issues/470)).

- **Age sweep** — `server { execution_retention <dur> }` (e.g. `30d`). Prunes
  executions whose `completed_at` is older than the cutoff.
- **Per-job cap** — `keep_last <N>` in `defaults { }` or a `job { }` block.
  Keeps the newest `N` terminal executions per job and prunes the rest. Applies
  on top of the age sweep.

Both are **off by default** — an upgrade never silently deletes run history.
Deletions run in bounded batches, so the first sweep after enabling retention
on a large existing database drains the backlog over several ticks rather than
in one long-locking statement (this matters most for SQLite's whole-database
write lock). An invalid or zero `execution_retention` is ignored (pruning
stays disabled) and logged at boot. Changes to these knobs take effect on
server restart — a hot-reload parses them and then warns that they are pending
a restart (see [Reload](#reload-vs-restart) below). Once pruned, an execution
and its logs are gone; dashboards, `/metrics` aggregates, and the UI run
history reflect only the retained window.

Operator notes on a pruned run are kept; see [Operator
notes](#operator-notes).

With neither knob set, `croniq-server doctor` reports
`retention.unbounded_history` as an informational finding. It never turns the
exit code non-zero — keeping history forever is a legitimate choice — it only
makes sure the decision is visible.

#### Pruning caps growth; it does not shrink the file (issue #404)

Retention deletes rows. It does **not** return disk space to the filesystem:

- **SQLite** — deleted pages go on the freelist and are reused by later
  writes, so the database stops growing, but `croniq.db` stays at its
  high-water mark. Reclaiming that space needs an explicit `VACUUM`, which
  rewrites the whole database: budget roughly the current DB size in free
  space, and expect an exclusive lock for the duration (no writes, so no job
  state changes while it runs). Croniq never runs it for you, and no migration
  sets `PRAGMA auto_vacuum` — that pragma only takes effect on a database where
  it was set *before* the tables were created, so on an existing database it
  needs a full `VACUUM` anyway.
- **PostgreSQL** — autovacuum makes the space reusable within the table;
  returning it to the OS needs `VACUUM FULL`, with the same caveats.

This matters because enabling retention is usually a reaction to "the database
got bigger than I expected". Enabling it, restarting, and waiting for the sweep
leaves the file at exactly its previous size — which is expected, not a sign
that retention isn't working. To confirm it *is* working, watch the row counts
(or SQLite's `PRAGMA freelist_count` growing) rather than the file size.
