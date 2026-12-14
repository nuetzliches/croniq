//! TLS for the PostgreSQL backend (issue #431).
//!
//! `PgStore::connect` used to hand `NoTls` to the driver unconditionally.
//! Against a local or unix-socket database that is fine; against a remote one
//! the connection password and every row the auth tables return — password
//! hashes, TOTP secrets, API-key hashes — crossed the network in cleartext.
//!
//! The connector is rustls-based, deliberately: OpenSSL would put a C toolchain
//! and a system library into a tree that has neither, and `tokio-postgres-rustls`
//! is MIT/Apache-2.0 like everything else here.
//!
//! # Modes
//!
//! Resolution order, highest first:
//!
//! 1. `sslmode=` in the connection string (libpq spelling, so existing
//!    connection strings keep working).
//! 2. `CRONIQ_PG_SSLMODE`.
//! 3. The default: `require` when every host is remote, `prefer` when the
//!    connection is loopback or a unix socket.
//!
//! | Mode      | Behaviour                                                    |
//! |-----------|--------------------------------------------------------------|
//! | `disable` | No TLS. Only sane for a unix socket or a trusted local host.  |
//! | `prefer`  | TLS when the server offers it, cleartext when it does not.    |
//! | `require` | TLS or no connection at all.                                  |
//!
//! # Certificate verification
//!
//! Whenever TLS is used the server certificate is verified — there is no
//! "encrypt but do not check who you are talking to" mode, because that stops
//! exactly zero of the attacks this change is about. This is stricter than
//! libpq, where `sslmode=require` skips verification and only `verify-full`
//! checks the chain; a Croniq `require` behaves like libpq's `verify-full`.
//!
//! Roots come from the platform trust store plus the Mozilla bundle. A private
//! CA (an internal PKI, or Amazon RDS's `rds-ca-…` bundle) is added by pointing
//! `CRONIQ_PG_ROOT_CERT` at a PEM file.

use std::sync::Arc;

use crate::traits::StoreError;

/// Env var naming the effective SSL mode when the connection string does not.
pub const SSLMODE_ENV: &str = "CRONIQ_PG_SSLMODE";

/// Env var pointing at an additional PEM bundle of trusted CA certificates.
pub const ROOT_CERT_ENV: &str = "CRONIQ_PG_ROOT_CERT";

/// The three modes Croniq supports, mirroring the libpq names that overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SslMode {
    Disable,
    Prefer,
    Require,
}

impl SslMode {
    fn parse(raw: &str) -> Result<Self, StoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "disable" => Ok(SslMode::Disable),
            "prefer" | "allow" => Ok(SslMode::Prefer),
            // libpq's verify-ca / verify-full both mean "TLS, and check the
            // certificate", which is what `Require` already does here.
            "require" | "verify-ca" | "verify-full" => Ok(SslMode::Require),
            other => Err(StoreError::Database(format!(
                "unknown sslmode {other:?}: expected disable, prefer or require"
            ))),
        }
    }
}

/// Whether `spec` names an sslmode itself. `postgres::Config::get_ssl_mode`
/// cannot answer this — it returns the driver default when the setting is
/// absent, which is indistinguishable from an explicit `sslmode=prefer`.
///
/// Only an actual `sslmode` *parameter* counts: a key in the query string of
/// a URL, or a key in a key=value string. A substring match also fired on a
/// password, user or database name that merely contained "sslmode", which
/// silently replaced the remote default `Require` and `CRONIQ_PG_SSLMODE` with
/// the driver's `Prefer` — a cleartext fallback (review 2026-10-24, S-7).
fn spec_sets_sslmode(spec: &str) -> bool {
    let spec = spec.trim();
    let is_url = ["postgres://", "postgresql://"]
        .iter()
        .any(|p| spec.len() >= p.len() && spec[..p.len()].eq_ignore_ascii_case(p));
    if is_url {
        // The query starts at the first `?` after the userinfo, which ends at
        // the last `@` (a literal `@` in a password must be percent-encoded,
        // but be lenient about it).
        let after_userinfo = spec.rfind('@').map_or(spec, |i| &spec[i + 1..]);
        let Some((_, query)) = after_userinfo.split_once('?') else {
            return false;
        };
        let query = query.split('#').next().unwrap_or("");
        return query.split('&').any(|pair| {
            pair.split('=')
                .next()
                .unwrap_or("")
                .eq_ignore_ascii_case("sslmode")
        });
    }
    keyword_value_keys(spec)
        .iter()
        .any(|k| k.eq_ignore_ascii_case("sslmode"))
}

/// The keys of a libpq key=value connection string, skipping values —
/// including single-quoted ones that contain spaces or `=`.
fn keyword_value_keys(spec: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut chars = spec.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut key = String::new();
        while let Some(c) = chars.next_if(|c| *c != '=' && !c.is_whitespace()) {
            key.push(c);
        }
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.next_if_eq(&'=').is_none() {
            // Not key=value; the driver will reject the string anyway.
            break;
        }
        keys.push(key);
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if chars.next_if_eq(&'\'').is_some() {
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '\'' => break,
                    _ => {}
                }
            }
        } else {
            while chars.next_if(|c| !c.is_whitespace()).is_some() {}
        }
    }
    keys
}

/// True when every host in the connection is loopback or a unix socket, i.e.
/// when traffic never leaves the machine.
pub fn is_local_connection(config: &postgres::Config) -> bool {
    let hosts = config.get_hosts();
    if hosts.is_empty() {
        // No host at all means libpq's default, which is a local socket.
        return true;
    }
    hosts.iter().all(|h| match h {
        // `Host::Unix` only exists on unix targets — a socket path never
        // leaves the machine, so it is always local.
        #[cfg(unix)]
        postgres::config::Host::Unix(_) => true,
        postgres::config::Host::Tcp(name) => {
            let name = name.trim_start_matches('[').trim_end_matches(']');
            name.eq_ignore_ascii_case("localhost")
                || name
                    .parse::<std::net::IpAddr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
        }
    })
}

/// Resolve the effective mode for this connection. See the module docs for the
/// precedence rules.
pub fn resolve_ssl_mode(spec: &str, config: &postgres::Config) -> Result<SslMode, StoreError> {
    if spec_sets_sslmode(spec) {
        return Ok(match config.get_ssl_mode() {
            postgres::config::SslMode::Disable => SslMode::Disable,
            postgres::config::SslMode::Require => SslMode::Require,
            // `Prefer` and any future variant fall here. Preferring is the
            // driver's own default, so this is also the safe landing spot.
            _ => SslMode::Prefer,
        });
    }
    if let Ok(raw) = std::env::var(SSLMODE_ENV)
        && !raw.trim().is_empty()
    {
        return SslMode::parse(&raw);
    }
    // Nothing configured. A remote database gets TLS demanded, because the
    // whole point of #431 is that cleartext across a network is not a default
    // anyone chose. A loopback or unix-socket connection only prefers it, so
    // the common "Postgres on the same host with TLS switched off" setup keeps
    // working untouched.
    Ok(if is_local_connection(config) {
        SslMode::Prefer
    } else {
        SslMode::Require
    })
}

/// Build the rustls connector, trusting the platform store, the Mozilla
/// bundle, and anything in [`ROOT_CERT_ENV`].
pub fn make_connector() -> Result<tokio_postgres_rustls::MakeRustlsConnect, StoreError> {
    let mut roots = rustls::RootCertStore::empty();

    // Platform trust store first: an internal PKI is normally installed there,
    // so the common corporate case needs no extra configuration.
    match rustls_native_certs::load_native_certs() {
        result if result.certs.is_empty() && !result.errors.is_empty() => {
            return Err(StoreError::Database(format!(
                "could not read the platform certificate store for the Postgres TLS \
                 connection: {:?}. Point {ROOT_CERT_ENV} at a PEM bundle, or set \
                 {SSLMODE_ENV}=disable if this database is genuinely local.",
                result.errors
            )));
        }
        result => {
            for cert in result.certs {
                // A malformed certificate in the OS store is the OS store's
                // problem; skip it rather than refusing to start.
                let _ = roots.add(cert);
            }
        }
    }

    // Public CAs, for managed databases that present a publicly-issued cert.
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    if let Ok(path) = std::env::var(ROOT_CERT_ENV)
        && !path.trim().is_empty()
    {
        let added = load_pem_roots(path.trim(), &mut roots)?;
        tracing_note(format!(
            "loaded {added} additional CA certificate(s) from {path} for the Postgres TLS connection"
        ));
    }

    // rustls 0.23.48 deprecates the ring provider because ring has no
    // post-quantum key exchange. The only provider that has one is aws-lc-rs,
    // which brings a C/CMake toolchain into the tree (see the `postgres`
    // feature in Cargo.toml). Classical key exchange to the database is still
    // fine; revisit when ring or a pure-Rust provider ships ML-KEM.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| StoreError::Database(format!("rustls protocol setup failed: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();

    Ok(tokio_postgres_rustls::MakeRustlsConnect::new(config))
}

/// Add every certificate in the PEM file at `path` to `roots`, returning how
/// many were added. An unreadable or empty file is an error: the operator
/// asked for these roots, so silently continuing without them would mean
/// failing the handshake later with a far more confusing message.
fn load_pem_roots(path: &str, roots: &mut rustls::RootCertStore) -> Result<usize, StoreError> {
    use rustls_pki_types::pem::PemObject;

    let certs: Vec<_> = rustls_pki_types::CertificateDer::pem_file_iter(path)
        .map_err(|e| {
            StoreError::Database(format!("could not read {ROOT_CERT_ENV} file {path}: {e}"))
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            StoreError::Database(format!("could not parse {ROOT_CERT_ENV} file {path}: {e}"))
        })?;

    if certs.is_empty() {
        return Err(StoreError::Database(format!(
            "{ROOT_CERT_ENV} file {path} contains no certificates"
        )));
    }
    let n = certs.len();
    for cert in certs {
        roots
            .add(cert)
            .map_err(|e| StoreError::Database(format!("invalid certificate in {path}: {e}")))?;
    }
    Ok(n)
}

/// croniq-store has no tracing dependency, and adding one for a single startup
/// line is not worth it. Connection setup happens once, on stderr, before the
/// subscriber matters.
fn tracing_note(msg: String) {
    eprintln!("croniq-store: {msg}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(spec: &str) -> postgres::Config {
        spec.parse().expect("valid connection string")
    }

    #[test]
    fn remote_connections_require_tls_by_default() {
        // The regression this closes: a remote database used to be reached
        // over cleartext with no opt-in and no warning.
        let spec = "postgres://croniq:pw@db.internal:5432/croniq";
        assert_eq!(
            resolve_ssl_mode(spec, &cfg(spec)).unwrap(),
            SslMode::Require
        );
    }

    #[test]
    fn local_connections_only_prefer_tls() {
        // Postgres on the same host with TLS switched off is the single most
        // common development setup; demanding TLS there would break it for no
        // security gain.
        for spec in [
            "postgres://croniq@localhost:5432/croniq",
            "postgres://croniq@127.0.0.1:5432/croniq",
            // A socket path only parses as `Host::Unix` on unix; on Windows
            // the driver reads it as a TCP hostname, and treating an arbitrary
            // name as local would be wrong.
            #[cfg(unix)]
            "host=/var/run/postgresql user=croniq dbname=croniq",
        ] {
            assert_eq!(
                resolve_ssl_mode(spec, &cfg(spec)).unwrap(),
                SslMode::Prefer,
                "{spec} should only prefer TLS"
            );
        }
    }

    #[test]
    fn connection_string_sslmode_wins() {
        let spec = "postgres://croniq@db.internal/croniq?sslmode=disable";
        assert_eq!(
            resolve_ssl_mode(spec, &cfg(spec)).unwrap(),
            SslMode::Disable
        );

        let spec = "host=localhost user=croniq dbname=croniq sslmode=require";
        assert_eq!(
            resolve_ssl_mode(spec, &cfg(spec)).unwrap(),
            SslMode::Require
        );
    }

    /// Review 2026-10-24, S-7: "sslmode" inside a password, user or database
    /// name is not a setting, and must not switch a remote connection from
    /// `Require` to the driver's `Prefer`.
    #[test]
    fn sslmode_in_a_value_is_not_a_setting() {
        for spec in [
            "postgres://croniq:x-sslmode-y@db.internal/croniq",
            "postgres://sslmode:pw@db.internal/sslmode",
            "postgres://croniq:pw@db.internal/croniq?application_name=sslmode",
            "host=db.internal user=croniq password='a sslmode=disable b' dbname=croniq",
            "host=db.internal user=sslmode dbname=croniq",
        ] {
            assert!(!spec_sets_sslmode(spec), "{spec}");
            assert_eq!(
                resolve_ssl_mode(spec, &cfg(spec)).unwrap(),
                SslMode::Require,
                "{spec} is remote and sets no sslmode"
            );
        }
        for spec in [
            "postgres://croniq:pw@db.internal/croniq?sslmode=prefer",
            "postgresql://croniq:pw@db.internal/croniq?connect_timeout=5&SSLMODE=disable",
            "host=db.internal sslmode = prefer",
            "sslmode=require host=db.internal",
        ] {
            assert!(spec_sets_sslmode(spec), "{spec}");
        }
    }

    #[test]
    fn is_local_connection_classifies_hosts() {
        assert!(is_local_connection(&cfg("host=localhost user=u")));
        assert!(is_local_connection(&cfg("host=::1 user=u")));
        assert!(!is_local_connection(&cfg("host=10.0.0.5 user=u")));
        assert!(!is_local_connection(&cfg("host=db.example.com user=u")));
        // Mixed: one remote host is enough to treat the connection as remote.
        assert!(!is_local_connection(&cfg(
            "host=localhost,db.example.com user=u"
        )));
    }

    #[test]
    fn mode_parsing_maps_libpq_names() {
        assert_eq!(SslMode::parse("DISABLE").unwrap(), SslMode::Disable);
        assert_eq!(SslMode::parse(" prefer ").unwrap(), SslMode::Prefer);
        // Croniq always verifies, so the verify-* spellings are just `require`.
        assert_eq!(SslMode::parse("verify-full").unwrap(), SslMode::Require);
        assert!(SslMode::parse("maybe").is_err());
    }

    #[test]
    fn connector_builds_against_the_platform_trust_store() {
        // Catches a broken rustls provider/root-store wiring without needing a
        // live database — the part of the TLS path that is testable offline.
        make_connector().expect("connector builds");
    }
}
