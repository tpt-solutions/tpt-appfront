# Styling with class!

Styling uses a curated set of utility classes, in the style of Tailwind. The `class!` macro checks
each name when the program compiles, so a misspelt utility is a build error.

```rust,ignore
use tpt_appfront_core::class;

let card = class!("flex-col", "p-4", "rounded-lg");
let title = class!("font-bold", "text-center");

let ui = UITree::container(|c| {
    c.container(|inner| {
        inner.heading(1, "Welcome").class(title.clone());
    })
    .class(card);
});
```

Every name in this example is in the list. `gap-4` is not, so `class!("gap-4")` is a build error.

`class!` returns a `String` of the classes with an `af-u-` prefix, such as
`af-u-p-4 af-u-font-bold`. Pass that to `.class(...)` on any node. Each literal must be one of the
names in `tpt_appfront_core::styling::UTILITIES`. A name that is not in the list fails the build with
"unknown appfront utility class".

You can also pass a hand-written class name as a plain string. The macro only checks the literals it
is given, and plain strings are not checked.

## Which utilities exist

The list is small on purpose. It covers the common display, flex, spacing, sizing, typography, colour,
border and shadow utilities. For example:

- Display and layout: `block`, `inline-block`, `flex`, `grid`, `hidden`, `flex-row`, `flex-col`,
  `items-center`, `justify-between`, `flex-1`, `flex-wrap`
- Spacing: `p-0`, `p-1`, `p-2`, `p-4`, `p-8`, `px-4`, `py-2`, `m-0`, `mt-4`, `mb-2`, `mx-auto`
- Sizing: `w-full`, `h-full`, `w-64`, `max-w-screen-md`
- Typography: `text-xs`, `text-sm`, `text-lg`, `text-2xl`, `font-bold`, `text-center`, `uppercase`
- Colour: `text-white`, `text-gray-700`, `bg-blue-500`, `bg-gray-100`, `bg-white`
- Borders and shadows: `border`, `rounded`, `rounded-lg`, `shadow`

The full list is `tpt_appfront_core::styling::UTILITIES`, a slice of `(name, css)` pairs. To add a
utility, add a pair there.

## Where the classes end up

Three functions in `tpt_appfront_core::styling` turn the classes into CSS:

- `inline_style(classes)` returns a `style` attribute value. The HTML backend uses it, so server-rendered
  pages are styled with no stylesheet.
- `style_sheet(classes)` returns CSS rules for the `af-u-` classes. Put it in a `<style>` block once
  per page if you want the classes rather than inline styles.
- `class_value(classes)` returns the prefixed class string for a set of names. Names that are not
  utilities pass through unchanged, so you can mix in your own CSS classes.

The canvas backend paints only part of the list. `CANVAS_UTILITIES` in
`crates/tpt-appfront-canvas/src/layout.rs` holds the names it maps. The parity tests fail when a
utility is in neither that list nor the reviewed `CANVAS_NOT_RENDERED` list, so a gap is always
written down. A utility the canvas does not render is logged once at runtime.
