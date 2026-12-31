# Stores

A `Store<S>` holds shared application state. It is a `Signal<S>` with a name and a few extras:
subscriptions, undo and redo, and persistence. An effect that reads the store re-runs when the state
changes. A `Store` is cheap to clone, and every clone shares the same state.

```rust,ignore
use tpt_appfront_core::Store;

#[derive(Clone, Default)]
struct Cart { items: Vec<String> }

let cart = Store::new(Cart::default()).with_time_travel(50);

cart.update(|c| {
    let mut next = c.clone();
    next.items.push("Tea".into());
    next
});
let n = cart.get().items.len();

if cart.can_undo() { cart.undo(); }
```

This is the `recipe_store_notifies_subscribers` test pattern in `crates/tpt-appfront/tests/cookbook.rs`.

## Reading and writing

- `get()` returns a clone of the current state.
- `signal()` returns the underlying `Signal<S>`. Read it inside a view or an effect to subscribe.
- `set(next)` replaces the state.
- `update(f)` calls `f` with `&S` and stores the returned state. The closure receives a reference, so
  clone the state inside it to change it.

## Subscriptions

`subscribe(callback)` runs `callback` with the new state after each change, including undo and redo.
This is for code that is not part of the reactive tree, such as logging, analytics, or sending state
to a webview. The returned `StoreSubscription` unsubscribes when it is dropped, so keep it alive for as
long as you need the callback.

A subscriber can subscribe, unsubscribe, and write to the store. Writes made during a notification
are queued and applied in call order after the current notification finishes. A subscription
dropped during a notification may still receive that one change.

## Time travel

`with_time_travel(limit)` keeps up to `limit` committed states, starting from the state at creation.

- `can_undo()` and `can_redo()` tell you whether there is a state to move to.
- `undo()` and `redo()` move through the history. Both are no-ops at either end.
- A new `set` or `update` after an undo discards the redo states, as in an editor.

The history lives in memory. It is not persisted.

## Persistence

`with_persistence(backend)` loads any saved state when the store is created, then saves on every
change. `persist_now()` saves immediately, for example when the window closes.

`WebStorage::new(key)` is the browser backend. It stores the state as JSON in `localStorage`, so `S`
must implement `serde::Serialize` and `DeserializeOwned`. `WebStorage` is compiled only for
`wasm32`. For other targets, write your own `Persistence` backend. It needs `load` and `save`.

## Devtools

`instrument_store(&store, label)` gives the store's state signal a name, so the devtools inspector
shows its write count under that name. Keep the returned effect handle alive, or the instrumentation
stops.
