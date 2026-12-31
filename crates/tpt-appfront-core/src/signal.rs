//! A minimal SolidJS-style reactive signal system.
//!
//! `Signal::get` records itself as a dependency of whichever `Effect` is
//! currently running (tracked via a thread-local stack), so `Signal::set`
//! only re-runs the effects that actually read that signal — no diffing.
//! Dependencies are recomputed on every run (not just accumulated), so an
//! effect that branches (`if cond.get() { a.get() } else { b.get() }`)
//! only stays subscribed to whichever branch it last took.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use serde::de::DeserializeOwned;

type EffectFn = dyn FnMut();

/// Something an effect can be unsubscribed from by raw pointer identity.
/// Lets `EffectNode` hold a type-erased list of the signals it depends on,
/// without `Signal<T>` needing to know about effects of other `T`s.
trait Trackable {
    fn unsubscribe(&self, effect_ptr: *const EffectNode);
}

impl<T> Trackable for RefCell<SignalInner<T>> {
    fn unsubscribe(&self, effect_ptr: *const EffectNode) {
        // O(1). The stale `Weak` stays in `subscribers` until the next `notify` drops it.
        self.borrow_mut().members.remove(&(effect_ptr as usize));
    }
}

struct EffectNode {
    f: RefCell<Box<EffectFn>>,
    /// Signals read during the most recent run, kept so they can be
    /// unsubscribed before the next run recomputes dependencies from scratch.
    deps: RefCell<Vec<Rc<dyn Trackable>>>,
    /// Cleanup closures registered via [`on_cleanup`] during the most recent
    /// run. Run (and cleared) just before the next run, and again when the
    /// effect's [`EffectHandle`] is dropped — so effects that open
    /// subscriptions/timers/listeners can tear them down between runs instead
    /// of leaking them on every re-run.
    cleanups: RefCell<Vec<Box<dyn FnOnce()>>>,

    /// Scheduling order for batched flushes: 0 for an effect that only reads
    /// plain signals, or `1 + max(rank of any dependency's producing effect)`
    /// for an effect (e.g. a memo) downstream of other memos. Reset to 0 at
    /// the start of every run and recomputed as `get()` is called, so it
    /// self-corrects when an effect's dependencies change between runs.
    rank: Cell<u32>,
    /// True while the effect's body runs. A write from inside the body can
    /// schedule this same effect again; that nested run is skipped (see
    /// [`run_effect`]) because its body is already borrowed.
    running: Cell<bool>,
}

thread_local! {
    static EFFECT_STACK: RefCell<Vec<Rc<EffectNode>>> = const { RefCell::new(Vec::new()) };
    /// The effect currently running, so [`on_cleanup`] can register a cleanup
    /// closure against it. `Weak` because it mirrors the `EffectHandle`'s
    /// strong ownership of the node.
    static CURRENT_CLEANUP: RefCell<Option<Weak<EffectNode>>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Batched/topological flush scheduling.
//
// `notify()` always enqueues affected effects here instead of running them
// directly. Outside an explicit `batch()` call the queue is flushed inline
// (so `set()` remains synchronous by default, matching prior behavior);
// inside `batch()`, flushing is deferred until the outermost call returns.
// Flushing drains the queue in ascending `rank` order so producers (e.g. a
// memo `B`) run before their consumers (e.g. a memo `D` reading `B`), and
// loops until the queue is empty so second-order fan-in (an effect enqueued
// by another effect's own run, e.g. `D` becoming pending only once both `B`
// and `C` have notified) is still picked up in the same flush.
// ---------------------------------------------------------------------------

thread_local! {
    static BATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
    static PENDING: RefCell<Vec<Weak<EffectNode>>> = const { RefCell::new(Vec::new()) };
    static PENDING_PTRS: RefCell<HashSet<*const EffectNode>> = RefCell::new(HashSet::new());
}

fn enqueue(effects: impl IntoIterator<Item = Rc<EffectNode>>) {
    PENDING_PTRS.with(|ptrs| {
        PENDING.with(|pending| {
            let mut ptrs = ptrs.borrow_mut();
            let mut pending = pending.borrow_mut();
            for effect in effects {
                let ptr: *const EffectNode = Rc::as_ptr(&effect);
                if ptrs.insert(ptr) {
                    pending.push(Rc::downgrade(&effect));
                }
            }
        });
    });
}

fn flush() {
    loop {
        let batch: Vec<Rc<EffectNode>> = PENDING.with(|pending| {
            let mut pending = pending.borrow_mut();
            let mut batch: Vec<Rc<EffectNode>> = std::mem::take(&mut *pending)
                .into_iter()
                .filter_map(|w| w.upgrade())
                .collect();
            batch.sort_by_key(|e| e.rank.get());
            batch
        });
        PENDING_PTRS.with(|ptrs| ptrs.borrow_mut().clear());
        if batch.is_empty() {
            break;
        }
        // Guard against reentrancy: running an effect in this pass may itself
        // call `notify()` (e.g. a memo recomputing and writing its signal).
        // Without this, that nested `notify()` would see `BATCH_DEPTH == 0`
        // and immediately recurse into `flush()`, running a downstream
        // consumer (e.g. `D`) before a sibling producer in *this* pass (e.g.
        // `C`) has had a chance to run. Bumping the depth makes nested
        // `notify()` calls just enqueue; the outer `loop` picks up whatever
        // they enqueued as the next pass, once this whole pass has settled.
        BATCH_DEPTH.with(|d| d.set(d.get() + 1));
        for effect in batch {
            run_effect(&effect);
        }
        BATCH_DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// Defers effect execution during `f` and, once the outermost `batch()` call
/// returns, runs every affected effect at most once, in dependency order.
/// Nested `batch()` calls only flush when the outermost one exits.
pub fn batch(f: impl FnOnce()) {
    BATCH_DEPTH.with(|d| d.set(d.get() + 1));
    f();
    let depth = BATCH_DEPTH.with(|d| {
        let new_depth = d.get() - 1;
        d.set(new_depth);
        new_depth
    });
    if depth == 0 {
        flush();
    }
}

// ---------------------------------------------------------------------------
// Hydration state — set before creating signals so `Signal::hydrated` can
// restore server-side values instead of using the default.
// ---------------------------------------------------------------------------

thread_local! {
    static HYDRATION_STATE: RefCell<Option<HashMap<String, serde_json::Value>>> =
        const { RefCell::new(None) };
}

/// Feed server-serialised signal values into the runtime before any
/// `Signal::hydrated(...)` call. The map is consumed once (cleared on read).
pub fn set_hydration_state(state: HashMap<String, serde_json::Value>) {
    HYDRATION_STATE.with(|s| *s.borrow_mut() = Some(state));
}

/// Take (and clear) the current hydration state, if any.
pub fn take_hydration_state() -> Option<HashMap<String, serde_json::Value>> {
    HYDRATION_STATE.with(|s| s.borrow_mut().take())
}

/// A reactive value. Cloning a `Signal` gives another handle to the same
/// underlying storage (like `Rc`), not an independent copy of the value.
pub struct Signal<T> {
    inner: Rc<RefCell<SignalInner<T>>>,
}

struct SignalInner<T> {
    value: T,
    subscribers: Vec<Weak<EffectNode>>,
    /// The effects that currently subscribe, keyed by address. Membership checks and unsubscribing
    /// are O(1), so a signal with N subscribers costs O(N) per set rather than O(N²). The `Weak`
    /// lets a lookup tell a live effect from a dead one whose address has been reused.
    members: HashMap<usize, Weak<EffectNode>>,
    /// Set only for signals created by `create_memo`: the internal effect
    /// that recomputes `value`. Kept alive here so it keeps reacting for as
    /// long as the returned `Signal` handle (or a clone of it) is alive, and
    /// consulted by `get()` to rank downstream consumers correctly.
    memo_effect: Option<Rc<EffectNode>>,
    /// Optional human-readable name used by the devtools inspector to report
    /// how often this signal is written. `None` (the default) means the signal
    /// is anonymous and never contributes to the activity log.
    label: Option<String>,
    /// Set only for signals created by [`Signal::persisted`] while dev-state
    /// persistence is on: called with the new value on every write.
    persist: Option<PersistFn<T>>,
}

/// The write hook of a [`Signal::persisted`] signal.
type PersistFn<T> = Box<dyn Fn(&T)>;

// ---------------------------------------------------------------------------
// Optional signal-write activity tracking (devtools inspector).
//
// Cheap by construction: only signals explicitly named via `Signal::labeled`
// ever touch this map, so anonymous signals pay nothing extra on `set()`.
// ---------------------------------------------------------------------------

thread_local! {
    static SIGNAL_ACTIVITY: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

/// Snapshot of how many times each labeled signal has been written since the
/// last [`reset_signal_activity`], used by the devtools inspector to show
/// "which signals are firing". Only signals named via [`Signal::labeled`]
/// appear here.
pub fn signal_activity() -> HashMap<String, u64> {
    SIGNAL_ACTIVITY.with(|a| a.borrow().clone())
}

/// Clears the per-label signal-write counters returned by [`signal_activity`].
pub fn reset_signal_activity() {
    SIGNAL_ACTIVITY.with(|a| a.borrow_mut().clear());
}

fn record_signal_write(label: &str) {
    SIGNAL_ACTIVITY.with(|a| *a.borrow_mut().entry(label.to_string()).or_insert(0) += 1);
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Signal {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl<T: 'static> Signal<T> {
    pub fn new(value: T) -> Self {
        Signal {
            inner: Rc::new(RefCell::new(SignalInner {
                value,
                subscribers: Vec::new(),
                members: HashMap::new(),
                memo_effect: None,
                label: None,
                persist: None,
            })),
        }
    }

    /// Attaches a human-readable `name` to this signal so the devtools
    /// inspector can report how often it is written (see
    /// [`signal_activity`]). Purely a debugging aid — it changes nothing
    /// about reactivity. Returns `self` for chaining.
    ///
    /// # Example
    ///
    /// ```ignore
    /// let count = Signal::new(0i32).labeled("count");
    /// // ... after some updates ...
    /// assert_eq!(signal_activity().get("count"), Some(&3));
    /// ```
    pub fn labeled(self, name: &str) -> Self {
        self.inner.borrow_mut().label = Some(name.to_string());
        self
    }

    /// Create a signal whose initial value is taken from the server-side
    /// hydration state (keyed by `name`). Falls back to `default` when no
    /// hydration data is available — making it safe to use in both SSR and
    /// client-only contexts.
    pub fn hydrated(name: &str, default: T) -> Self
    where
        T: DeserializeOwned,
    {
        let value = HYDRATION_STATE.with(|s| {
            s.borrow()
                .as_ref()
                .and_then(|m| m.get(name).cloned())
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or(default)
        });
        Signal::new(value)
    }

    /// Subscribes the currently-running effect (if any) to this signal:
    /// updates its rank so downstream memos flush in the right order, and
    /// registers it as a subscriber if not already. Shared by `get`/`with`.
    fn track(&self) {
        EFFECT_STACK.with(|stack| {
            if let Some(node) = stack.borrow().last() {
                // A signal backed by a memo ranks its consumers above itself
                // so a downstream memo always flushes after this one.
                let producing_rank = self
                    .inner
                    .borrow()
                    .memo_effect
                    .as_ref()
                    .map(|e| e.rank.get() + 1)
                    .unwrap_or(0);
                if producing_rank > node.rank.get() {
                    node.rank.set(producing_rank);
                }

                let key = Rc::as_ptr(node) as usize;
                let newly_subscribed = {
                    let mut inner = self.inner.borrow_mut();
                    let live = inner
                        .members
                        .get(&key)
                        .is_some_and(|member| member.strong_count() > 0);
                    if !live {
                        inner.members.insert(key, Rc::downgrade(node));
                        inner.subscribers.push(Rc::downgrade(node));
                    }
                    !live
                };
                if newly_subscribed {
                    // `RefCell<SignalInner<T>>` implements `Trackable`, so this
                    // unsizes the existing Rc instead of allocating a second one per dependency.
                    node.deps
                        .borrow_mut()
                        .push(Rc::clone(&self.inner) as Rc<dyn Trackable>);
                }
            }
        });
    }

    /// Reads the current value via a borrow instead of cloning it, still
    /// subscribing the currently-running effect. Prefer this over `get()`
    /// for large values (e.g. a `DataGrid`'s row vector) where the mandatory
    /// clone on every read would be wasteful.
    pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.track();
        f(&self.inner.borrow().value)
    }

    /// Updates the value and, by default (outside a `batch()` call),
    /// synchronously re-runs every effect that has read this signal (and is
    /// still alive) before returning. Inside `batch()`, affected effects are
    /// deferred and deduped until the outermost `batch()` call exits.
    pub fn set(&self, value: T) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.value = value;
            if let Some(persist) = &inner.persist {
                persist(&inner.value);
            }
        }
        self.notify();
    }

    fn notify(&self) {
        let label = self.inner.borrow().label.clone();
        let effects: Vec<Rc<EffectNode>> = {
            let mut inner = self.inner.borrow_mut();
            let SignalInner {
                subscribers,
                members,
                ..
            } = &mut *inner;
            // Keep one live entry per current member. Drops dead entries, entries whose effect
            // has since unsubscribed, and duplicates left by a re-subscribe.
            let mut seen = HashSet::with_capacity(subscribers.len());
            subscribers.retain(|weak| match weak.upgrade() {
                Some(node) => {
                    let address = Rc::as_ptr(&node) as usize;
                    let member_is_live = members
                        .get(&address)
                        .is_some_and(|member| member.strong_count() > 0);
                    member_is_live && seen.insert(address)
                }
                None => false,
            });
            subscribers.iter().filter_map(Weak::upgrade).collect()
        };
        enqueue(effects);
        if BATCH_DEPTH.with(Cell::get) == 0 {
            flush();
        }
        if let Some(label) = label {
            record_signal_write(&label);
        }
    }
}

impl<T: Clone + 'static> Signal<T> {
    /// Reads the current value, subscribing the currently-running effect
    /// (if any) to future updates of this signal. Requires `T: Clone` because
    /// the value is returned by copy; for large or non-`Clone` state read it
    /// via [`Signal::with`] instead (which borrows without cloning).
    pub fn get(&self) -> T {
        self.track();
        self.inner.borrow().value.clone()
    }
}

impl<T: serde::Serialize + DeserializeOwned + 'static> Signal<T> {
    /// A signal whose value survives hot reload in `tpt-appfront dev`.
    ///
    /// While dev-state persistence is on (see [`crate::dev_state`]), the initial
    /// value is the one saved under `name` by a previous run, if it still
    /// deserializes to `T`, and every write is saved under `name`. Otherwise this
    /// is the same as [`Signal::new`]: release builds and apps run without the
    /// dev server get `init` and no saving.
    pub fn persisted(name: &str, init: T) -> Self {
        if !crate::dev_state::enabled() {
            return Signal::new(init);
        }
        let value = crate::dev_state::load(name)
            .and_then(|saved| serde_json::from_value::<T>(saved).ok())
            .unwrap_or(init);
        let signal = Signal::new(value);
        let key = name.to_string();
        signal.inner.borrow_mut().persist = Some(Box::new(move |value: &T| {
            if let Ok(saved) = serde_json::to_value(value) {
                crate::dev_state::save(&key, saved);
            }
        }));
        signal
    }
}

impl<T: Clone + PartialEq + 'static> Signal<T> {
    /// Like [`Signal::set`], but skips the write and notification entirely
    /// when `value` equals the current one — handy for callers that want the
    /// memo-style "don't notify on unchanged output" behavior without building
    /// a memo. Public so apps can dedupe writes directly (e.g. an effect that
    /// recomputes a value and only wants to propagate real changes).
    pub fn set_if_changed(&self, value: T) {
        let changed = self.inner.borrow().value != value;
        if changed {
            self.set(value);
        }
    }
}

/// Creates a read-derived `Signal` that recomputes `compute` whenever one of
/// the signals it reads changes, and only notifies its own subscribers when
/// the freshly computed value actually differs from the cached one. This
/// gives both caching (skip recompute-driven notifications for unchanged
/// output) and correct diamond-dependency ordering: a memo's internal effect
/// is ranked above the effects of any memo it depends on, so `flush()`
/// always settles producers before consumers.
/// The weak link from a memo's effect to its own signal, filled in after the first run.
type MemoSignalCell<T> = Rc<RefCell<Option<Weak<RefCell<SignalInner<T>>>>>>;

pub fn create_memo<T: Clone + PartialEq + 'static>(compute: impl Fn() -> T + 'static) -> Signal<T> {
    // The memo's `Signal` can't exist until we know its initial value, but
    // computing that value (to track dependencies correctly) requires
    // running the effect. Bridge the two with a cell the closure writes its
    // very first result into, before the real signal exists.
    let first_value: Rc<RefCell<Option<T>>> = Rc::new(RefCell::new(None));
    let first_value_for_effect = Rc::clone(&first_value);
    // A `Weak` on purpose: the memo's effect is owned by the signal (via `memo_effect`), so a
    // strong reference here would close an `Rc` cycle and the memo would never be freed.
    let memo_signal_cell: MemoSignalCell<T> = Rc::new(RefCell::new(None));
    let memo_signal_for_effect = Rc::clone(&memo_signal_cell);

    let node = Rc::new(EffectNode {
        f: RefCell::new(Box::new(move || {
            let value = compute();
            let target = memo_signal_for_effect.borrow().clone();
            match target {
                Some(inner) => {
                    if let Some(inner) = inner.upgrade() {
                        Signal { inner }.set_if_changed(value);
                    }
                }
                None => *first_value_for_effect.borrow_mut() = Some(value),
            }
        })),
        deps: RefCell::new(Vec::new()),
        cleanups: RefCell::new(Vec::new()),
        rank: Cell::new(0),
        running: Cell::new(false),
    });

    // First run: computes exactly once and tracks dependencies via `get()`.
    run_effect(&node);
    let initial = first_value
        .borrow_mut()
        .take()
        .expect("create_memo's compute closure must run synchronously");

    let memo_signal = Signal::new(initial);
    memo_signal.inner.borrow_mut().memo_effect = Some(Rc::clone(&node));
    *memo_signal_cell.borrow_mut() = Some(Rc::downgrade(&memo_signal.inner));
    memo_signal
}

/// A handle to a running effect. Dropping it unsubscribes the effect from
/// every signal it depends on (since subscribers are held as `Weak`).
#[must_use = "dropping an EffectHandle stops the effect from re-running"]
pub struct EffectHandle {
    _inner: Rc<EffectNode>,
}

impl Drop for EffectHandle {
    fn drop(&mut self) {
        // Run any cleanups registered during the effect's last run (e.g. close
        // a subscription opened by `on_cleanup`), then clear them so they don't
        // run again if the node is somehow reused.
        let cleanups: Vec<Box<dyn FnOnce()>> =
            std::mem::take(&mut self._inner.cleanups.borrow_mut());
        for cleanup in cleanups {
            cleanup();
        }
    }
}

/// Runs `f` immediately, then re-runs it whenever any `Signal` it read
/// during that run is updated. Returns a handle that must be kept alive
/// for as long as the effect should keep reacting.
pub fn create_effect(f: impl FnMut() + 'static) -> EffectHandle {
    let node = Rc::new(EffectNode {
        f: RefCell::new(Box::new(f)),
        deps: RefCell::new(Vec::new()),
        cleanups: RefCell::new(Vec::new()),
        rank: Cell::new(0),
        running: Cell::new(false),
    });
    run_effect(&node);
    EffectHandle { _inner: node }
}

fn run_effect(node: &Rc<EffectNode>) {
    // Re-entered from inside this effect's own body (it wrote a signal it reads). The body is
    // already borrowed, so the nested run is skipped. The write still lands, and the next run
    // reads it.
    if node.running.replace(true) {
        return;
    }
    let _running = RunningFlag(node);
    node.rank.set(0);
    let mut stale_deps = node.deps.replace(Vec::new());
    let effect_ptr: *const EffectNode = Rc::as_ptr(node);
    for dep in &stale_deps {
        dep.unsubscribe(effect_ptr);
    }
    // Keep the emptied buffer for this run's dependencies, so an effect that re-runs does not
    // regrow its dependency list from nothing every time.
    stale_deps.clear();
    node.deps.replace(stale_deps);

    // Run (and clear) any cleanups registered during the previous run before
    // re-running the effect — SolidJS-style `on_cleanup` teardown.
    let prev_cleanups: Vec<Box<dyn FnOnce()>> = std::mem::take(&mut node.cleanups.borrow_mut());
    for cleanup in prev_cleanups {
        cleanup();
    }

    let _scope = RunScope::enter(node);
    (node.f.borrow_mut())();
}

/// Clears [`EffectNode::running`] when a run ends, including by panic.
struct RunningFlag<'a>(&'a EffectNode);

impl Drop for RunningFlag<'_> {
    fn drop(&mut self) {
        self.0.running.set(false);
    }
}

/// Makes `node` the current effect (for `track` and `on_cleanup`) for the duration of its body.
/// On drop, the previous current effect is restored, so a nested effect does not leave the outer
/// effect without its cleanup slot. Restoring on drop also covers panics.
struct RunScope {
    prev_cleanup: Option<Weak<EffectNode>>,
}

impl RunScope {
    fn enter(node: &Rc<EffectNode>) -> Self {
        EFFECT_STACK.with(|stack| stack.borrow_mut().push(Rc::clone(node)));
        let prev_cleanup = CURRENT_CLEANUP.with(|c| c.replace(Some(Rc::downgrade(node))));
        RunScope { prev_cleanup }
    }
}

impl Drop for RunScope {
    fn drop(&mut self) {
        EFFECT_STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
        let prev = self.prev_cleanup.take();
        CURRENT_CLEANUP.with(|c| *c.borrow_mut() = prev);
    }
}

/// Registers `cleanup` to run before the currently-running effect's next run
/// (and when its [`EffectHandle`] is dropped). Mirrors SolidJS's `on_cleanup`:
/// an effect that opens a subscription, timer, or listener can tear it down
/// here so it doesn't leak across re-runs. Must be called from within an
/// effect (or [`create_memo`] compute closure); outside one it is a no-op.
///
/// ```ignore
/// create_effect(|| {
///     let ch = subscribe_to_channel();
///     on_cleanup(move || ch.close());
/// });
/// ```
pub fn on_cleanup(cleanup: impl FnOnce() + 'static) {
    CURRENT_CLEANUP.with(|c| {
        if let Some(weak) = c.borrow().as_ref().and_then(Weak::upgrade) {
            weak.cleanups.borrow_mut().push(Box::new(cleanup));
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn get_returns_current_value() {
        let s = Signal::new(1);
        assert_eq!(s.get(), 1);
        s.set(2);
        assert_eq!(s.get(), 2);
    }

    #[test]
    fn effect_reruns_only_for_signals_it_reads() {
        let a = Signal::new(1);
        let b = Signal::new(10);

        let a_runs = Rc::new(Cell::new(0));
        let a_runs_clone = Rc::clone(&a_runs);
        let a_for_effect = a.clone();
        let _handle = create_effect(move || {
            a_for_effect.get();
            a_runs_clone.set(a_runs_clone.get() + 1);
        });

        assert_eq!(a_runs.get(), 1, "effect runs once immediately");

        b.set(20);
        assert_eq!(a_runs.get(), 1, "unrelated signal must not trigger rerun");

        a.set(2);
        assert_eq!(a_runs.get(), 2, "dependency update must trigger rerun");
    }

    #[test]
    fn dropping_handle_stops_reruns() {
        let a = Signal::new(1);
        let runs = Rc::new(Cell::new(0));
        let runs_clone = Rc::clone(&runs);
        let a_for_effect = a.clone();
        let handle = create_effect(move || {
            a_for_effect.get();
            runs_clone.set(runs_clone.get() + 1);
        });

        drop(handle);
        a.set(2);
        assert_eq!(
            runs.get(),
            1,
            "effect must not rerun after its handle is dropped"
        );
    }

    #[test]
    fn dependencies_can_change_between_runs() {
        let cond = Signal::new(true);
        let a = Signal::new(1);
        let b = Signal::new(100);

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_clone = Rc::clone(&seen);
        let cond_e = cond.clone();
        let a_e = a.clone();
        let b_e = b.clone();
        let _handle = create_effect(move || {
            let value = if cond_e.get() { a_e.get() } else { b_e.get() };
            seen_clone.borrow_mut().push(value);
        });

        assert_eq!(*seen.borrow(), vec![1]);

        // Still on the `a` branch; `b` must not trigger a rerun yet.
        b.set(200);
        assert_eq!(*seen.borrow(), vec![1]);

        cond.set(false);
        assert_eq!(
            *seen.borrow(),
            vec![1, 200],
            "switching branches re-subscribes to b"
        );

        a.set(2);
        assert_eq!(
            *seen.borrow(),
            vec![1, 200],
            "no longer depends on a after branch switch"
        );

        b.set(300);
        assert_eq!(*seen.borrow(), vec![1, 200, 300]);
    }

    #[test]
    fn hydrated_uses_hydration_state_when_available() {
        let mut state = std::collections::HashMap::new();
        state.insert("count".to_string(), serde_json::json!(42));
        super::set_hydration_state(state);

        let s: Signal<i32> = Signal::hydrated("count", 0);
        assert_eq!(s.get(), 42, "should pick up the server-side value");

        // State is still available (not consumed on read) for subsequent calls.
        let s2: Signal<i32> = Signal::hydrated("count", 0);
        assert_eq!(
            s2.get(),
            42,
            "state is not consumed until take_hydration_state"
        );

        // After explicit take, new signals fall back to default.
        let _taken = super::take_hydration_state();
        let s3: Signal<i32> = Signal::hydrated("count", 0);
        assert_eq!(s3.get(), 0, "hydration state was consumed by take");
    }

    #[test]
    fn hydrated_falls_back_to_default_without_hydration_state() {
        let s: Signal<i32> = Signal::hydrated("missing", 99);
        assert_eq!(s.get(), 99);
    }

    #[test]
    fn with_reads_without_cloning_and_still_tracks() {
        let s = Signal::new(vec![1, 2, 3]);
        assert_eq!(s.with(|v| v.len()), 3);

        let runs = Rc::new(Cell::new(0));
        let runs_clone = Rc::clone(&runs);
        let s_for_effect = s.clone();
        let _handle = create_effect(move || {
            s_for_effect.with(|v| v.len());
            runs_clone.set(runs_clone.get() + 1);
        });
        assert_eq!(runs.get(), 1);

        s.set(vec![1, 2, 3, 4]);
        assert_eq!(runs.get(), 2, "with() must subscribe like get() does");
    }

    #[test]
    fn memo_recomputes_only_when_dependency_changes() {
        let a = Signal::new(1);
        let b = Signal::new(10);

        let computes = Rc::new(Cell::new(0));
        let computes_clone = Rc::clone(&computes);
        let a_for_memo = a.clone();
        let m = create_memo(move || {
            computes_clone.set(computes_clone.get() + 1);
            a_for_memo.get() * 2
        });

        assert_eq!(computes.get(), 1, "compute runs once on creation");
        assert_eq!(m.get(), 2);

        b.set(20);
        assert_eq!(
            computes.get(),
            1,
            "unrelated signal must not trigger recompute"
        );

        a.set(5);
        assert_eq!(
            computes.get(),
            2,
            "dependency update must trigger recompute"
        );
        assert_eq!(m.get(), 10);
    }

    #[test]
    fn memo_skips_notify_when_value_unchanged() {
        let a = Signal::new(1i32);
        let a_for_memo = a.clone();
        let m = create_memo(move || a_for_memo.get().abs());

        let downstream_runs = Rc::new(Cell::new(0));
        let downstream_runs_clone = Rc::clone(&downstream_runs);
        let m_for_effect = m.clone();
        let _handle = create_effect(move || {
            m_for_effect.get();
            downstream_runs_clone.set(downstream_runs_clone.get() + 1);
        });

        assert_eq!(downstream_runs.get(), 1, "effect runs once immediately");

        a.set(-1);
        assert_eq!(
            downstream_runs.get(),
            1,
            "memo's abs() value is unchanged (1 -> 1), downstream must not rerun"
        );

        a.set(-2);
        assert_eq!(
            downstream_runs.get(),
            2,
            "memo's value actually changed (1 -> 2), downstream must rerun"
        );
    }

    #[test]
    fn diamond_d_runs_exactly_once() {
        let a = Signal::new(1);

        let a_for_b = a.clone();
        let b = create_memo(move || a_for_b.get() * 2);

        let a_for_c = a.clone();
        let c = create_memo(move || a_for_c.get() + 1);

        let d_computes = Rc::new(Cell::new(0));
        let d_computes_clone = Rc::clone(&d_computes);
        let b_for_d = b.clone();
        let c_for_d = c.clone();
        let d = create_memo(move || {
            d_computes_clone.set(d_computes_clone.get() + 1);
            b_for_d.get() + c_for_d.get()
        });

        assert_eq!(d_computes.get(), 1, "D computes once on creation");
        assert_eq!(d.get(), 4, "initial: b=2, c=2, d=4");

        a.set(10);

        assert_eq!(
            d_computes.get(),
            2,
            "D must recompute exactly once after A settles B and C, not zero or twice"
        );
        assert_eq!(d.get(), 31, "D must reflect both updated B (20) and C (11)");
    }

    #[test]
    fn batch_defers_and_dedupes_across_multiple_sets() {
        let x = Signal::new(1);
        let y = Signal::new(2);

        let runs = Rc::new(Cell::new(0));
        let runs_clone = Rc::clone(&runs);
        let x_for_effect = x.clone();
        let y_for_effect = y.clone();
        let _handle = create_effect(move || {
            x_for_effect.get();
            y_for_effect.get();
            runs_clone.set(runs_clone.get() + 1);
        });

        assert_eq!(runs.get(), 1, "effect runs once immediately");

        batch(|| {
            x.set(10);
            y.set(20);
        });
        assert_eq!(
            runs.get(),
            2,
            "batched writes to two deps the effect reads must cause exactly one rerun"
        );

        x.set(100);
        y.set(200);
        assert_eq!(
            runs.get(),
            4,
            "outside batch(), sequential sets still cause one rerun each"
        );
    }

    #[test]
    fn nested_batch_flushes_only_at_outermost_exit() {
        let s = Signal::new(1);
        let runs = Rc::new(Cell::new(0));
        let runs_clone = Rc::clone(&runs);
        let s_for_effect = s.clone();
        let _handle = create_effect(move || {
            s_for_effect.get();
            runs_clone.set(runs_clone.get() + 1);
        });

        assert_eq!(runs.get(), 1);

        batch(|| {
            batch(|| {
                s.set(2);
            });
            assert_eq!(runs.get(), 1, "inner batch exit must not flush yet");
            s.set(3);
        });

        assert_eq!(runs.get(), 2, "outer batch exit flushes exactly once total");
    }

    #[test]
    fn memo_rank_updates_after_dependency_change() {
        let cond = Signal::new(true);
        let a = Signal::new(1);
        let b = Signal::new(100);

        let cond_for_shallow = cond.clone();
        let a_for_shallow = a.clone();
        let b_for_shallow = b.clone();
        let shallow = create_memo(move || {
            if cond_for_shallow.get() {
                a_for_shallow.get()
            } else {
                b_for_shallow.get()
            }
        });

        let a_for_deep = a.clone();
        let deep_of_a = create_memo(move || a_for_deep.get() * 10);

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_clone = Rc::clone(&seen);
        let shallow_for_top = shallow.clone();
        let deep_for_top = deep_of_a.clone();
        let _handle = create_effect(move || {
            seen_clone
                .borrow_mut()
                .push(shallow_for_top.get() + deep_for_top.get());
        });

        assert_eq!(*seen.borrow(), vec![11], "1 + 1*10");

        // Switch off the `a` branch; `shallow` no longer depends on `a`, only
        // `deep_of_a` does. The top effect must still settle correctly.
        cond.set(false);
        assert_eq!(*seen.borrow(), vec![11, 110], "100 + 1*10");

        a.set(5);
        assert_eq!(
            *seen.borrow(),
            vec![11, 110, 150],
            "shallow no longer reacts to a; only deep_of_a updates (100 + 5*10)"
        );
    }

    #[test]
    fn effect_that_writes_a_signal_it_reads_does_not_panic() {
        let s = Signal::new(0);
        let s2 = s.clone();
        let _h = create_effect(move || {
            if s2.get() == 0 {
                s2.set(5);
            }
        });
        assert_eq!(s.get(), 5);
    }

    #[test]
    fn on_cleanup_after_a_nested_effect_still_registers() {
        let ran = Rc::new(Cell::new(0));
        let ran_outer = Rc::clone(&ran);
        let handle = create_effect(move || {
            let _inner = create_effect(|| {});
            let ran_cleanup = Rc::clone(&ran_outer);
            on_cleanup(move || ran_cleanup.set(ran_cleanup.get() + 1));
        });
        drop(handle);
        assert_eq!(
            ran.get(),
            1,
            "outer cleanup must still run after a nested effect"
        );
    }

    #[test]
    fn dropped_memo_is_freed() {
        let src = Signal::new(1);
        let src2 = src.clone();
        let memo = create_memo(move || src2.get() * 2);
        assert_eq!(memo.get(), 2);
        let weak = Rc::downgrade(&memo.inner);
        drop(memo);
        assert!(
            weak.upgrade().is_none(),
            "memo should not be kept alive by its own effect"
        );
    }

    #[test]
    fn on_cleanup_runs_before_next_run_and_on_drop() {
        let a = Signal::new(1);
        let runs = Rc::new(Cell::new(0));
        let cleanups = Rc::new(Cell::new(0));
        let runs_clone = Rc::clone(&runs);
        let cleanups_clone = Rc::clone(&cleanups);
        let a_for_effect = a.clone();
        let handle = create_effect(move || {
            a_for_effect.get();
            runs_clone.set(runs_clone.get() + 1);
            let n = cleanups_clone.clone();
            on_cleanup(move || {
                n.set(n.get() + 1);
            });
        });

        assert_eq!(runs.get(), 1);
        assert_eq!(
            cleanups.get(),
            0,
            "no cleanup should fire before the first rerun"
        );

        a.set(2);
        assert_eq!(runs.get(), 2);
        assert_eq!(
            cleanups.get(),
            1,
            "cleanup from run 1 must fire before run 2"
        );

        drop(handle);
        assert_eq!(
            cleanups.get(),
            2,
            "pending cleanup must fire when the handle is dropped"
        );
    }

    #[test]
    fn set_if_changed_does_not_notify_on_unchanged_value() {
        let s = Signal::new(5i32);
        let runs = Rc::new(Cell::new(0));
        let runs_clone = Rc::clone(&runs);
        let s_e = s.clone();
        let _h = create_effect(move || {
            s_e.get();
            runs_clone.set(runs_clone.get() + 1);
        });

        assert_eq!(runs.get(), 1, "effect runs once on creation");
        s.set_if_changed(5);
        assert_eq!(
            runs.get(),
            1,
            "set_if_changed with unchanged value must not notify"
        );
        s.set_if_changed(6);
        assert_eq!(runs.get(), 2, "set_if_changed with new value notifies");
    }

    #[test]
    fn signal_works_without_clone_via_with() {
        // Loosened `T: Clone` requirement (todo.md Phase 20): a non-`Clone`
        // value can still be stored, updated, and read via `with`.
        #[derive(Debug)]
        struct Big {
            parts: Vec<String>,
        }
        impl Big {
            fn len(&self) -> usize {
                self.parts.len()
            }
        }

        let s: Signal<Big> = Signal::new(Big {
            parts: vec!["a".to_string()],
        });
        assert_eq!(s.with(|b| b.len()), 1);
        s.set(Big {
            parts: vec!["a".to_string(), "b".to_string()],
        });
        assert_eq!(s.with(|b| b.len()), 2);
    }
}
