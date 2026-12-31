//! Smart router that detects client type and serves the
//! appropriate rendering backend.

mod caching;
mod command;
pub(crate) mod cors;
mod csrf;
pub(crate) mod handlers;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use tpt_appfront_core::UITree;

use crate::pwa::PwaConfig;
use crate::rate_limit::KeyedRateLimiter;

/// An optional auth predicate over incoming request headers, used to gate
/// protected routes. `Send + Sync` so it can live behind the shared
/// `SmartRouter<Msg>` across the connection tasks.
type AuthHook = dyn Fn(&http::HeaderMap) -> bool + Send + Sync;

// Re-export the public command/CORS types so the crate's documented API and
// the inline `mod tests` (which `use super::*`) resolve them unchanged.
pub use command::{Command, CommandHandler, CommandResponse, RateLimitConfig};
pub use cors::CorsPolicy;

/// Configuration for the smart router.
pub struct SmartRouter<Msg> {
    /// The application's UITree, used for SSR / AI-Schema rendering.
    pub ui: UITree<Msg>,
    /// Page title for HTML / OpenGraph.
    pub title: String,
    /// Page description for HTML / OpenGraph.
    pub description: String,
    /// Directory holding static assets (WASM, JS, CSS, etc.).
    pub static_dir: PathBuf,
    /// The WASM shell HTML template. `{title}`, `{description}`, and
    /// `{wasm_path}` are replaced at serve time.
    pub wasm_shell_template: String,
    /// Path (relative to the server root) of the `wasm-bindgen` JS glue
    /// module (for example `/app.js`). The shell imports this module and
    /// calls its default `init()`, which fetches the `.wasm` file that sits
    /// next to it. Pointing this at the `.wasm` file itself does not work:
    /// browsers cannot import a `.wasm` as a module.
    pub wasm_path: String,
    /// When `true`, human browsers receive a hydration-ready page: SSR HTML
    /// with `data-appfront-id` attributes, a serialised `HydrationPayload`,
    /// and the WASM script. The client then calls `hydrate` instead of
    /// `mount`.
    pub enable_hydration: bool,
    /// Named signal values carried in the hydration payload so that
    /// `Signal::hydrated("name", default)` on the client can restore
    /// the server-side state.
    pub signals: HashMap<String, serde_json::Value>,
    /// App-supplied handler for `POST /command`. `None` means the route
    /// responds `501 Not Implemented` — the endpoint exists but is inert
    /// until the app wires up a handler.
    pub command_handler: Option<std::sync::Arc<CommandHandler>>,
    /// The `POST /command` allowlist. `None` (the default) denies every action
    /// with `403 Forbidden`; set it with [`SmartRouterBuilder::allowed_actions`].
    /// A listed action that is not in the list is also rejected with `403`.
    pub allowed_actions: Option<Vec<String>>,
    /// Rate limit applied to `POST /command`. Always on; defaults to
    /// [`RateLimitConfig::default`] if not overridden via
    /// [`SmartRouterBuilder::rate_limit`].
    pub rate_limit: RateLimitConfig,
    /// When `Some`, the app is served as a PWA: the router serves
    /// `/service-worker.js` + `/manifest.webmanifest` and injects the
    /// manifest `<link>` + service-worker registration `<script>` into the
    /// HTML shells. Off by default.
    pub pwa: Option<PwaConfig>,
    /// Cross-origin policy for the read routes. Defaults to
    /// [`CorsPolicy::Permissive`] (unchanged from prior behavior); override
    /// via [`SmartRouterBuilder::cors`] to restrict to an origin allowlist.
    pub cors: CorsPolicy,
    /// Double-submit-cookie CSRF protection for `POST /command`. On by
    /// default; only enforced against requests that already carry the
    /// router's own CSRF cookie (set on document responses), so direct API/
    /// agent callers that never loaded a page here are unaffected. See
    /// `csrf` module docs.
    pub csrf: bool,
    /// Rate limit applied to the read routes (`/`, `/ai-schema.json`,
    /// `/opengraph`). Defaults to a much more generous
    /// [`RateLimitConfig`] than `POST /command` since these are
    /// unauthenticated GETs meant to be crawled/fetched freely, but
    /// unthrottled reads were an open gap.
    pub read_rate_limit: RateLimitConfig,
    /// Optional gate invoked before `command_handler` runs; return `false`
    /// to reject the request with `401 Unauthorized`. Lets an app plug in
    /// its own session/token check without the router prescribing one.
    pub auth_hook: Option<std::sync::Arc<AuthHook>>,
    /// Extra User-Agent substrings (in addition to `AI_AGENTS`)
    /// that should be detected as AI agents. Set via
    /// [`SmartRouterBuilder::extra_ai_agents`].
    pub extra_ai_agents: Vec<String>,
    /// When `true`, per-IP rate limiting uses `X-Forwarded-For` /
    /// `X-Real-Ip` (the first `X-Forwarded-For` hop, then `X-Real-Ip`) instead
    /// of the raw peer socket IP. Set this only when those headers are
    /// guaranteed to come from a trusted reverse proxy — see
    /// [`SmartRouterBuilder::trust_forwarded_for`].
    pub trust_forwarded_for: bool,
    /// Rendered-content cache for the deterministic read routes; populated
    /// lazily on first request. See [`caching`] module docs.
    html_cache: std::sync::OnceLock<(String, String)>,
    ai_schema_cache: std::sync::OnceLock<(serde_json::Value, String)>,
    opengraph_cache: std::sync::OnceLock<(String, String)>,
}

/// Builder-pattern helper for constructing a [`SmartRouter`] with sensible
/// defaults.
pub struct SmartRouterBuilder<Msg> {
    ui: UITree<Msg>,
    title: String,
    description: String,
    static_dir: PathBuf,
    wasm_path: String,
    enable_hydration: bool,
    signals: HashMap<String, serde_json::Value>,
    command_handler: Option<std::sync::Arc<CommandHandler>>,
    allowed_actions: Option<Vec<String>>,
    csrf: bool,
    read_rate_limit: RateLimitConfig,
    auth_hook: Option<std::sync::Arc<AuthHook>>,
    rate_limit: RateLimitConfig,
    pwa: Option<PwaConfig>,
    cors: CorsPolicy,
    /// Extra User-Agent substrings treated as AI agents (see
    /// [`SmartRouter::extra_ai_agents`]).
    extra_ai_agents: Vec<String>,
    /// Whether rate limiting trusts forwarded headers (see
    /// [`SmartRouter::trust_forwarded_for`]).
    trust_forwarded_for: bool,
}

impl<Msg> SmartRouterBuilder<Msg> {
    pub fn new(ui: UITree<Msg>) -> Self {
        SmartRouterBuilder {
            ui,
            title: String::new(),
            description: String::new(),
            static_dir: PathBuf::from("dist"),
            wasm_path: "/app.js".to_string(),
            enable_hydration: false,
            signals: HashMap::new(),
            command_handler: None,
            allowed_actions: None,
            csrf: true,
            read_rate_limit: RateLimitConfig {
                per_second: 50,
                burst: 100,
            },
            auth_hook: None,
            rate_limit: RateLimitConfig::default(),
            pwa: None,
            cors: CorsPolicy::default(),
            extra_ai_agents: Vec::new(),
            trust_forwarded_for: false,
        }
    }

    /// Toggles double-submit-cookie CSRF protection on `POST /command` (on
    /// by default). See `csrf` module docs for the threat model.
    pub fn csrf(mut self, enabled: bool) -> Self {
        self.csrf = enabled;
        self
    }

    /// Overrides the default rate limit applied to the read routes (`/`,
    /// `/ai-schema.json`, `/opengraph`).
    pub fn read_rate_limit(mut self, rate_limit: RateLimitConfig) -> Self {
        self.read_rate_limit = rate_limit;
        self
    }

    /// Installs a gate invoked before `command_handler` runs; return `false`
    /// to reject the request with `401 Unauthorized`. Use this to plug in an
    /// app-specific session/token check.
    pub fn auth_hook(
        mut self,
        hook: impl Fn(&http::HeaderMap) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.auth_hook = Some(std::sync::Arc::new(hook));
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn static_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.static_dir = dir.into();
        self
    }

    pub fn wasm_path(mut self, path: impl Into<String>) -> Self {
        self.wasm_path = path.into();
        self
    }

    pub fn enable_hydration(mut self, enabled: bool) -> Self {
        self.enable_hydration = enabled;
        self
    }

    pub fn signals(mut self, signals: HashMap<String, serde_json::Value>) -> Self {
        self.signals = signals;
        self
    }

    /// Wire up `POST /command` to execute inbound agent commands. Typically
    /// the closure calls [`tpt_appfront_core::trigger_event`]/
    /// [`tpt_appfront_core::navigate_to`] against the app's own state.
    pub fn on_command(
        mut self,
        handler: impl Fn(Command) -> CommandResponse + Send + Sync + 'static,
    ) -> Self {
        self.command_handler = Some(std::sync::Arc::new(handler));
        self
    }

    /// Permit only these `action` names on `POST /command`. Any other action is
    /// rejected with `403` before `command_handler` runs. If this is never
    /// called, every action is rejected (default deny).
    pub fn allowed_actions(mut self, actions: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.allowed_actions = Some(actions.into_iter().map(Into::into).collect());
        self
    }

    /// Override the default rate limit ([`RateLimitConfig::default`]) applied
    /// to `POST /command`.
    pub fn rate_limit(mut self, rate_limit: RateLimitConfig) -> Self {
        self.rate_limit = rate_limit;
        self
    }

    /// Turn the app into an installable, offline-capable PWA. Serves
    /// `/service-worker.js` + `/manifest.webmanifest` and injects the
    /// manifest `<link>` + registration `<script>` into the HTML shells.
    pub fn pwa(mut self, config: PwaConfig) -> Self {
        self.pwa = Some(config);
        self
    }

    /// Override the default [`CorsPolicy::Permissive`] applied to the read
    /// routes. Use [`CorsPolicy::Origins`] to restrict cross-origin reads to
    /// a specific allowlist.
    pub fn cors(mut self, policy: CorsPolicy) -> Self {
        self.cors = policy;
        self
    }

    /// Extends the AI-agent User-Agent detection with custom substrings, on
    /// top of the hardcoded `AI_AGENTS` list. Useful for
    /// internal/branded agents whose UA isn't a known public crawler.
    pub fn extra_ai_agents(mut self, agents: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.extra_ai_agents = agents.into_iter().map(Into::into).collect();
        self
    }

    /// Controls whether per-IP rate limiting trusts `X-Forwarded-For` /
    /// `X-Real-Ip` (the first `X-Forwarded-For` hop, then `X-Real-Ip`) instead
    /// of the raw peer socket IP. Only enable behind a trusted reverse proxy
    /// (nginx/Cloudflare), or the client can spoof its rate-limit key. Off by
    /// default, which keys on the peer socket address.
    pub fn trust_forwarded_for(mut self, trust: bool) -> Self {
        self.trust_forwarded_for = trust;
        self
    }

    pub fn build(self) -> SmartRouter<Msg> {
        let wasm_shell_template = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{TITLE}</title>
<meta property="og:title" content="{TITLE}">
<meta property="og:description" content="{DESC}">
<meta property="og:type" content="website">
</head>
<body>
<div id="appfront-root"></div>
<script type="module">
import init from '{WASM}';
init().catch(e => console.error('appfront init failed', e));
</script>
</body>
</html>
"#
        .to_string();

        SmartRouter {
            ui: self.ui,
            title: self.title,
            description: self.description,
            static_dir: self.static_dir,
            wasm_shell_template,
            wasm_path: self.wasm_path,
            enable_hydration: self.enable_hydration,
            signals: self.signals,
            command_handler: self.command_handler,
            allowed_actions: self.allowed_actions,
            csrf: self.csrf,
            read_rate_limit: self.read_rate_limit,
            auth_hook: self.auth_hook,
            rate_limit: self.rate_limit,
            pwa: self.pwa,
            cors: self.cors,
            extra_ai_agents: self.extra_ai_agents,
            trust_forwarded_for: self.trust_forwarded_for,
            html_cache: std::sync::OnceLock::new(),
            ai_schema_cache: std::sync::OnceLock::new(),
            opengraph_cache: std::sync::OnceLock::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// Starts the server. Runs until the listener fails.
///
/// Returns the bind error (e.g. address in use) or the first fatal serve
/// error instead of panicking, so callers can report it and exit cleanly.
///
/// Serves the router on `addr` until the process exits or the listener fails.
///
/// The peer address of every connection is passed to the rate limiter, so
/// `POST /command` is limited per client IP. Behind a reverse proxy, set
/// [`SmartRouterBuilder::trust_forwarded_for`] only when the proxy sets the
/// forwarded headers itself.
pub async fn serve<Msg>(router: SmartRouter<Msg>, addr: SocketAddr) -> std::io::Result<()>
where
    Msg: Clone + Send + Sync + serde::Serialize + 'static,
{
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_listener(router, listener).await
}

/// Serves the router on an already-bound listener. Use this when you need the
/// bound address (for example, port `0` in tests) or your own listener setup.
pub async fn serve_listener<Msg>(
    router: SmartRouter<Msg>,
    listener: tokio::net::TcpListener,
) -> std::io::Result<()>
where
    Msg: Clone + Send + Sync + serde::Serialize + 'static,
{
    use std::convert::Infallible;

    use http::Request;
    use hyper::body::Incoming;
    use hyper::service::service_fn;

    let app = build_router(router);
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                // Usually transient (for example, out of file descriptors). Back off
                // briefly and keep serving, so one bad accept does not stop the server.
                tracing::warn!(error = %e, "accept failed; retrying");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
        };
        let app = app.clone();
        tokio::spawn(async move {
            let service = service_fn(move |mut req: Request<Incoming>| {
                req.extensions_mut().insert(peer);
                let app = app.clone();
                async move { Ok::<_, Infallible>(app.handle(req).await) }
            });
            if let Err(e) = http1_connection(stream, service, HEADER_READ_TIMEOUT).await {
                tracing::debug!(error = %e, "connection ended with an error");
            }
        });
    }
}

/// How long a client may take to send a request's headers. A connection that trickles its
/// headers, or sends none, is closed after this, so idle sockets cannot pile up.
const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Serves one HTTP/1 connection with a header-read timeout. hyper needs a timer for that timeout,
/// so one is always supplied.
async fn http1_connection<Svc, ResBody>(
    stream: tokio::net::TcpStream,
    service: Svc,
    header_timeout: std::time::Duration,
) -> hyper::Result<()>
where
    Svc: hyper::service::Service<
            http::Request<hyper::body::Incoming>,
            Response = http::Response<ResBody>,
            Error = std::convert::Infallible,
        > + Send
        + 'static,
    Svc::Future: Send + 'static,
    ResBody: hyper::body::Body + Send + 'static,
    ResBody::Data: Send,
    ResBody::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    use hyper_util::rt::{TokioIo, TokioTimer};
    hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .serve_connection(TokioIo::new(stream), service)
        .await
}

/// Builds the request handler without starting a listener. Useful for tests and
/// for mounting the router inside your own server. Drive it with
/// [`crate::app::Router::handle`], passing the peer address as a `SocketAddr` request extension.
pub fn build_router<Msg>(router: SmartRouter<Msg>) -> crate::app::Router<Msg>
where
    Msg: Clone + Send + Sync + serde::Serialize + 'static,
{
    let command_rate = router.rate_limit;
    let read_rate = router.read_rate_limit;
    let trust_forwarded_for = router.trust_forwarded_for;
    let state = std::sync::Arc::new(router);

    // Per-client-IP buckets rather than one shared bucket for the whole route,
    // so a single misbehaving/compromised client is throttled without
    // affecting other clients. Behind a reverse proxy the peer IP is the
    // proxy's IP, so `trust_forwarded_for` switches the key to the forwarded
    // client address. Only safe if those headers come from a trusted proxy.
    crate::app::Router {
        state,
        read_limiter: std::sync::Arc::new(KeyedRateLimiter::new(read_rate, trust_forwarded_for)),
        command_limiter: std::sync::Arc::new(KeyedRateLimiter::new(
            command_rate,
            trust_forwarded_for,
        )),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use http::HeaderMap;
    use http_body_util::{BodyExt, Full};
    use tpt_appfront_core::ContainerBuilder;

    use super::*;
    use crate::app::{Resp as Response, COMMAND_BODY_LIMIT_BYTES};
    use crate::router::handlers::{ai_agent_json, crawler_html, human_shell, social_opengraph};

    type Msg = ();

    fn test_router() -> SmartRouter<Msg> {
        let ui = UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.heading(1, "Hello").class("title");
            c.button("Click").ai_action("greet");
        });
        SmartRouterBuilder::new(ui)
            .title("Test App")
            .description("A test app for the smart router")
            .static_dir("dist")
            .build()
    }

    /// Extracts the HTML body from a `human_shell` response (now a full
    /// `Response`, since the document CSP header is set on it).
    async fn shell_html(state: &std::sync::Arc<SmartRouter<Msg>>) -> String {
        body_string(human_shell(state).await).await
    }

    async fn body_string(resp: Response) -> String {
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("response body")
            .to_bytes();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// The peer address, as `serve` would insert it. Needed for the per-IP rate
    /// limiter to find a key in `handle` tests.
    fn test_connect_info() -> SocketAddr {
        connect_info_for([127, 0, 0, 1])
    }

    fn connect_info_for(ip: [u8; 4]) -> SocketAddr {
        SocketAddr::from((ip, 0))
    }

    #[tokio::test]
    async fn human_gets_shell() {
        let state = std::sync::Arc::new(test_router());
        let resp = human_shell(&state).await;
        let csp = resp
            .headers()
            .get(http::header::CONTENT_SECURITY_POLICY)
            .expect("CSP header present")
            .to_str()
            .unwrap();
        assert!(csp.contains("nonce-"));
        assert!(csp.contains("script-src 'self'"));
        let html = body_string(resp).await;
        assert!(html.contains("<title>Test App</title>"));
        assert!(html.contains("import init from '/app.js'"));
        assert!(!html.contains("from '/app.wasm'"));
        assert!(!html.contains("data-appfront-id"));
    }

    #[tokio::test]
    async fn legacy_shell_escapes_title_and_description() {
        let ui = UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.heading(1, "Hello");
        });
        let router = SmartRouterBuilder::new(ui)
            .title("</title><script>alert(1)</script>")
            .description("<img src=x onerror=alert(1)>")
            .static_dir("dist")
            .build();
        let state = std::sync::Arc::new(router);

        let html = shell_html(&state).await;
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(!html.contains("<img src=x onerror=alert(1)>"));
    }

    #[tokio::test]
    async fn hydration_page_escapes_title_description_and_state() {
        let mut signals = HashMap::new();
        signals.insert(
            "evil".to_string(),
            serde_json::json!("</script><script>alert(1)</script>"),
        );

        let ui = UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.heading(1, "Hello");
        });
        let router = SmartRouterBuilder::new(ui)
            .title("</title><script>alert(2)</script>")
            .description("<img src=x onerror=alert(2)>")
            .enable_hydration(true)
            .signals(signals)
            .build();
        let state = std::sync::Arc::new(router);

        let html = shell_html(&state).await;

        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(!html.contains("<script>alert(2)</script>"));
        assert!(!html.contains("<img src=x onerror=alert(2)>"));
        // The script tag housing the state must not be terminated early.
        assert!(!html.contains("</script><script>alert(1)</script>"));
    }

    #[tokio::test]
    async fn human_gets_hydration_page_when_enabled() {
        let mut signals = HashMap::new();
        signals.insert("count".to_string(), serde_json::json!(42));

        let ui = UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.heading(1, "Hello").class("title");
            c.button("Click").ai_action("greet");
        });
        let router = SmartRouterBuilder::new(ui)
            .title("Test App")
            .description("A test app")
            .enable_hydration(true)
            .signals(signals)
            .build();
        let state = std::sync::Arc::new(router);

        let html = shell_html(&state).await;

        // Should contain SSR content
        assert!(html.contains("<h1 class=\"title\" data-appfront-id=\"2\">Hello</h1>"));

        // Should contain the serialised state script
        assert!(html.contains("__APPFRONT_STATE__"));
        assert!(html.contains(r#""signals":{"count":42}"#));

        // Should contain the WASM script, loaded through the JS glue module
        assert!(html.contains("import init from '/app.js'"));
        assert!(!html.contains("from '/app.wasm'"));
    }

    #[tokio::test]
    async fn crawler_gets_html() {
        let state = std::sync::Arc::new(test_router());
        let html = body_string(crawler_html(&state, &HeaderMap::new()).await).await;
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("<h1 class=\"title\">Hello</h1>"));
    }

    #[tokio::test]
    async fn crawler_html_carries_json_ld_and_varies_by_user_agent() {
        let state = std::sync::Arc::new(test_router());
        let resp = crawler_html(&state, &HeaderMap::new()).await;
        let vary = resp
            .headers()
            .get_all(http::header::VARY)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect::<Vec<_>>()
            .join(",");
        assert!(
            vary.to_ascii_lowercase().contains("user-agent"),
            "vary: {vary}"
        );
        let html = body_string(resp).await;
        assert!(
            html.contains(r#"<script type="application/ld+json">"#),
            "crawler page should carry JSON-LD: {html}"
        );
        // The JSON-LD sits in <head>, before the body.
        let ld = html.find("application/ld+json").unwrap();
        assert!(ld < html.find("</head>").unwrap(), "{html}");
    }

    #[tokio::test]
    async fn ai_gets_json() {
        let state = std::sync::Arc::new(test_router());
        let body = body_string(ai_agent_json(&state, &HeaderMap::new()).await).await;
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json.get("jsonld").is_some());
        assert!(json.get("ai_schema").is_some());
    }

    #[tokio::test]
    async fn social_gets_html() {
        let state = std::sync::Arc::new(test_router());
        let html = body_string(social_opengraph(&state, &HeaderMap::new()).await).await;
        assert!(html.contains("og:title"));
    }

    #[tokio::test]
    async fn cached_read_route_honors_if_none_match() {
        use http::header::{ETAG, IF_NONE_MATCH};
        use http::StatusCode;

        let state = std::sync::Arc::new(test_router());
        let first = crawler_html(&state, &HeaderMap::new()).await;
        let etag = first
            .headers()
            .get(ETAG)
            .expect("etag present")
            .to_str()
            .unwrap()
            .to_string();

        let mut conditional = HeaderMap::new();
        conditional.insert(IF_NONE_MATCH, etag.parse().unwrap());
        let second = crawler_html(&state, &conditional).await;
        assert_eq!(second.status(), StatusCode::NOT_MODIFIED);
    }

    #[tokio::test]
    async fn command_without_handler_returns_501() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .allowed_actions(["greet"])
            .build();
        let app = build_router(router);
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(r#"{"action":"greet"}"#))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED);
    }

    #[tokio::test]
    async fn command_without_allowlist_is_forbidden() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        // A handler is configured, but no allowlist: default deny.
        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|_cmd| CommandResponse::ok("should not run"))
            .build();
        let app = build_router(router);
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(r#"{"action":"greet"}"#))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn panicking_command_handler_answers_500_without_taking_the_server_down() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .allowed_actions(["boom"])
            .on_command(|_cmd| panic!("handler bug"))
            .build();
        let app = build_router(router);
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(r#"{"action":"boom"}"#))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn idle_connection_is_closed_when_headers_never_finish() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let service =
                hyper::service::service_fn(|_req: http::Request<hyper::body::Incoming>| async {
                    Ok::<_, std::convert::Infallible>(http::Response::new(http_body_util::Empty::<
                        bytes::Bytes,
                    >::new(
                    )))
                });
            let _ = super::http1_connection(stream, service, std::time::Duration::from_millis(200))
                .await;
        });

        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        // Send part of the headers, then stop. The server must give up on its own.
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n")
            .await
            .unwrap();
        let mut rest = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.read_to_end(&mut rest),
        )
        .await
        .expect("server should close a connection whose headers never finish")
        .unwrap();
    }

    #[tokio::test]
    async fn command_rejects_empty_action() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|_cmd| CommandResponse::ok("should not run"))
            .build();
        let app = build_router(router);
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(r#"{"action":""}"#))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn command_rejects_action_outside_allowlist() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|_cmd| CommandResponse::ok("should not run"))
            .allowed_actions(["greet"])
            .build();
        let app = build_router(router);
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(r#"{"action":"delete_everything"}"#))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn command_invokes_handler_and_returns_response() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|cmd| {
                assert_eq!(cmd.action, "greet");
                assert_eq!(cmd.params.get("name").and_then(|v| v.as_str()), Some("Ada"));
                CommandResponse::ok("greeted Ada")
            })
            .allowed_actions(["greet"])
            .build();
        let app = build_router(router);
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(r#"{"action":"greet","params":{"name":"Ada"}}"#))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);

        let body = resp.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["ok"], true);
        assert_eq!(json["message"], "greeted Ada");
    }

    #[tokio::test]
    async fn command_rejects_oversized_body() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|_cmd| CommandResponse::ok("should not run"))
            .build();
        let app = build_router(router);

        let oversized = format!(
            r#"{{"action":"{}"}}"#,
            "a".repeat(COMMAND_BODY_LIMIT_BYTES + 1)
        );
        let req = Request::builder()
            .method("POST")
            .uri("/command")
            .header("content-type", "application/json")
            .extension(test_connect_info())
            .body(Full::from(oversized))
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn command_rejects_requests_beyond_the_rate_limit() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|_cmd| CommandResponse::ok("ok"))
            .allowed_actions(["greet"])
            .rate_limit(RateLimitConfig {
                per_second: 1,
                burst: 3,
            })
            .build();
        let app = build_router(router);

        let make_req = || {
            Request::builder()
                .method("POST")
                .uri("/command")
                .header("content-type", "application/json")
                .extension(test_connect_info())
                .body(Full::from(r#"{"action":"greet"}"#))
                .unwrap()
        };

        for _ in 0..3 {
            let resp = app.clone().handle(make_req()).await;
            assert_eq!(resp.status(), StatusCode::OK);
        }

        // The burst allowance (3) is now exhausted; the next request should
        // be throttled.
        let resp = app.clone().handle(make_req()).await;
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn command_rate_limit_is_per_peer_ip() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .on_command(|_cmd| CommandResponse::ok("ok"))
            .allowed_actions(["greet"])
            .rate_limit(RateLimitConfig {
                per_second: 1,
                burst: 1,
            })
            .build();
        let app = build_router(router);

        let make_req = |ip: [u8; 4]| {
            Request::builder()
                .method("POST")
                .uri("/command")
                .header("content-type", "application/json")
                .extension(connect_info_for(ip))
                .body(Full::from(r#"{"action":"greet"}"#))
                .unwrap()
        };

        // Client A exhausts its single-request burst allowance.
        let resp = app.clone().handle(make_req([10, 0, 0, 1])).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = app.clone().handle(make_req([10, 0, 0, 1])).await;
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);

        // Client B has its own bucket and is unaffected by A's usage.
        let resp = app.clone().handle(make_req([10, 0, 0, 2])).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn pwa_routes_served_and_shell_injects_glue() {
        use http::{Request, StatusCode};
        use http_body_util::Full;

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .title("PWA App")
            .pwa(PwaConfig {
                precache: vec!["/".to_string(), "/app.wasm".to_string()],
                ..Default::default()
            })
            .build();
        let app = build_router(router);

        let sw = app
            .clone()
            .handle(
                Request::builder()
                    .uri("/service-worker.js")
                    .extension(test_connect_info())
                    .body(Full::default())
                    .unwrap(),
            )
            .await;
        assert_eq!(sw.status(), StatusCode::OK);
        assert_eq!(
            sw.headers().get(http::header::CONTENT_TYPE).unwrap(),
            "application/javascript"
        );

        let m = app
            .clone()
            .handle(
                Request::builder()
                    .uri("/manifest.webmanifest")
                    .extension(test_connect_info())
                    .body(Full::default())
                    .unwrap(),
            )
            .await;
        assert_eq!(m.status(), StatusCode::OK);

        // No PWA config -> 404 instead of serving the assets.
        let app2 = build_router(test_router());
        let sw2 = app2
            .handle(
                Request::builder()
                    .uri("/service-worker.js")
                    .extension(test_connect_info())
                    .body(Full::default())
                    .unwrap(),
            )
            .await;
        assert_eq!(sw2.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn hydration_shell_injects_pwa_glue() {
        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|c| {
            c.heading(1, "Hello");
        }))
        .title("PWA App")
        .enable_hydration(true)
        .pwa(PwaConfig::default())
        .build();
        let state = std::sync::Arc::new(router);
        let html = shell_html(&state).await;
        assert!(html.contains(r#"rel="manifest""#));
        assert!(html.contains("/manifest.webmanifest"));
        assert!(html.contains("/service-worker.js"));
        assert!(html.contains("navigator.serviceWorker.register"));
    }

    #[tokio::test]
    async fn root_routes_by_ua() {
        let router = test_router();
        use http::{Request, StatusCode};

        let app = build_router(router);

        let req = Request::builder()
            .uri("/")
            .header("user-agent", "Mozilla/5.0 Chrome/120")
            .extension(test_connect_info())
            .body(Full::default())
            .unwrap();
        let resp = app.clone().handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);

        let req = Request::builder()
            .uri("/")
            .header("user-agent", "Googlebot/2.1")
            .extension(test_connect_info())
            .body(Full::default())
            .unwrap();
        let resp = app.clone().handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);

        let req = Request::builder()
            .uri("/")
            .header("user-agent", "GPTBot/1.0")
            .extension(test_connect_info())
            .body(Full::default())
            .unwrap();
        let resp = app.clone().handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn default_cors_is_permissive() {
        use http::{Request, StatusCode};

        let app = build_router(test_router());
        let req = Request::builder()
            .uri("/")
            .header("origin", "https://evil.example")
            .extension(test_connect_info())
            .body(Full::default())
            .unwrap();
        let resp = app.handle(req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "*"
        );
    }

    #[tokio::test]
    async fn cors_origins_policy_restricts_allowed_origin_header() {
        use http::{Request, StatusCode};

        let router = SmartRouterBuilder::new(UITree::<Msg>::container(|_| {}))
            .cors(CorsPolicy::Origins(vec![
                "https://trusted.example".to_string()
            ]))
            .build();
        let app = build_router(router);

        let allowed = Request::builder()
            .uri("/")
            .header("origin", "https://trusted.example")
            .extension(test_connect_info())
            .body(Full::default())
            .unwrap();
        let resp = app.clone().handle(allowed).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .unwrap(),
            "https://trusted.example"
        );

        let disallowed = Request::builder()
            .uri("/")
            .header("origin", "https://evil.example")
            .extension(test_connect_info())
            .body(Full::default())
            .unwrap();
        let resp = app.handle(disallowed).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp
            .headers()
            .get(http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
    }
}
