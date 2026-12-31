# MCP server

`tpt-appfront-mcp` lets a local agent, such as Claude Desktop or an editor integration, read and
act on your UI. It speaks JSON-RPC 2.0 over stdio, one message per line.

```rust,ignore
use tpt_appfront_core::{trigger_event, UITree};
use tpt_appfront_mcp::{McpCommand, McpCommandResult, McpServer};

fn build_ui() -> UITree<Msg> {
    cart_view(&current_cart())
}

let server = McpServer::new("shop", "0.1.0", build_ui, |cmd: McpCommand| {
    // Find the button for this action, then dispatch its message through the app's update.
    let ui = build_ui();
    let dispatched = trigger_event(&ui, &cmd.action, &|msg| send_to_app(msg));
    if dispatched {
        McpCommandResult::ok(format!("ran {}", cmd.action))
    } else {
        McpCommandResult::err(format!("no action named {}", cmd.action))
    }
});
server.run_stdio()?;
```

`send_to_app` stands for however your app runs `update`. `trigger_event` takes an `Fn` callback, so
`send_to_app` must work through a shared reference. Keep the app's state in a `RefCell`, a `Signal`
or a channel.

## What the agent sees

- **`query_state`** returns a JSON snapshot: the interactive elements, the data elements, and the
  current route. It is built from the same tree the page renders.
- **One tool per AI action.** Every node with `ai_action("name")` becomes a tool called `name`. Its
  parameters come from `ai_param(key, example)`, and each one is a string. Its description comes from
  `ai_description`.
- **`navigate`** takes a `route` string. It sets the agent route signal, which
  `tpt_appfront_core::route_signal()` returns. It does not change your app's `Router` by itself. For
  the page to follow, have your `build_ui` read that signal and pick the route, as shown below.

```rust,ignore
// The route is the signal's current value, so `build_ui` reads it on each render.
fn build_ui() -> UITree<Msg> {
    match tpt_appfront_core::current_route().as_str() {
        "/cart" => cart_view(&current_cart()),
        _ => home_view(),
    }
}
```

## Writing the view for the agent

Give each agent action a description. The accessibility linter in `tpt-appfront-test` reports an
action with no description, and an input-type action with no parameter:

```rust,ignore
c.button("Add")
    .on_click(Msg::Add)
    .ai_action("add_task")
    .ai_param("title", "Buy milk")
    .ai_description("Add a new task");
```

## Limits

- **`trigger_event` only dispatches `on_click`.** An action on an `Input`, `Checkbox` or `Select`
  is not dispatched by it. It also does not pass the call's arguments to the message. For an action
  that takes a value, read `cmd.params` in your command handler and build the message yourself.
- **Stdout is the protocol channel.** Anything your app prints to stdout corrupts the stream. Write
  logs to stderr.
- **Frames are capped at 16 KiB.** A larger line is dropped, and so is a line that is not valid
  JSON. Neither produces an error response.
- **Unknown methods** get a `-32601` error. Notifications get no response.
- The server rebuilds the UI on each `tools/list` and `query_state`, so the tools always match what
  the app shows at that moment.

## Testing without a client

`lint_tree` in `tpt-appfront-test` checks the description and parameter rules, so put it in a test.
Test the command handler directly with an `McpCommand`, and you do not need a running agent.
