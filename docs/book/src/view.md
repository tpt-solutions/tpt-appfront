# The view! template

`view!` writes a `UITree` in HTML-like markup. It expands to the same `UITree::container` builder
calls you would write by hand, so the tree it produces is identical and there is no runtime cost.

```rust,ignore
use tpt_appfront_core::{class, view, UITree};

fn counter(count: i32) -> UITree<Msg> {
    view! {
        <Container class={ class!("p-4") }>
            <Heading level={1u8}>"Counter"</Heading>
            <Text>{ format!("Count: {}", count) }</Text>
            <Button on_click={ Msg::Increment }>"+1"</Button>
        </Container>
    }
}
```

The root must be a single `<Container>`. Other roots are a compile error.

## Tags

Attribute values are Rust expressions in `{ ... }`. Literals can be written without braces, as in
`label="Agree"` or `level=2`.

| Tag | Node | Required attributes | Other attributes |
|---|---|---|---|
| `Container` | container | none | `class`, `key` |
| `Heading` | heading | `level` (converted to `u8`) | `class`, `key` |
| `Text` | text | none | `class`, `key` |
| `Button` | button | `on_click` | `class`, `key` |
| `Input` | input (self-closing) | `value` | `on_input`, `class`, `key` |
| `Textarea` | text area (self-closing) | `value` | `on_input`, `class`, `key` |
| `Checkbox` | checkbox (self-closing) | `label`, `checked` | `on_toggle`, `class`, `key` |
| `Select` | dropdown (self-closing) | `options`, `selected` | `on_input`, `class`, `key` |
| `Radio` | radio group (self-closing) | `name`, `options`, `selected` | `on_input`, `class`, `key` |
| `List` | list | none | `class`, `key` |
| `DataGrid` | data grid (self-closing) | `columns`, `rows` | `class`, `key` |
| `Image` | image (self-closing) | `src`, `alt` | `class`, `key`, `on_click` |
| `Link` | link (self-closing) | `href`, `text` | `class`, `key`, `on_click` |
| `Media` | audio or video (self-closing) | `src`, `alt`, `media_type` | `class`, `key`, `on_click` |

`Button` label and `Text` content are a single child: a string literal or `{ expr }`. `Heading`
uses the same rule. Self-closing tags take no children.

## Example

```rust,ignore
use tpt_appfront_core::ui_tree::MediaType;
use tpt_appfront_core::{view, UITree};

#[derive(Debug, Clone, PartialEq)]
enum Msg { Increment, Email(String), Agree(bool), Pick(String) }

fn form(count: i32, email: &str, show_help: bool) -> UITree<Msg> {
    view! {
        <Container>
            <Text>{ format!("Count: {}", count) }</Text>
            <Input value={ email.to_string() } on_input={ Msg::Email } />
            <Checkbox label="Agree" checked={ false } on_toggle={ Msg::Agree } />
            <Select options={ vec![("a", "Alpha"), ("b", "Beta")] } selected={ "a" } on_input={ Msg::Pick } />
            <DataGrid columns={ vec!["Name", "Age"] } rows={ vec![vec!["Ada", "36"]] } />
            <Media src="clip.mp4" alt="Demo" media_type={ MediaType::Video } />
        </Container>
    }
}
```

`options` takes `(value, label)` pairs. `columns` is a list of strings, and `rows` is a list of
rows, each a list of strings.

## Two-way binding

`on_input` takes a `Fn(String) -> Msg`. `on_toggle` takes a `Fn(bool) -> Msg`. The value on the node
is what you pass in, so keep it in your own state and write each change back in `update`. See
[Forms](forms.md) for `FormState`, which keeps the values and validation together.

## Control flow

Put control flow inside braces, as a child of a container or list:

```rust,ignore
view! {
    <Container>
        {
            if show_help {
                <Text>"Press + to count"</Text>
            } else {
                <Text>"Help is hidden"</Text>
            }
        }
        <List>
            { for item in items {
                <Container key={ item.id.to_string() }>
                    <Text>{ item.label.clone() }</Text>
                </Container>
            } }
        </List>
    </Container>
}
```

- `if`, `else if` and `else` produce zero or more children.
- `for pat in iter { ... }` produces one set of children per item.
- Give list items a `key`, so backends can match them across renders.

## Components

A `{ expr }` child that returns a `UITree<Msg>` is inserted as a subtree. This is how you compose
views:

```rust,ignore
fn badge(n: i32) -> UITree<Msg> {
    view! { <Container><Text>{ format!("Badge {n}") }</Text></Container> }
}

view! {
    <Container>
        { badge(count) }
    </Container>
}
```

A component written with `view!` needs a `<Container>` root, because that is the rule for every
`view!`.

## Static subtrees

A node is static when every attribute and text value is a literal and all its children are static.
A static subtree is built once and reused. Any `{ expr }` in a subtree makes that subtree dynamic
and rebuilds it on each render. The rule is applied automatically, so you do not need to mark
anything.

## Compile-time checks

These are build errors, reported at the offending token:

- An unknown tag, such as `<Contaner>`, names the tag.
- An unknown attribute on a tag is an error, with a suggestion when one is close. For example,
  `<Button on_clcik=...>` gets a "did you mean `on_click`" note, and the valid attributes for that tag
  are listed.
- A required attribute that is missing is an error, such as `<Button>` without `on_click`.
- A self-closing tag with children is an error.
- A `view!` whose root is not a single `<Container>` is an error.
- A `{ expr }` that does not return a `UITree<Msg>` in a child position fails to type-check.

The `trybuild` cases in `crates/tpt-appfront-core/tests/ui` cover the typo, missing `on_click`, and
wrong return type cases.
