use donnatella_render::hydrate_lazy_pictures;

#[test]
fn hydrates_picture_from_noscript_sibling() {
    let html = r#"<!DOCTYPE html><html><body>
<picture class="bg" data-lazy>
  <source srcset="data:image/gif;base64,R0lGODlhAQABAHAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==" media="(min-width:0px)">
  <img src="/real/img.jpg" alt="">
</picture>
<noscript>
<picture>
  <source srcset="/real/small.jpg" media="(max-width: 734px)">
  <source srcset="/real/large.jpg" media="(min-width: 735px)">
  <img src="/real/img.jpg" alt="">
</picture>
</noscript>
<img data-src="/lazy/img.png" alt="">
</body></html>"#;
    let mut doc = donnatella_html::parse_with_scripting(html, donnatella_html::ParserMode::Html5, true);
    let n = hydrate_lazy_pictures(&mut doc);
    assert_eq!(n, 1, "one picture hydrated");
    // The picture now has the noscript sources prepended and no placeholder.
    let picture = doc.get_elements_by_tag_name("picture")[0];
    let children = doc.children(picture);
    let sources: Vec<_> = children.iter().filter(|&&c| doc.element_name(c) == Some("source")).collect();
    assert_eq!(sources.len(), 2, "two hydrated sources: {children:?}");
    let first_srcset = doc.get_attribute(*sources[0], "srcset").unwrap();
    assert!(first_srcset.contains("/real/small.jpg"), "{first_srcset}");
    assert!(!first_srcset.starts_with("data:image/gif"), "placeholder removed");
    // data-src copied to src
    let img = doc.get_elements_by_tag_name("img").into_iter().find(|&n| doc.get_attribute(n, "data-src").is_some()).unwrap();
    assert_eq!(doc.get_attribute(img, "src"), Some("/lazy/img.png"));
    // Idempotent: second run hydrates nothing
    assert_eq!(hydrate_lazy_pictures(&mut doc), 0);
}
