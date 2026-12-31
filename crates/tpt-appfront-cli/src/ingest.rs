//! `tpt-appfront ingest <input.html> [--out <file>]` — converts existing
//! static / server-rendered HTML into a `view!` builder-call skeleton.
//!
//! This is *structure only*: tags and classes are mapped to `view!` nodes, but
//! any inline event handler (`onclick=...`) is emitted as a `todo!()` stub
//! rather than a guessed `Msg`, and a summary of anything unmapped/dropped is
//! printed to stderr. A JSX/React SPA source is explicitly out of scope (its
//! HTML is just an empty shell `<div>`); feed this command a rendered DOM
//! snapshot instead.
//!
//! The output must compile as `view!`: attributes are space-separated (no
//! commas), and every value and text run is emitted as a Rust string literal
//! (`{:?}` escaping), so markup in the input cannot inject Rust into the output.

use anyhow::Context;
use scraper::{Html, Selector};

/// Ingests `input_html` (a string of HTML markup) and returns a `view!` source
/// skeleton. `dropped` (if `Some`) receives a human-readable summary of any
/// elements/attributes that were recognized but not mapped (e.g. inline event
/// handlers), so the caller can print it.
pub fn ingest(input_html: &str, dropped: &mut Vec<String>) -> String {
    let doc = Html::parse_document(input_html);
    let body_sel = Selector::parse("body").unwrap();
    let root = doc
        .select(&body_sel)
        .next()
        .or_else(|| Some(doc.root_element()))
        .unwrap_or_else(|| doc.root_element());

    let mut body = String::new();
    for child in root.children() {
        let Some(el) = scraper::ElementRef::wrap(child) else {
            continue;
        };
        if let Some(line) = element_to_view(el, &doc, dropped) {
            body.push_str(&line);
            body.push('\n');
        }
    }

    format!("tpt_appfront_core::view! {{\n    <Container>\n{body}    </Container>\n}}\n")
}

/// Formats one `name="value"` attribute, with the value as a Rust string
/// literal. The leading space separates it from the previous attribute.
fn attr(name: &str, value: &str) -> String {
    format!(" {name}={value:?}")
}

/// Maps a single HTML element to a `view!` node line (indented two levels).
/// Returns `None` for elements we intentionally skip (comments, whitespace
/// text, script/style tags). Inline event handlers are translated to
/// `todo!()`-stubbed closures and recorded in `dropped`.
fn element_to_view(
    el: scraper::ElementRef,
    _doc: &Html,
    dropped: &mut Vec<String>,
) -> Option<String> {
    let tag = el.value().name();
    match tag {
        "script" | "style" | "head" | "meta" | "link" => return None,
        _ => {}
    }

    let class = el
        .value()
        .attr("class")
        .map(|c| attr("class", c))
        .unwrap_or_default();

    // Detect inline event handlers we can't safely translate.
    let inline_handler = el
        .value()
        .attrs()
        .find(|(k, _)| k.starts_with("on") && k.len() > 2)
        .map(|(k, _)| k.to_string());

    // `text_inline`: the node takes a single string literal as its child, so
    // a text-only element can be written on one line.
    let (open, close, self_close, text_inline) = match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = tag[1..].parse::<u8>().unwrap_or(1);
            (
                format!("<Heading level={{{level}u8}}{class}>"),
                "</Heading>",
                false,
                true,
            )
        }
        "p" | "span" => (format!("<Text{class}>"), "</Text>", false, true),
        "div" => (format!("<Container{class}>"), "</Container>", false, false),
        "button" => (
            format!(
                "<Button on_click={{ todo!({:?}) }}{class}>",
                format!("wire {tag} onclick to a Msg")
            ),
            "</Button>",
            false,
            true,
        ),
        "input" => {
            let value = el.value().attr("value").unwrap_or("");
            (
                format!("<Input{}{class} />", attr("value", value)),
                "",
                true,
                false,
            )
        }
        "textarea" => {
            let text = el.text().collect::<String>();
            (
                format!("<Textarea{}{class} />", attr("value", text.trim())),
                "",
                true,
                false,
            )
        }
        "ul" | "ol" => (format!("<List{class}>"), "</List>", false, false),
        "table" => {
            dropped.push(
                "table -> Container (DataGrid needs `columns` and `rows`, which ingest cannot infer)"
                    .to_string(),
            );
            (format!("<Container{class}>"), "</Container>", false, false)
        }
        "img" => {
            let src = el.value().attr("src").unwrap_or("");
            let alt = el.value().attr("alt").unwrap_or("");
            (
                format!("<Image{}{}{class} />", attr("src", src), attr("alt", alt)),
                "",
                true,
                false,
            )
        }
        "a" => {
            let href = el.value().attr("href").unwrap_or("#");
            (
                format!(
                    "<Button on_click={{ todo!({:?}) }}>",
                    format!("link to {href}")
                ),
                "</Button>",
                false,
                true,
            )
        }
        other => {
            dropped.push(format!("unmapped tag `<{other}>` -> Container"));
            (format!("<Container{class}>"), "</Container>", false, false)
        }
    };

    // `view!` gives `Heading`/`Text`/`Button` exactly one string child, so a
    // mixed-content element of those kinds becomes a `Container`.
    let has_element_child = el.children().any(|c| c.value().is_element());
    let (open, close, self_close, text_inline) = if text_inline && has_element_child {
        if matches!(tag, "button" | "a") {
            dropped.push(format!(
                "<{tag}> with nested elements -> Container (its handler is not carried over)"
            ));
        }
        (format!("<Container{class}>"), "</Container>", false, false)
    } else {
        (open, close, self_close, text_inline)
    };

    if let Some(handler) = inline_handler {
        dropped.push(format!(
            "inline `{handler}` on <{tag}> -> emitted as todo!() stub (behavior not guessed)"
        ));
    }

    // Gather child text / nested elements. A text-only child of a
    // `text_inline` node is written inline; any other text run is wrapped in
    // its own `<Text>` so the output never has a bare literal next to a node.
    let text_only = text_inline && !has_element_child;
    let mut texts: Vec<String> = Vec::new();
    let mut inner = String::new();
    for child in el.children() {
        if let Some(text) = child.value().as_text() {
            let t = text.text.trim();
            if t.is_empty() {
                continue;
            }
            if text_only {
                texts.push(t.to_string());
            } else {
                inner.push('\n');
                // Child lines sit one level below this element's own line.
                inner.push_str(&format!("                <Text>{:?}</Text>", t));
            }
        } else if let Some(nested) = scraper::ElementRef::wrap(child) {
            if let Some(line) = element_to_view(nested, _doc, dropped) {
                inner.push('\n');
                inner.push_str(&indent(&line, "        "));
            }
        }
    }

    if self_close {
        return Some(format!("        {open}"));
    }
    if text_only {
        if texts.is_empty() {
            return Some(format!("        {open}{close}"));
        }
        let joined = texts.join(" ");
        return Some(format!("        {open}{joined:?}{close}"));
    }
    if inner.is_empty() {
        Some(format!("        {open}{close}"))
    } else {
        Some(format!("        {open}{inner}\n        {close}"))
    }
}

fn indent(s: &str, prefix: &str) -> String {
    s.lines()
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{prefix}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Reads `path`, ingests it, writes the skeleton to `out` (or stdout), and
/// reports dropped/unmapped items to stderr.
pub fn ingest_file(path: &std::path::Path, out: Option<&std::path::Path>) -> anyhow::Result<()> {
    let html =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut dropped = Vec::new();
    let skeleton = ingest(&html, &mut dropped);

    match out {
        Some(p) => {
            std::fs::write(p, &skeleton).with_context(|| format!("writing {}", p.display()))?;
            println!("wrote {}", p.display());
        }
        None => print!("{skeleton}"),
    }

    if !dropped.is_empty() {
        eprintln!("note: the following were not auto-mapped:");
        for d in &dropped {
            eprintln!("  - {d}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ingest;

    fn run(html: &str) -> (String, Vec<String>) {
        let mut dropped = Vec::new();
        let out = ingest(html, &mut dropped);
        (out, dropped)
    }

    #[test]
    fn attributes_are_space_separated_not_comma_separated() {
        let (out, _) = run(r#"<body><div class="card"><input value="Email"></div></body>"#);
        assert!(out.contains(r#"<Container class="card">"#), "{out}");
        assert!(out.contains(r#"<Input value="Email" />"#), "{out}");
        assert!(!out.contains(", class"), "{out}");
        assert!(!out.contains(", value"), "{out}");
    }

    #[test]
    fn attribute_values_are_escaped_as_rust_literals() {
        let (out, _) = run(r#"<body><div class='a"b\c'></div></body>"#);
        assert!(out.contains(r#"<Container class="a\"b\\c">"#), "{out}");
    }

    #[test]
    fn hostile_href_cannot_break_out_of_the_todo_string() {
        let (out, _) = run(r#"<body><a href='x"); evil(); ("'>go</a></body>"#);
        assert!(
            out.contains(r#"todo!("link to x\"); evil(); (\"")"#),
            "{out}"
        );
    }

    #[test]
    fn table_is_not_emitted_as_a_datagrid_without_its_required_props() {
        let (out, dropped) = run("<body><table><tr><td>a</td></tr></table></body>");
        assert!(!out.contains("DataGrid"), "{out}");
        assert!(dropped.iter().any(|d| d.contains("table")), "{dropped:?}");
    }

    #[test]
    fn image_maps_to_image_with_src_and_alt() {
        let (out, _) = run(r#"<body><img src="a.png" alt="logo"></body>"#);
        assert!(out.contains(r#"<Image src="a.png" alt="logo" />"#), "{out}");
    }

    #[test]
    fn text_next_to_an_element_is_wrapped_in_text() {
        let (out, _) = run("<body><div>Hi <span>there</span> friend</div></body>");
        assert!(out.contains(r#"<Text>"Hi"</Text>"#), "{out}");
        assert!(out.contains(r#"<Text>"friend"</Text>"#), "{out}");
        assert!(out.contains(r#"<Text>"there"</Text>"#), "{out}");
    }

    #[test]
    fn mixed_content_heading_becomes_a_container() {
        // `view!` rejects a `<Heading>` with more than one child, so the
        // element is emitted as a `Container` with its text wrapped in `Text`.
        let (out, _) = run("<body><h2>Hi <em>x</em></h2></body>");
        assert!(out.contains("<Container>"), "{out}");
        assert!(!out.contains("<Heading"), "{out}");
        assert!(out.contains(r#"<Text>"Hi""#), "{out}");
    }

    #[test]
    fn heading_text_stays_inline() {
        let (out, _) = run("<body><h1>Hello</h1></body>");
        assert!(
            out.contains(r#"<Heading level={1u8}>"Hello"</Heading>"#),
            "{out}"
        );
    }
}
