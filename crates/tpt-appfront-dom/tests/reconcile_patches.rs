//! Regression tests for in-place reconciliation gaps: windowed `DataGrid` re-renders (B3),
//! changed link/image/media/select/checkbox fields (B4), textarea values cleared by the app
//! after user typing (B5), and router navigation that must reconcile instead of remounting (B6).

#![cfg(target_arch = "wasm32")]

use std::rc::Rc;

use tpt_appfront_core::{ContainerBuilder, RouteTable, Router, UITree, VirtualScroll};
use tpt_appfront_dom::{mount, mount_router};
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;
use web_sys::{Element, HtmlSelectElement, HtmlTextAreaElement};

wasm_bindgen_test_configure!(run_in_browser);

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq)]
enum Msg {
    Noop,
}

fn dispatch() -> Rc<dyn Fn(Msg)> {
    Rc::new(|_| {})
}

fn div() -> Element {
    web_sys::window()
        .unwrap()
        .document()
        .unwrap()
        .create_element("div")
        .unwrap()
}

fn grid(rows: usize, windowed: bool) -> UITree<Msg> {
    UITree::container(|c: &mut ContainerBuilder<Msg>| {
        let data: Vec<Vec<String>> = (0..rows).map(|i| vec![format!("row-{i}")]).collect();
        let grid = c.data_grid(["name"], data);
        if windowed {
            grid.virtual_scroll(VirtualScroll::new(10.0, 50.0));
        }
    })
}

#[wasm_bindgen_test]
fn windowed_grid_rerender_shows_the_same_window_not_more_rows() {
    let container = div();
    let mut root = mount(&container, &grid(100, true), dispatch()).unwrap();
    let before = container.query_selector_all("tbody tr").unwrap().length();

    root.render(&grid(120, true))
        .expect("windowed grid re-renders in place");

    let after = container.query_selector_all("tbody tr").unwrap().length();
    assert_eq!(
        before, after,
        "re-render must rebuild the window, not append rows"
    );
    root.unmount();
}

#[wasm_bindgen_test]
fn changed_link_and_image_fields_are_patched_in_place() {
    let view = |href: &str, src: &str| {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.link(href, "Docs");
            c.image(src, "logo");
        })
    };
    let container = div();
    let mut root = mount(&container, &view("/first", "first.png"), dispatch()).unwrap();

    root.render(&view("/second", "second.png"))
        .expect("link and image changes patch in place");

    let html = container.inner_html();
    assert!(html.contains("href=\"/second\""), "href patched: {html}");
    assert!(html.contains("src=\"second.png\""), "src patched: {html}");
    assert!(!html.contains("first"), "old values are gone: {html}");
    root.unmount();
}

#[wasm_bindgen_test]
fn changed_select_options_are_patched_in_place() {
    let view = |options: [(&str, &str); 2], selected: &str| {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.select(
                options.map(|(v, l)| (v.to_string(), l.to_string())),
                selected.to_string(),
            );
        })
    };
    let container = div();
    let mut root = mount(
        &container,
        &view([("a", "Alpha"), ("b", "Bravo")], "a"),
        dispatch(),
    )
    .unwrap();

    root.render(&view([("c", "Charlie"), ("d", "Delta")], "d"))
        .expect("select options patch in place");

    let html = container.inner_html();
    assert!(html.contains("Charlie"), "new options shown: {html}");
    assert!(!html.contains("Bravo"), "old options removed: {html}");
    let select: HtmlSelectElement = container
        .query_selector("select")
        .unwrap()
        .unwrap()
        .dyn_into()
        .unwrap();
    assert_eq!(select.value(), "d", "selection follows the new options");
    root.unmount();
}

#[wasm_bindgen_test]
fn changed_checkbox_label_is_patched_in_place() {
    let view = |label: &str| {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.checkbox(label, false);
        })
    };
    let container = div();
    let mut root = mount(&container, &view("Old label"), dispatch()).unwrap();

    root.render(&view("New label"))
        .expect("checkbox label patches in place");

    let html = container.inner_html();
    assert!(html.contains("New label"), "label patched: {html}");
    assert!(!html.contains("Old label"), "old label gone: {html}");
    root.unmount();
}

#[wasm_bindgen_test]
fn textarea_follows_an_app_cleared_value_after_user_typing() {
    let view = |value: &str| {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.textarea(value);
        })
    };
    let container = div();
    let mut root = mount(&container, &view(""), dispatch()).unwrap();
    let area: HtmlTextAreaElement = container
        .query_selector("textarea")
        .unwrap()
        .unwrap()
        .dyn_into()
        .unwrap();
    area.set_value("typed by the user");

    // The app clears the field. Its text content is "" in both trees, which is why the old
    // text-content comparison skipped the update.
    root.render(&view("")).unwrap();

    assert_eq!(
        area.value(),
        "",
        "the app's cleared value reaches the field"
    );
    root.unmount();
}

fn page(text: &str) -> UITree<Msg> {
    UITree::container(|c: &mut ContainerBuilder<Msg>| {
        c.text(text);
    })
}

#[wasm_bindgen_test]
fn router_navigation_reconciles_the_same_root_instead_of_remounting() {
    let table = RouteTable::<Msg>::new()
        .route("/", |_| page("home"))
        .unwrap()
        .route("/about", |_| page("about"))
        .unwrap();
    let router = Router::new(table, "/");
    let container = div();
    mount_router(&container, &router, dispatch()).unwrap();
    let first = container.first_child().expect("first route mounted");

    router.navigate("/about");

    let second = container.first_child().expect("route still mounted");
    assert!(
        first.is_same_node(Some(&second)),
        "a same-kind route must reconcile in place, not remount"
    );
    assert!(container.inner_html().contains("about"), "new route shown");
}

#[wasm_bindgen_test]
fn unsafe_link_href_is_not_set_in_the_dom() {
    let ui: UITree<Msg> = UITree::container(|c: &mut ContainerBuilder<Msg>| {
        c.link("javascript:alert(1)", "go");
    });
    let container = div();
    mount(&container, &ui, dispatch()).unwrap();
    let link = container
        .query_selector("a")
        .unwrap()
        .expect("link rendered");
    assert!(
        !link.has_attribute("href"),
        "javascript: href must not reach the DOM"
    );
    assert_eq!(link.text_content().as_deref(), Some("go"));
}

#[wasm_bindgen_test]
fn duplicate_keys_leave_no_orphaned_nodes() {
    let list = |keys: &'static [&'static str]| {
        UITree::container(|c: &mut ContainerBuilder<Msg>| {
            c.list(|l: &mut ContainerBuilder<Msg>| {
                for key in keys {
                    l.text(*key).key(*key);
                }
            });
        })
    };
    let container = div();
    let mut root = mount(&container, &list(&["dup", "dup"]), dispatch()).unwrap();
    assert_eq!(
        container
            .query_selector("ul")
            .unwrap()
            .unwrap()
            .children()
            .length(),
        2
    );

    root.render(&list(&["dup"]))
        .expect("duplicate keys reconcile in place");

    let ul = container.query_selector("ul").unwrap().unwrap();
    assert_eq!(
        ul.children().length(),
        1,
        "the surplus duplicate must be removed, not left in the DOM"
    );
    root.unmount();
}
