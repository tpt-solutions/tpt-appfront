# Hydration and islands

Hydration lets the browser take over HTML that the server already rendered, without rebuilding it.
The server sends the page as static markup, and the WASM app attaches event listeners only where
they are needed. Everything else stays as it was sent.

Read the limitations section before you depend on this. Input controls do not work after
hydration yet.

## What the server sends

With `enable_hydration(true)`, the smart router serves each human request as a page with three parts:

1. The HTML for the view. Every node carries a `data-appfront-id` attribute.
2. A JSON payload in `<script id="__APPFRONT_STATE__" type="application/json">`. It holds the UI
   tree and the named signal values.
3. The WASM bootstrap, which calls `init()`.

```rust,ignore
use std::collections::HashMap;
use tpt_appfront_server::SmartRouterBuilder;

let mut signals = HashMap::new();
signals.insert("count".to_string(), serde_json::json!(3));

let router = SmartRouterBuilder::new(counter_view(3))
    .title("Counter")
    .enable_hydration(true)
    .signals(signals)
    .build();
```

`signals` carries the values that the client restores with `Signal::hydrated`. Without it, each
`hydrated` call uses its default.

## What the client does

Call `hydrate` instead of `mount`. It is in the `tpt_appfront_dom` crate and runs only on `wasm32`:

```rust,ignore
#[cfg(target_arch = "wasm32")]
fn start(container: &web_sys::Element) -> Result<(), wasm_bindgen::JsValue> {
    use std::rc::Rc;
    // Msg must implement Serialize and DeserializeOwned, because the tree
    // arrives as JSON.
    let dispatch: Rc<dyn Fn(Msg)> = Rc::new(|msg| update(msg));
    tpt_appfront_dom::hydrate::<Msg>(container, dispatch)
}
```

`hydrate` does three things, in this order:

1. It reads the payload and sets the signal state, so later `Signal::hydrated("name", default)` calls
   take their values from it. Create `hydrated` signals after `hydrate` has run.
2. It matches each node in the payload's tree to its element by `data-appfront-id`.
3. It attaches listeners only where they are needed. No DOM nodes are created or moved.

## Islands

A node gets listeners only if its subtree needs them:

- it has an `on_click` handler, or
- it is flagged `is_dynamic`. The `#[component]` attribute sets this when the function body reads a
  signal.

Everything else is inert HTML. A content-heavy page with a few buttons therefore costs little to
hydrate. The DOM build in `tpt-appfront-dom` keeps this rule in `hydrate_node`.

## Limitations

These are the gaps in the current code. Each one has been checked against the source.

- **Input handlers do not survive hydration.** `on_input` (used by `Input`, `Textarea`, `Select`
  and `Radio`), `on_toggle` (used by `Checkbox`), and the keyboard, pointer and paste handlers are
  marked `serde(skip)`. The payload does not contain them, so `hydrate` does not attach them. The
  server HTML for a form control is correct, but typing or toggling it does nothing after hydration.
  Use `mount` on pages with form controls until this is fixed.
- **`on_click` works**, because its message is serialized. Its `Msg` type must implement
  `Serialize` and `Deserialize`.
- **Hydration has no automated end-to-end test in this repo.** The `tpt-appfront-dom` browser tests
  cover `mount` and events. Nothing calls `hydrate` in a test, so treat the flow above as unverified
  until a browser test covers it.
- **SSR and client mismatches are logged in debug builds only.** A node whose `data-appfront-id` is
  missing from the server HTML is left without listeners. A release build gives no warning.

## When to use it

Use hydration for pages that are mostly static, with a few buttons that need the WASM app. Use
`mount` for an app that is mostly interactive, or that has form controls, until the input gap is
closed.
