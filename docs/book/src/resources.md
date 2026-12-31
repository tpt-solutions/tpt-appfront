# Resources and Suspense

A `Resource<T>` holds a value that loads asynchronously. Its state is one of `ResourceState::Loading`,
`Ready(T)` or `Error(String)`. The core has no async runtime. You provide the executor, and the
resource only stores the result.

```rust,ignore
use tpt_appfront_core::{Resource, Suspense};

// The loader returns Result<T, String>. Here it runs straight away.
let user: Resource<User> = Resource::new(|| fetch_user_cached());

let page = Suspense::new(move || profile_view(&user))
    .track(&user)
    .fallback(|| spinner_view());

let view = page.build(); // profile_view when ready, spinner_view otherwise
```

Other constructors: `Resource::ready(value)` starts in `Ready`, and `Resource::error(message)` starts
in `Error`.

## Loading

- `Resource::new(loader)` runs `loader` straight away and stores the result. Use it when the value
  is already available, such as a cache hit.
- `load_blocking(loader)` runs the loader and stores the result, using the same rules as `new`.
- `set_result(result)` stores a result you already have.
- `load_async(spawn, future)` puts the resource in `Loading` and bumps its generation. It then calls
  `spawn(resource, generation, future)`, and `spawn` is yours to write. It drives the future on your
  executor.
- `reload()` puts the resource back in `Loading` and bumps the generation, so any load in flight
  becomes stale.

### Cancellation is your job

The core does not drop stale results for you. A load that finishes after a newer load started will
overwrite the newer value unless your `spawn` checks first. Check `is_current` before you commit:

```rust,ignore
fn spawn_load(res: Resource<User>, gen: u64, fut: impl Future<Output = Result<User, String>> + 'static) {
    // spawn_local is wasm_bindgen_futures::spawn_local on the DOM backend,
    // or any executor's spawn on native.
    spawn_local(async move {
        let result = fut.await;
        if res.is_current(gen) {
            res.set_result(result);
        }
    });
}

user.load_async(spawn_load, fetch_user(42));
```

`is_current(gen)` is true only while no newer `load_async` or `reload` has happened. `generation()`
returns the current value. The same check protects an unmounted view: a load that resolves after its
view is gone sees `is_current` return false if the resource was reloaded.

## Reading state

- `state()` returns the current `ResourceState`.
- `ready_value()` returns `Some(value)` only when ready.
- `is_loading()`, `is_ready()` and `is_error()` answer the obvious questions.
- `signal()` returns the state signal, so an effect re-runs when the state changes.

## Testing loads

`tpt_appfront_test::resource::ResourceDriver` runs loads without an executor. You start a load, get a
ticket, and complete it yourself when you choose. The stale-result rule is the same as in production:

```rust,ignore
use tpt_appfront_test::resource::ResourceDriver;

let mut d = ResourceDriver::new(Resource::ready(old));
let first = d.start();
let second = d.start();
assert!(!d.complete(first, Ok(stale))); // superseded, so it is dropped
assert!(d.complete(second, Ok(fresh)));
d.assert_ready(&fresh);
assert_eq!(d.history().len(), 4); // old, loading, loading, fresh
```

`history()` records every state the resource passed through, including repeated ones.

## Suspense

`Suspense::new(content)` builds a boundary. `track(&resource)` adds a resource it waits for, and
`fallback(view)` sets what to show while waiting. `build()` returns the content only when every
tracked resource is `Ready`. Without a fallback, the boundary shows an empty container.

Two details to keep in mind:

- The ready flag is read when `track` is called. The boundary does not follow the resource afterwards.
  Build a new boundary in each render, so it sees the current state.
- A boundary with no tracked resources is always ready.
