//! URL policy shared by the backends. A URL from app state reaches an `href` or `src`, so
//! every backend that writes one checks it here first.

/// Whether `url` may be used as an `href` or `src`. Relative URLs, fragments and the `http`,
/// `https`, `mailto` and `tel` schemes are allowed. `javascript:`, `data:`, `vbscript:` and every
/// other scheme are not. Browsers ignore ASCII whitespace and control characters inside a scheme
/// (`java\tscript:` still runs), so those are removed before the check.
pub fn is_safe_url(url: &str) -> bool {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
        .collect();
    match cleaned.find([':', '/', '?', '#']) {
        Some(i) if cleaned.as_bytes()[i] == b':' => matches!(
            cleaned[..i].to_ascii_lowercase().as_str(),
            "http" | "https" | "mailto" | "tel"
        ),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::is_safe_url;

    #[test]
    fn dangerous_schemes_are_refused_even_when_obfuscated() {
        assert!(!is_safe_url("javascript:alert(1)"));
        assert!(!is_safe_url("java\tscript:alert(1)"));
        assert!(!is_safe_url(" JaVaScRiPt:alert(1)"));
        assert!(!is_safe_url("data:text/html,<script>"));
        assert!(!is_safe_url("vbscript:msgbox"));
    }

    #[test]
    fn ordinary_urls_are_allowed() {
        for url in [
            "/about",
            "#top",
            "?q=1",
            "page.html",
            "https://example.com/x",
            "mailto:a@b.c",
            "tel:+1",
        ] {
            assert!(is_safe_url(url), "{url} should be allowed");
        }
    }
}
