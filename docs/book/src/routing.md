# Routing

Routing is a route table plus a `Router`. The table maps path patterns to view functions. The
router holds the table and the current path. The path is a `Signal<String>`, so a view that reads
it re-renders when you navigate.

```rust,ignore
use std::collections::HashMap;
use tpt_appfront_core::{RouteTable, Router, UITree};

fn home() -> UITree<Msg> {
    titled("Home")
}

fn user(params: &HashMap<String, String>) -> UITree<Msg> {
    titled(&format!("User {}", params.get("id").cloned().unwrap_or_default()))
}

fn not_found() -> UITree<Msg> {
    titled("Not found")
}

fn table() -> RouteTable<Msg> {
    RouteTable::new()
        .route("/", |_params| home())
        .expect("valid pattern")
        .route("/users/:id", user)
        .expect("valid pattern")
        .fallback(not_found)
}

let router = Router::new(table(), "/users/42");
assert_eq!(router.current_path(), "/users/42");

router.navigate("/nowhere");
let view: UITree<Msg> = router.current_view(); // not_found()
```

This example is the same as the `recipe_routing_with_params_and_fallback` test in
`crates/tpt-appfront/tests/cookbook.rs`, which runs under `cargo test`.

## Patterns

- Literal segments match exactly, as in `/about`. `/` matches the root.
- `:name` captures one segment into the params map. `/users/:id` matches `/users/42` with
  `id = "42"`.
- A trailing `*` is not supported in this version.
- `Route::parse` rejects an empty segment and a `:` with no name. `RouteTable::route` returns that
  error, so call `.expect(...)` or handle the `Result`.
- Routes are tried in the order they were added. The first match wins.
- `fallback` takes no params. It is used when no route matches. Without a fallback, an unmatched
  path renders an empty container.

## Reacting to navigation

- `router.navigate(path)` updates the path signal. Any effect that reads `router.signal()` or
  `current_view()` reruns.
- `router.current_path()` reads the path without subscribing an effect.

## Per backend

- **DOM:** `mount_router(&container, &router, dispatch)` renders the current view. It listens for
  `popstate`, so the back and forward buttons update the router. Plain `navigate` changes the view
  but not the browser URL. For links inside the app, call `tpt_appfront_dom::navigate_path(&router,
  path)`. It pushes a history entry and then calls `navigate`. Use `mount_router_with(..., true)` to
  turn on auto-virtualised lists for large views.
- **Canvas and TUI:** these backends rebuild the UI from a closure on every frame. Call
  `router.current_view()` inside the `build_ui` closure you pass to the backend's run function
  (`run_native` or `run_window`). No extra wiring is needed. Canvas and TUI do not update a
  browser URL, so `navigate_path` is DOM-only.
- **Server:** the smart router serves each request, so routing is the app's job there. Use
  `RouteTable` to resolve the path to a view, then render it with the HTML or AI-schema backend.
  See [Smart router](smart-router.md).
