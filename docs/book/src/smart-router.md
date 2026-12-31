# Smart router

`tpt-appfront-server` serves one UI in several forms, and it picks the form for each request from the
client that sent it:

| Client | Response |
|---|---|
| Browser | The DOM build in WebAssembly, or a hydration page when hydration is on |
| Search crawler | Semantic HTML |
| AI agent | The AI schema, as JSON |
| Social bot | HTML with OpenGraph tags |

```rust,ignore
use tpt_appfront_server::{serve, SmartRouterBuilder};

let router = SmartRouterBuilder::new(home_ui())
    .title("Shop")
    .description("Handmade tea")
    .static_dir("dist")
    .wasm_path("/app.js")
    .allowed_actions(["add_to_cart"])
    .on_command(|cmd| handle_command(cmd))
    .build();

serve(router, "127.0.0.1:8080".parse()?).await?;
```

`serve` binds the address and runs until the listener fails. Use `serve_listener` when you need your
own listener, for example to bind port 0 in a test. `build_router` gives you the request handler
without a listener, so you can drive it from your own code.

## How the client is detected

The `client` query parameter wins over the User-Agent when it is set to a known value:

- `human`, `browser` or `web` for a browser
- `crawler`, `bot` or `seo` for a crawler
- `ai`, `agent` or `aiagent` for an AI agent
- `social`, `socialbot` or `opengraph` for a social bot

Without a known parameter, the User-Agent decides. A request with no User-Agent is treated as a
browser. Social bots are checked first, then AI agents (the built-in list plus any
`extra_ai_agents`), then crawlers. Anything else is a browser.

The query parameter is not authenticated, so anyone can ask for any response type. Use it for
testing, and do not rely on it for access control.

## Routes

| Path | Method | Response |
|---|---|---|
| `/` | GET | The response for the detected client |
| `/ai-schema.json` | GET | The AI schema |
| `/opengraph` | GET | The OpenGraph page |
| `/command` | POST | Runs an app command (see below) |
| `/service-worker.js`, `/manifest.webmanifest` | GET | Only when `pwa` is set |

Any other path is served from `static_dir`.

## Options

- `title` and `description` set the page metadata.
- `static_dir` (default `dist`) and `wasm_path` (default `/app.js`) locate the browser build. `wasm_path` is the `wasm-bindgen` JS glue module; the `.wasm` file is loaded by that module, so it must sit beside it.
- `enable_hydration(true)` serves the hydration page described in [Hydration and islands](hydration.md),
  with the state from `signals(...)`. Without it, a browser gets the plain WebAssembly shell.
- `on_command` sets the handler for `POST /command`. Without it, the route answers `501`.
- `allowed_actions([...])` lists the actions `POST /command` accepts. **It is required.** Without it,
  every action is refused with `403`, so no command reaches your handler. List only the actions your
  app supports.
- `csrf(enabled)` is on by default. See the CSRF note below.
- `auth_hook(|headers| ...)` runs before the command handler. Return `false` to answer `401`.
- `rate_limit` applies to `POST /command`. The default is 5 requests per second with a burst of 10.
- `read_rate_limit` applies to `/`, `/ai-schema.json` and `/opengraph`. The default is 50 per second
  with a burst of 100.
- `cors(policy)` sets cross-origin reads for the public routes. The default is `CorsPolicy::Permissive`,
  which allows any origin. Use `CorsPolicy::Origins(...)` to restrict it.
- `pwa(config)` adds a service worker and a web app manifest.
- `extra_ai_agents([...])` adds User-Agent substrings to treat as AI agents.
- `trust_forwarded_for(true)` makes rate limiting use `X-Forwarded-For` or `X-Real-Ip`. Enable it only
  behind a proxy that sets those headers. The default keys on the connecting address.

## What `POST /command` checks

Each request goes through these checks, in order. The first failure ends the request:

1. Rate limit, per client IP. Exceeding it returns `429`.
2. `Content-Type: application/json`. Anything else returns `415`.
3. Body size. The body is capped at 16 KiB. Larger returns `413`.
4. The body must parse as a command, with an `action` and optional `params`. Otherwise `400`.
5. CSRF token, when `csrf` is on. Failure returns `403`.
6. `auth_hook`, when set. Failure returns `401`.
7. The `action` must not be empty. Empty returns `400`.
8. `allowed_actions`. An action outside the list, or any action when no list is set, returns `403`.
9. The command handler. No handler returns `501`. Otherwise its response is returned with `200`.

The handler receives a `Command` with the `action` and `params`, and returns a `CommandResponse`:

```rust,ignore
.on_command(|cmd| {
    if cmd.action == "add_to_cart" {
        CommandResponse::ok("added")
    } else {
        CommandResponse::err("unknown action")
    }
})
```

Call the app's state from the handler with `trigger_event` or `navigate_to` from `tpt_appfront_core`.
Keep the handler fast, since it runs on the request path.

## CSRF

The CSRF check is a double-submit cookie. HTML responses set the cookie, and `POST /command` must
send the same value in a header. The check applies only when the request carries the cookie. A
direct API client that never loaded a page has no cookie, so the check does not apply to it. Use
`auth_hook` for API clients that need real authentication.
