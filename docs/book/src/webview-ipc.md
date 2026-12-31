# Webview IPC and ACL

The webview hosts a `tpt-appfront-dom` build in an OS window. The page can call native features,
but only the ones you grant. Everything else is refused before it reaches your code.

```rust,ignore
use std::path::PathBuf;
use tpt_appfront_webview::{Acl, AppBuilder, Capability, ParamKind, ParamSpec, WebviewOptions, WindowConfig};

let acl = Acl {
    capabilities: vec![Capability {
        action: "save_note".into(),
        params: vec![ParamSpec {
            name: "text".into(),
            required: true,
            kind: ParamKind::String,
            default: None,
        }],
    }],
};

let opts = WebviewOptions {
    title: "Notes".into(),
    width: 900,
    height: 600,
    dist_dir: PathBuf::from("ui/dist"),
    acl: acl.clone(),
    max_commands_per_second: 20,
    on_ipc_rejection: None,
};

AppBuilder::new("com.example.notes")
    .with_window(WindowConfig::from_options("main", &opts))
    .with_acl(acl)
    .with_builtin_capabilities()
    .with_max_commands_per_second(opts.max_commands_per_second)
    .run(|action, params| {
        // Only actions granted in the ACL reach this closure.
        save_note(params["text"].as_str().unwrap_or_default());
        Ok(())
    })?;
```

The page sends the message from JavaScript:

```js
window.__appfront.post("save_note", { text: "hello" });
```

Elements with a `data-ai-action` attribute post their action when clicked, with no params.

The builder calls in this example compile in a test, and that test does not call `run`, because `run`
opens a window. The ACL rules in the next section were checked by running them.

## The ACL

An `Acl` lists `Capability` values. Each one names an action and declares its parameters with
`ParamSpec`: whether it is required, its `ParamKind` (`String`, `Number`, `Boolean`, `Object`,
`Array` or `Any`), and an optional default. An action is dispatched only if:

- a capability for its name exists,
- every parameter the page sent is declared by that capability,
- every required parameter is present, or has a default,
- every parameter has the declared kind.

Otherwise the message is refused. For example, with the grant above:

- `save_note` with `{ "text": "hi" }` is allowed.
- `delete_all` is refused, because it is not granted.
- `save_note` with `{}` is refused, because `text` is required.
- `save_note` with `{ "text": 3 }` is refused, because `text` must be a string.
- `save_note` with `{ "text": "hi", "extra": 1 }` is refused, because `extra` is not declared.

Keep the ACL short. Each capability is a native power the page can use.

## How a message is handled

Each message goes through these steps, in order. The first failure ends the message:

1. **Size.** A message over 16 KiB is dropped before it is parsed.
2. **Parse.** The message must be JSON with an `action`. Its `params` are optional, and so is
   `requestId`.
3. **ACL.** The action and its parameters must satisfy a grant. A refused message gets an error reply,
   if it carried a `requestId`.
4. **Rate limit.** `max_commands_per_second` applies to messages that pass the ACL. It is also the
   burst size. The limit is per process, because the bridge is local.
5. **Built-in actions.** Secret, dialog, notification, clipboard and media actions run natively.
6. **Your handler.** Any other action goes to the closure passed to `run` or `run_with_value_handler`.

### Replies

A reply reaches the page only when the message carried a `requestId`. The page sends one like this:

```js
const requestId = crypto.randomUUID();
const result = await window.__appfront.post("dialog.open", { title: "Open note" }, requestId);
```

`post` returns a promise only when it is given a `requestId`. The promise resolves when the reply
arrives.

Use `run` for fire-and-forget commands, where the page never needs a result. Use
`run_with_value_handler` when the handler returns a value for the page. A `CommandOutcome::Reply`
from that handler is sent back to the page.

## Built-in actions

`with_builtin_capabilities()` grants these, and each one still has to be granted before it runs:

- `dialog.open` and `dialog.save`, for file dialogs
- `notify`, for system notifications
- `clipboard.read` and `clipboard.write`
- `media.request`, for camera and microphone access

**Secret actions are not included.** `with_builtin_capabilities` does not grant `secret.get`,
`secret.set` or `secret.delete`, even though the code that handles them checks for a grant. Grant
them yourself, with `key` declared as a required string:

```rust,ignore
Capability {
    action: "secret.get".into(),
    params: vec![ParamSpec {
        name: "key".into(),
        required: true,
        kind: ParamKind::String,
        default: None,
    }],
}
```

Add the same kind of grant for `secret.set`, which also needs `value`, and for `secret.delete`.

## Telemetry

`on_ipc_rejection` receives an `IpcRejection` each time a message is dropped or fails:
`TooLarge`, `Malformed`, `MissingAction`, `ActionDenied`, `RateLimited` or `DispatchError`. Use it to
send rejected messages to your logs. Without it, the crate logs to stderr.

## Platform notes

- Windows and macOS use `wry` for the webview and `tpt-window` for the window.
- Linux uses GTK 3 and WebKitGTK 4.1, loaded at runtime. Those libraries must be installed on the
  user's machine.
- On Linux an app has one window. A second `WindowConfig` is an error at startup.
- On Linux, drag and drop and devtools are not available. Drag-and-drop events are never delivered
  there. See the [troubleshooting notes](https://github.com/tpt-solutions/tpt-appfront/blob/master/docs/troubleshooting.md).
