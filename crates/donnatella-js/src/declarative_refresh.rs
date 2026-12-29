//! The HTML shared declarative refresh steps for Refresh headers and meta elements.

use std::time::{Duration, Instant};

use donnatella_dom::{DOCUMENT_NODE, Document, NodeId};
use donnatella_net::Url;

#[derive(Default)]
pub struct DeclarativeRefresh {
    deny_meta: bool,
    loaded: Option<Instant>,
    accepted: bool,
    pending: Option<Pending>,
}

struct Pending {
    url: String,
    observed: Instant,
    delay: Duration,
}

enum Source {
    Header,
    Meta { parsed_before: Option<NodeId> },
}

impl DeclarativeRefresh {
    pub(crate) fn with_meta(allow_meta: bool) -> Self {
        Self { deny_meta: !allow_meta, ..Self::default() }
    }

    pub fn observe_header(&mut self, doc: &Document, header: &str) {
        self.accept(doc, header, Source::Header);
    }

    /// Observe the refresh elements of an already parsed document.
    pub fn observe_document(&mut self, doc: &Document) {
        self.observe_parser_nodes(doc, 0);
    }

    pub(crate) fn observe_subtree(&mut self, doc: &Document, root: NodeId) {
        if self.deny_meta || self.accepted || doc.tree_root(root) != DOCUMENT_NODE {
            return;
        }
        let mut nodes = vec![root];
        while let Some(node) = nodes.pop() {
            self.observe_meta(doc, node);
            if self.accepted {
                return;
            }
            nodes.extend(doc.children(node).iter().rev().copied());
        }
    }

    pub(crate) fn observe_meta(&mut self, doc: &Document, node: NodeId) {
        self.observe_meta_with_base(doc, node, None);
    }

    fn observe_meta_with_base(&mut self, doc: &Document, node: NodeId, parsed_before: Option<NodeId>) {
        if !self.deny_meta && !self.accepted
            && doc.is_html_element(node, "meta")
            && doc.tree_root(node) == DOCUMENT_NODE
            && doc
                .get_attribute(node, "http-equiv")
                .is_some_and(|value| value.eq_ignore_ascii_case("refresh"))
        {
            if let Some(content) = doc.get_attribute(node, "content") {
                self.accept(doc, content, Source::Meta { parsed_before });
            }
        }
    }

    pub(crate) fn observe_parser_nodes(&mut self, doc: &Document, first_node: usize) {
        if self.deny_meta || self.accepted {
            return;
        }
        // A parser segment may have inserted a later base already. The arena
        // IDs of parser-created nodes reflect their creation order.
        for node in first_node as NodeId..doc.node_count() as NodeId {
            self.observe_meta_with_base(doc, node, Some(node));
            if self.accepted {
                break;
            }
        }
    }

    fn accept(&mut self, doc: &Document, input: &str, directive: Source) {
        if self.accepted {
            return;
        }
        let Some((delay, target)) = parse(input) else {
            return;
        };
        let source = doc.url.as_deref().and_then(|url| Url::parse(url).ok());
        let url = match (target, directive) {
            (Some(target), Source::Meta { parsed_before }) => {
                let base = donnatella_render::resolve_document_base_before(doc, source.as_ref(), parsed_before);
                Url::parse_with_base_and_encoding(target, base.as_ref(), doc.character_encoding).ok()
            }
            // The response header is processed before any <base> element.
            (Some(target), Source::Header) => Url::parse_with_base(target, source.as_ref()).ok(),
            (None, _) => source.clone(),
        };
        let Some(url) = url else { return };
        if url.scheme() == "javascript"
            || url.scheme() == "file" && source.is_none_or(|source| source.scheme() != "file")
        {
            return;
        }
        self.accepted = true;
        self.pending = Some(Pending {
            url: url.to_string(),
            observed: Instant::now(),
            delay,
        });
    }

    pub fn document_loaded(&mut self) {
        self.loaded.get_or_insert_with(Instant::now);
    }

    pub fn next_delay(&self) -> Option<Duration> {
        let pending = self.pending.as_ref()?;
        let since = self.loaded?.max(pending.observed);
        Some(pending.delay.saturating_sub(since.elapsed()))
    }

    pub fn take_due(&mut self) -> Option<String> {
        if self.next_delay()?.is_zero() {
            return self.pending.take().map(|pending| pending.url);
        }
        None
    }
}

fn space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ')
}

fn parse(input: &str) -> Option<(Duration, Option<&str>)> {
    let input = input.trim_start_matches(space);
    let digits = input.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 && !input.starts_with('.') {
        return None;
    }
    let seconds = if digits == 0 {
        0
    } else {
        input[..digits].parse().unwrap_or(u64::MAX)
    };
    let delay = Duration::from_secs(seconds);
    let tail = input[digits..].trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if tail.is_empty() {
        return Some((delay, None));
    }
    if !tail.starts_with(|c| space(c) || matches!(c, ';' | ',')) {
        return None;
    }
    let tail = tail.trim_start_matches(space);
    let mut target = tail
        .strip_prefix([';', ','])
        .unwrap_or(tail)
        .trim_start_matches(space);
    if target.is_empty() {
        return Some((delay, None));
    }
    if target
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("url"))
    {
        if let Some(value) = target[3..].trim_start_matches(space).strip_prefix('=') {
            target = value.trim_start_matches(space);
        }
    }
    if let Some(quote @ ('\'' | '"')) = target.chars().next() {
        let rest = &target[quote.len_utf8()..];
        target = rest.split_once(quote).map_or(rest, |(url, _)| url);
    }
    Some((delay, Some(target)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_refresh_syntax() {
        for (input, seconds, target) in [
            (" \t0  ", 0, None),
            ("1.9..5.", 1, None),
            (".9;uRl \t=\t 'foo'ignored", 0, Some("foo")),
            ("0...9,URL=foo", 0, Some("foo")),
            ("1;;url=foo", 1, Some(";url=foo")),
            ("1 url foo", 1, Some("url foo")),
            ("1;url=\"foo", 1, Some("foo")),
            ("1;url=", 1, Some("")),
        ] {
            assert_eq!(
                parse(input),
                Some((Duration::from_secs(seconds), target)),
                "{input:?}"
            );
        }
        for input in ["", "foo", " +1", "-1", "1x;url=foo", "1url=foo", "1e0"] {
            assert_eq!(parse(input), None, "{input:?}");
        }
    }

    #[test]
    fn header_wins_and_uses_response_url() {
        let mut doc = donnatella_html::parse_document(
            r#"<base href="/other/"><meta http-equiv="refresh" content="0; url=meta">"#,
        );
        doc.set_url(Some("https://example.test/path/start".into()));
        let mut refresh = DeclarativeRefresh::default();
        refresh.observe_header(&doc, "0; url=header");
        refresh.observe_document(&doc);
        assert_eq!(refresh.take_due(), None);
        refresh.document_loaded();
        assert_eq!(
            refresh.take_due().as_deref(),
            Some("https://example.test/path/header")
        );
        refresh.observe_document(&doc);
        assert_eq!(refresh.take_due(), None);
    }

    #[test]
    fn meta_refresh_uses_the_document_encoding_for_query_only() {
        for (encoding, query) in [
            ("windows-1252", "%FF"),
            ("windows-1251", "%26%23255%3B"),
            ("UTF-8", "%C3%BF"),
        ] {
            let mut doc = donnatella_html::parse_document(
                r#"<base href="/other/"><meta http-equiv="refresh" content="0; url=ÿ?q=ÿ#ÿ">"#,
            );
            doc.set_url(Some("https://example.test/start".into()));
            doc.character_encoding = encoding;
            let mut refresh = DeclarativeRefresh::default();
            refresh.observe_document(&doc);
            refresh.document_loaded();
            assert_eq!(
                refresh.take_due(),
                Some(format!("https://example.test/other/%C3%BF?q={query}#%C3%BF"))
            );
        }
    }

    #[test]
    fn parser_refresh_keeps_the_base_available_when_the_meta_was_inserted() {
        let markup = r#"<meta http-equiv="refresh" content="0; url=target"><base href="/later/">"#;
        let mut doc = donnatella_html::parse_document(markup);
        doc.set_url(Some("https://example.test/current/start".into()));
        let mut refresh = DeclarativeRefresh::default();
        refresh.observe_document(&doc);
        refresh.document_loaded();
        assert_eq!(refresh.take_due().as_deref(), Some("https://example.test/current/target"));

        let (parser, mut doc) = donnatella_html::ScriptedParser::new(
            r#"<base href="/earlier/"><script>
                document.querySelector('base').remove();
                document.write('<meta http-equiv=refresh content="0;url=target"><base href="/later/">');
            </script>"#,
            donnatella_html::ParserMode::Html5,
        );
        doc.set_url(Some("https://example.test/current/start".into()));
        let mut engine = crate::JsEngine::new(doc).unwrap();
        engine.enable_declarative_refresh(None);
        engine.run_html_parser(parser).unwrap();
        engine.refresh_document_loaded();
        assert_eq!(engine.take_due_refresh().as_deref(), Some("https://example.test/current/target"));
    }

    #[test]
    fn connected_meta_keeps_its_target_after_removal() {
        let mut doc = donnatella_html::parse_document(
            r#"<base href="/other/"><meta http-equiv="refresh" content="0; url=javascript:ignored"><div id="host"></div>"#,
        );
        doc.set_url(Some("https://example.test/start".into()));
        let mut engine = crate::JsEngine::with_storage(doc, None, None).unwrap();
        engine.enable_declarative_refresh(None);
        engine.refresh_document_loaded();
        engine
            .eval(
                r#"
            const ghost = document.createElement('meta');
            ghost.setAttribute('http-equiv', 'refresh');
            ghost.content = '0; url=shadow';
            document.getElementById('host').attachShadow({mode:'open'}).appendChild(ghost);
            const meta = document.createElement('meta');
            document.head.appendChild(meta);
            meta.httpEquiv = 'REFRESH';
            meta.content = '0; url=live';
            document.head.removeChild(meta);
        "#,
            )
            .unwrap();
        assert_eq!(
            engine.take_due_refresh().as_deref(),
            Some("https://example.test/other/live")
        );
        assert_eq!(engine.take_due_refresh(), None);
    }

    #[test]
    fn refresh_waits_for_load_and_for_dynamic_insertion() {
        let now = Instant::now();
        let second_ago = now.checked_sub(Duration::from_secs(1)).unwrap();
        let mut refresh = DeclarativeRefresh {
            deny_meta: false,
            accepted: true,
            loaded: None,
            pending: Some(Pending {
                url: "https://example.test/".into(),
                observed: second_ago,
                delay: Duration::from_secs(1),
            }),
        };
        assert_eq!(refresh.next_delay(), None);
        refresh.document_loaded();
        assert!(refresh.next_delay().is_some_and(|delay| !delay.is_zero()));
        refresh.loaded = Some(second_ago);
        refresh.pending.as_mut().unwrap().observed = now;
        assert!(refresh.next_delay().is_some_and(|delay| !delay.is_zero()));
        refresh.pending.as_mut().unwrap().observed = second_ago;
        assert!(refresh.take_due().is_some());
    }
}
