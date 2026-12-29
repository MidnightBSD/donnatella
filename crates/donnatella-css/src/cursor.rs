//! CSS cursor values supported by the platform cursor providers.

use crate::{math::parse_number, values::top_level_components, Token, Tokenizer};

const KEYWORDS: &[&str] = &[
    "auto",
    "default",
    "none",
    "context-menu",
    "help",
    "pointer",
    "progress",
    "wait",
    "cell",
    "crosshair",
    "text",
    "vertical-text",
    "alias",
    "copy",
    "move",
    "no-drop",
    "not-allowed",
    "grab",
    "grabbing",
    "e-resize",
    "n-resize",
    "ne-resize",
    "nw-resize",
    "s-resize",
    "se-resize",
    "sw-resize",
    "w-resize",
    "ew-resize",
    "ns-resize",
    "nesw-resize",
    "nwse-resize",
    "col-resize",
    "row-resize",
    "all-scroll",
    "zoom-in",
    "zoom-out",
];

/// One image candidate in preference order.
#[derive(Debug, PartialEq)]
pub struct CursorImage {
    pub url: String,
    pub hotspot: Option<[f64; 2]>,
}

/// Image candidates followed by the required predefined fallback cursor.
#[derive(Debug, PartialEq)]
pub struct CursorValue {
    pub images: Vec<CursorImage>,
    pub fallback: &'static str,
}

impl CursorValue {
    /// Parse predefined cursors and `url()` cursors with optional numeric hotspots.
    pub fn parse(value: &str) -> Option<Self> {
        let tokens = Tokenizer::tokenize(value);
        let tokens = tokens.strip_suffix(&[Token::Eof]).unwrap_or(&tokens);
        let components = top_level_components(tokens)?;
        let (fallback, images) = components.split_last()?;
        let [Token::Ident(keyword)] = &tokens[fallback.clone()] else {
            return None;
        };
        let fallback = KEYWORDS
            .iter()
            .copied()
            .find(|name| name.eq_ignore_ascii_case(keyword))?;
        let mut candidates = Vec::new();
        let mut start = 0;
        for (index, component) in images.iter().enumerate() {
            if matches!(&tokens[component.clone()], [Token::Delim(',')]) {
                let candidate = &images[start..index];
                let url = match candidate.first().map(|range| &tokens[range.clone()])? {
                    [Token::Url(url)] => url.clone(),
                    quoted => quoted_url(quoted)?,
                };
                let hotspot = match &candidate[1..] {
                    [] => None,
                    [x, y] => Some([
                        parse_number(&tokens[x.clone()])?,
                        parse_number(&tokens[y.clone()])?,
                    ]),
                    _ => return None,
                };
                candidates.push(CursorImage { url, hotspot });
                start = index + 1;
            }
        }
        (start == images.len()).then_some(Self {
            images: candidates,
            fallback,
        })
    }

    /// Serialize computed cursor values with quoted URLs and numeric hotspots.
    pub fn to_css(&self, mut resolve_url: impl FnMut(&str) -> String) -> String {
        let mut result = String::new();
        for candidate in &self.images {
            result.push_str("url(");
            result.push_str(&crate::values::tokens_to_string(&[Token::Str(
                resolve_url(&candidate.url),
            )]));
            result.push(')');
            if let Some([x, y]) = candidate.hotspot {
                result.push(' ');
                result.push_str(&crate::values::tokens_to_string(&[
                    Token::Number(x),
                    Token::Number(y),
                ]));
            }
            result.push_str(", ");
        }
        result.push_str(self.fallback);
        result
    }
}

fn quoted_url(tokens: &[Token]) -> Option<String> {
    let mut tokens = tokens
        .iter()
        .filter(|token| !matches!(token, Token::WhiteSpace));
    let (Some(Token::Function(name)), Some(Token::Str(url)), Some(Token::Delim(')')), None) =
        (tokens.next(), tokens.next(), tokens.next(), tokens.next())
    else {
        return None;
    };
    name.eq_ignore_ascii_case("url").then(|| url.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_candidates_keep_url_order_and_hotspot_pairs() {
        let cursor = CursorValue::parse(
            r#"url(data:image/png,encoded), URL("two, path.png") 2.5 -1, url(three.png) calc(2 + 3) 0, PoinTer"#,
        ).unwrap();
        assert_eq!(cursor.fallback, "pointer");
        assert_eq!(
            cursor.images,
            [
                CursorImage {
                    url: "data:image/png,encoded".into(),
                    hotspot: None
                },
                CursorImage {
                    url: "two, path.png".into(),
                    hotspot: Some([2.5, -1.0])
                },
                CursorImage {
                    url: "three.png".into(),
                    hotspot: Some([5.0, 0.0])
                },
            ]
        );
        assert_eq!(CursorValue::parse("vertical-text").unwrap().images.len(), 0);
    }

    #[test]
    fn computed_cursor_quotes_urls_and_serializes_numeric_hotspots() {
        let cursor =
            CursorValue::parse(r#"url(cursor.png) calc(3) 2, url("second image.png"), pointer"#)
                .unwrap();
        assert_eq!(
            cursor.to_css(|url| format!("https://example.test/{url}")),
            r#"url("https://example.test/cursor.png") 3 2, url("https://example.test/second image.png"), pointer"#,
        );
    }

    #[test]
    fn imported_cursor_urls_use_their_stylesheet_base() {
        let sheet = crate::expand_imports(
            "@import 'nested.css';",
            "https://example.test/style/page.css",
            &|base, relative| format!("{base}/{relative}"),
            &|_| Some(r#"area { cursor: url(a.svg), url("b.svg") 1 2, crosshair }"#.into()),
        );
        let sheet = crate::parse_stylesheet(&sheet);
        let crate::Rule::Qualified(rule) = &sheet.rules[0] else {
            panic!("expected imported style rule")
        };
        let css = crate::tokens_to_string(&rule.block[0].value);
        let cursor = CursorValue::parse(&css).unwrap();
        assert_eq!(
            cursor.images[0].url,
            "https://example.test/style/page.css/nested.css/a.svg"
        );
        assert_eq!(
            cursor.images[1].url,
            "https://example.test/style/page.css/nested.css/b.svg"
        );
    }

    #[test]
    fn cursor_images_need_commas_a_keyword_and_either_both_hotspot_values_or_none() {
        for value in [
            "",
            "unknown",
            "url(x)",
            "url(x),",
            "url(x) auto",
            "url(x) 1, auto",
            "url(x) 1px 2, auto",
            "url(x) 1 2 3, auto",
            "url(x),, default",
            "auto, none",
        ] {
            assert!(CursorValue::parse(value).is_none(), "accepted {value:?}");
        }
    }
}
