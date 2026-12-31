//! Compiles a `view!` skeleton produced by `tpt-appfront ingest`
//! (see `crates/tpt-appfront-cli/src/ingest.rs`) against a real `Msg` enum, so
//! the emitter cannot drift into syntax `view!` rejects. The fixture is the
//! output for a page with every mapped tag.
//!
//! The tree is built inside a closure that is never called: the `todo!()`
//! stubs ingest emits for inline handlers would panic if the tree were built.

// The `todo!()` stubs diverge on purpose, so they trip these lints.
#![allow(unreachable_code, clippy::diverging_sub_expression)]

use tpt_appfront_core::{view, UITree};

#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Noop,
}

#[test]
fn ingested_page_compiles_as_view() {
    let _build = || -> UITree<Msg> {
        view! {
            <Container>
                <Container class="card">
                    <Heading level={1u8}>"Welcome"</Heading>
                    <Container>
                        <Text>"Intro"</Text>
                        <Text>"bold"</Text>
                        <Text>"text"</Text>
                    </Container>
                    <Button on_click={ todo!("wire button onclick to a Msg") }>"Go"</Button>
                    <Input value="Email" />
                    <Textarea value="notes here" />
                    <List>
                        <Container>
                            <Text>"one"</Text>
                        </Container>
                        <Container>
                            <Text>"two"</Text>
                        </Container>
                    </List>
                    <Image src="logo.png" alt="Logo" />
                    <Button on_click={ todo!("link to /about") }>"About \"us\""</Button>
                </Container>
            </Container>
        }
    };
}

#[test]
fn ingest_attribute_values_with_quotes_compile() {
    let _build = || -> UITree<Msg> {
        view! {
            <Container class="a\"b\\c">
                <Input value="x\"y" />
                <Button on_click={ todo!("link to x\"); evil(); (\"") }>"go"</Button>
            </Container>
        }
    };
}

#[test]
fn ingest_text_is_emitted_as_a_string_literal() {
    // Compiles only: `Msg::Noop` keeps the enum used without a real handler.
    let _build = || -> UITree<Msg> {
        view! {
            <Container>
                <Text>"plain"</Text>
                <Button on_click={ Msg::Noop }>"ok"</Button>
            </Container>
        }
    };
}
