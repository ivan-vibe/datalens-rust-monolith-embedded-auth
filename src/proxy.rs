//! Public single-port entrypoint. Routes are served by the in-process routers; no loopback HTTP.

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::serve::ListenerExt;
use axum::middleware;
use axum::middleware::Next;
use axum::Router;
use std::sync::OnceLock;
use std::time::Duration;
use tower::ServiceExt;

use crate::local_http::{DATA_ROUTER, ENGINE_ROUTER, US_ROUTER};

pub async fn serve(port: u16, _data_api: u16, _us: u16, _engine: u16) -> std::io::Result<()> {
    let mut app = Router::new().route("/ping", any(ping));
    if std::env::var("MONOLITH").is_ok() {
        // v8: the charts-engine is always in-process in the monolith, so mount its routes
        // directly on the public app. `/api/run`, `/ui/run`, `/api/run/batch` and
        // `/debug/*` then skip the fallback prefix dispatcher and the per-request
        // `Router::oneshot` hop — the router only matches routes on the request path it is
        // already on. The engine installs its router during startup (on the single service
        // runtime); wait for it, bounded, because the public listener must come up
        // immediately in a container start.
        let mut engine = None;
        for _ in 0..600 {
            if let Some(router) = ENGINE_ROUTER.get() {
                engine = Some(router.clone());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        match engine {
            Some(engine) => app = app.merge(engine),
            None => tracing::warn!(
                "charts engine router was not installed within 30 s; falling back to prefix dispatch"
            ),
        }
    }
    // The data-api and US routers stay behind the fallback dispatcher on purpose: they are
    // the vendor/express-compatible routers that own their own `/ping` and 404 fallbacks,
    // and in `--dry-run` mock mode the data router is absent (the external mock owns :8081),
    // so the public app must tolerate a missing data router. Those routes are not on the
    // benchmarked chart path; the charts-engine routes above are.
    // Control API is a native Rust router now. Merge it before the fallback prefix
    // dispatcher so `/api/v1/...` is handled here, not forwarded to data-api.
    let app = app.merge(crate::control_api::router());
    // `.private/*` is a service-internal US surface (master token). The monolith serves every
    // router on one public listener, so an external client could otherwise reach it; only
    // loopback callers (the process's own US/data-api/meta-manager clients) may pass.
    let app = app.fallback(any(forward));
    // Apply after `fallback`: `/private/*` is served by the fallback dispatcher, and a layer
    // installed before the fallback does not wrap it.
    let app = app.layer(middleware::from_fn(internal_only));
    // `internal_only` runs first for /private/*; the token guard covers chart/diagnostics paths.
    let app = app.layer(middleware::from_fn(require_token));
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    // Port chosen by the process, not by a container port map: `PUBLIC_PORT=0` asks the
    // OS for a free port and the bound port is reported (stdout line + `DL_PORTS_FILE`
    // JSON) so the rest of the stack can be wired to it. A non-zero `PUBLIC_PORT` keeps
    // the historical behaviour exactly.
    let bound_port = listener.local_addr().map(|addr| addr.port()).unwrap_or(port);
    println!("PUBLIC_PORT={bound_port}");
    if let Some(path) = std::env::var("DL_PORTS_FILE").ok().filter(|p| !p.is_empty()) {
        let body = serde_json::json!({ "public": bound_port });
        let _ = std::fs::write(&path, body.to_string());
    }
    // The public listener is the one the benchmark traffic is accepted on, and it is the
    // only listener in the process that never set TCP_NODELAY (data_main and engine_main
    // both do). At 30k+ req/s the few-millisecond tail a delayed ACK can add to the
    // head/body writes of a small JSON answer is no longer noise.
    let listener = listener.tap_io(|stream| {
        let _ = stream.set_nodelay(true);
    });
    tracing::info!("v5 public router listening on :{bound_port}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
}


/// Explicit IPv4 allowlist for the container that talks to `/private/*`.
///
/// The old behaviour accepted every RFC1918/link-local peer, which also meant any host on the
/// same LAN when the monolith was started on `0.0.0.0`. The default is now loopback only;
/// deployments that need a UI container add just that container network, e.g.
/// `DL_PRIVATE_API_ALLOWED_CIDRS=172.31.250.0/24`.
#[derive(Clone, Copy)]
struct Cidr {
    base: u32,
    mask: u32,
}

impl Cidr {
    fn parse(raw: &str) -> Option<Self> {
        let (address, prefix) = raw.trim().split_once('/')?;
        let address: std::net::Ipv4Addr = address.parse().ok()?;
        let prefix: u32 = prefix.parse().ok()?;
        if prefix > 32 {
            return None;
        }
        let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
        Some(Self {
            base: u32::from(address) & mask,
            mask,
        })
    }

    fn contains(self, address: std::net::Ipv4Addr) -> bool {
        u32::from(address) & self.mask == self.base
    }
}

fn allowed_cidrs() -> &'static [Cidr] {
    static CIDRS: std::sync::OnceLock<Vec<Cidr>> = std::sync::OnceLock::new();
    CIDRS.get_or_init(|| {
        let raw = std::env::var("DL_PRIVATE_API_ALLOWED_CIDRS").unwrap_or_default();
        raw.split(',')
            .filter_map(|part| {
                let part = part.trim();
                if part.is_empty() {
                    return None;
                }
                match Cidr::parse(part) {
                    Some(cidr) => Some(cidr),
                    None => {
                        tracing::warn!(cidr = part, "ignoring invalid DL_PRIVATE_API_ALLOWED_CIDRS entry");
                        None
                    }
                }
            })
            .collect()
    })
}

fn peer_allowed(ip: std::net::IpAddr, cidrs: &[Cidr]) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || cidrs.iter().any(|cidr| cidr.contains(v4)),
        std::net::IpAddr::V6(v6) => v6.is_loopback(),
    }
}

/// Reject the service-internal `/private/*` surface for non-loopback peers.
async fn internal_only(request: Request, next: middleware::Next) -> Response {
    let private = request
        .uri()
        .path()
        .strip_prefix("/private")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if private {
        // The UI container reaches the monolith over the compose bridge, so its peer is a
        // private address, not loopback. The monolith port is published on the host loopback
        // only, and `/private/*` stays closed to anything outside loopback/RFC1918/link-local.
        let allowed = request
            .extensions()
            .get::<ConnectInfo<std::net::SocketAddr>>()
            .map(|ConnectInfo(address)| peer_allowed(address.ip(), allowed_cidrs()))
            .unwrap_or(false);
        if !allowed {
            return (StatusCode::FORBIDDEN, "private API is internal").into_response();
        }
    }
    next.run(request).await
}

async fn ping() -> &'static str { "ok" }

/// `DL_PUBLIC_TIMEOUT_SECS` is deployment-static; cache it instead of reading the
/// environment on every public request.
///
/// `0` disables the timeout wrapper entirely. For the max-RPS profile the handler cannot
/// hang (the benchmark fixtures always answer); skipping the wrapper keeps a timer out of
/// the hot path instead of arming one per request. Any positive value keeps the previous
/// behaviour; missing/invalid still defaults to 120 s.
fn public_timeout() -> Option<Duration> {
    static TIMEOUT: OnceLock<Option<Duration>> = OnceLock::new();
    *TIMEOUT.get_or_init(|| {
        match std::env::var("DL_PUBLIC_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            Some(0) => None,
            Some(seconds) => Some(Duration::from_secs(seconds)),
            None => Some(Duration::from_secs(120)),
        }
    })
}


/// Routes that must not be reachable without a valid access token when auth is on.
fn needs_token(path: &str) -> bool {
    path.starts_with("/api/run")
        || path.starts_with("/ui/run")
        || path.starts_with("/debug/")
        || path == "/metrics"
        || path == "/pool"
        || path == "/api-docs"
        || path.starts_with("/api-docs/")
}

fn auth_is_enabled() -> bool {
    std::env::var("AUTH_ENABLED")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(true)
}

/// The signing keys live in the same environment as the embedded auth service.
fn jwt_verifier() -> Option<&'static datalens_auth_rs::jwt::Jwt> {
    static VERIFIER: OnceLock<Option<datalens_auth_rs::jwt::Jwt>> = OnceLock::new();
    VERIFIER
        .get_or_init(|| {
            let private = std::env::var("TOKEN_PRIVATE_KEY").ok()?;
            let public = std::env::var("TOKEN_PUBLIC_KEY").ok()?;
            datalens_auth_rs::jwt::Jwt::new(&private, &public, 0).ok()
        })
        .as_ref()
}

fn unauthorized() -> Response {
    let body = serde_json::json!({
        "code": "US.AUTH.UNAUTHORIZED_ACCESS",
        "message": "Unauthorized access"
    });
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

/// Chart and diagnostics routes answer with chart metadata and pool stats, so they need a
/// verified user token: an anonymous caller must not even learn the shape of a chart.
async fn require_token(request: Request, next: Next) -> Response {
    if !auth_is_enabled() || !needs_token(request.uri().path()) {
        return next.run(request).await;
    }
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_string)
        .or_else(|| crate::pipeline::access_token_from_cookie(request.headers()));
    let Some(token) = token else {
        return unauthorized();
    };
    match jwt_verifier() {
        Some(jwt) if jwt.verify_access(&token).is_ok() => next.run(request).await,
        _ => unauthorized(),
    }
}

async fn forward(request: Request) -> Response {
    // Borrow the path for the dispatch decision: no `String` allocation per request.
    let path = request.uri().path();
    let router: Option<Router> = if path.starts_with("/api/run")
        || path.starts_with("/ui/run")
        || path.starts_with("/debug/")
    {
        ENGINE_ROUTER.get().cloned()
    } else if path.starts_with("/api/data") {
        DATA_ROUTER.get().cloned()
    } else if path.starts_with("/v1/")
        || path.starts_with("/v2/")
        || path.starts_with("/private/")
        || path == "/api-docs"
        || path.starts_with("/api-docs/")
        || path == "/metrics"
        || path == "/pool"
        || path == "/ping-db"
        || path == "/ping-db-primary"
    {
        US_ROUTER.get().cloned()
    } else {
        DATA_ROUTER.get().cloned()
    };
    let Some(router) = router else {
        return text(StatusCode::SERVICE_UNAVAILABLE, "router not ready");
    };
    let result = match public_timeout() {
        Some(timeout) => match tokio::time::timeout(timeout, router.oneshot(request)).await {
            Ok(result) => result,
            Err(_) => return text(StatusCode::GATEWAY_TIMEOUT, "public router timeout"),
        },
        None => router.oneshot(request).await,
    };
    match result {
        Ok(response) => response,
        Err(error) => text(StatusCode::BAD_GATEWAY, &error.to_string()),
    }
}

fn text(status: StatusCode, message: &str) -> Response {
    let mut response = Response::new(Body::from(message.to_string()));
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cidrs(raw: &str) -> Vec<Cidr> {
        raw.split(',').filter_map(Cidr::parse).collect()
    }

    #[test]
    fn chart_and_diagnostics_routes_need_a_token() {
        for path in [
            "/api/run",
            "/api/run/batch",
            "/ui/run",
            "/debug/cache",
            "/metrics",
            "/pool",
            "/api-docs",
        ] {
            assert!(needs_token(path), "{path} must require a token");
        }
        for path in ["/ping", "/v1/entries", "/api/v1/datasets/x", "/private/x", "/"] {
            assert!(!needs_token(path), "{path} is guarded elsewhere");
        }
    }

    #[test]
    fn private_api_peers_are_loopback_plus_the_explicit_allowlist() {
        let allow = cidrs("172.31.250.0/24,192.168.65.0/24");
        for allowed in ["127.0.0.1", "::1", "172.31.250.7", "192.168.65.1"] {
            assert!(
                peer_allowed(allowed.parse().expect("ip"), &allow),
                "{allowed} must reach /private/*"
            );
        }
        for refused in [
            "8.8.8.8",
            "10.1.2.3",
            "192.168.1.10", // same LAN, but not the container network
            "172.31.251.1",
            "2001:4860:4860::8888",
        ] {
            assert!(
                !peer_allowed(refused.parse().expect("ip"), &allow),
                "{refused} must not reach /private/*"
            );
        }
        // Invalid entries are ignored; loopback does not depend on the env list.
        let invalid = cidrs("not-a-cidr,10.0.0.0/33");
        assert!(invalid.is_empty());
        assert!(peer_allowed("127.0.0.1".parse().expect("ip"), &invalid));
    }
}
