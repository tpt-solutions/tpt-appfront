# Forms

`FormState` holds the values, validators and errors of a form. Each field is a signal, so an input
and its error message update as the user types. A `FormState` is cheap to clone, and every clone
shares the same fields.

```rust,ignore
use tpt_appfront_core::FormState;

let form = FormState::new();
let _email = form.field("email", "");
form.validate("email", |v| {
    (!v.contains('@')).then(|| "Enter an email address".to_string())
});

form.set("email", "not-an-email");
assert_eq!(form.error("email").as_deref(), Some("Enter an email address"));
assert!(!form.is_valid());

form.set("email", "ada@example.nz");
assert!(form.is_valid());
assert_eq!(form.values().get("email").map(String::as_str), Some("ada@example.nz"));
```

This is the `recipe_form_validation` test in `crates/tpt-appfront/tests/cookbook.rs`.

## Binding a field to a view

Read the field's current value when you build the view, and write each change back in the
`on_input` handler:

```rust,ignore
enum Msg {
    EmailChanged(String),
}

let view = UITree::container(|c| {
    c.input(form.field("email", "").get())
        .attr("aria-label", "Email")
        .on_input(Msg::EmailChanged);
});

// In update, for Msg::EmailChanged(value):
form.set("email", value);
```

| Control | Builder | Stored with | Dispatches |
| --- | --- | --- | --- |
| Text input | `c.input(value)` | `field` / `set` | `on_input(String)` |
| Text area | `c.textarea(value)` | `field` / `set` | `on_input(String)` |
| Dropdown | `c.select(options, selected)` | `field` / `set` | `on_input(String)` |
| Radio group | `c.radio_group(name, options, selected)` | `field` / `set` | `on_input(String)` |
| Checkbox | `c.checkbox(label, checked)` | `checkbox` / `set_checkbox` | `on_toggle(bool)` |

`select` and `radio_group` take `(value, label)` pairs. Their `on_input` gives the newly chosen value.

## Validation

- `validate(name, f)` registers the rule. `f` returns `None` when the value is valid and
  `Some(message)` when it is not.
- `set(name, value)` stores the value, then runs the rule and records the result. The value is
  stored even when it is invalid, so the input keeps what the user typed.
- `error(name)` returns the last recorded message for that field.
- `is_valid()` is true when no field has a recorded error.

**A field's default value is not validated.** `validate` only runs inside `set`. For example, this
form reports `is_valid() == true` even though the default is not a number:

```rust,ignore
let form = FormState::new();
form.field("age", "abc");
form.validate("age", |v| v.parse::<u32>().is_err().then(|| "must be a number".to_string()));
assert!(form.is_valid()); // true: "abc" was never passed to set
```

To check the default, call `form.set("age", "abc")` after registering the rule, or check the value
yourself before you submit.

## Reading values

- `values()` returns a snapshot of every string field, keyed by name. Checkboxes are not included.
- `checkbox(name, default)` returns the `Signal<bool>` for a checkbox. `set_checkbox(name, value)`
  writes it.

Keep each rule next to its field, so the error shown beside an input is always the one its own
validator produced.
