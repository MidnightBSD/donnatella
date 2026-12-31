//! Find in page over a laid-out tree. With `MockMetrics` every character is
//! 8px wide and a 16px line is 19.2px high.
use donnatella_layout::{build_and_layout, find_text, MockMetrics};

fn find(css: &str, body: &str, query: &str, match_case: bool) -> Vec<Vec<[f64; 4]>> {
    let doc = donnatella_html::parse(body);
    let css = format!("body {{ margin: 0 }} {css}");
    let tree = build_and_layout(&doc, &css, 600.0, &MockMetrics);
    find_text(&tree.root, query, match_case, &MockMetrics).into_iter().map(|found| found.rects).collect()
}

fn x_and_width(found: &[Vec<[f64; 4]>]) -> Vec<Vec<(f64, f64)>> {
    found.iter().map(|rects| rects.iter().map(|rect| (rect[0], rect[2])).collect()).collect()
}

#[test]
fn a_phrase_is_found_across_words_and_inline_elements() {
    let found = find("", "<p>Hello <b>wor</b>ld, hello World</p>", "lo wor", false);
    // "Hel[lo wor]ld, hel[lo Wor]ld": one joined area each
    assert_eq!(x_and_width(&found), [vec![(24.0, 48.0)], vec![(128.0, 48.0)]]);
    assert_eq!(find("", "<p>Hello <b>wor</b>ld, hello World</p>", "lo Wor", true).len(), 1);
    assert_eq!(find("", "<p>Hello</p>", "", false).len(), 0);
    assert_eq!(find("", "<p>Hello</p>", "absent", false).len(), 0);
}

#[test]
fn part_of_a_word_is_marked_and_matches_do_not_overlap() {
    let found = find("", "<p>banana</p>", "ana", false);
    assert_eq!(x_and_width(&found), [vec![(8.0, 24.0)]]);
    assert_eq!(find("", "<p>aaaa</p>", "aa", false).len(), 2);
}

#[test]
fn a_phrase_that_wraps_has_an_area_on_each_line() {
    // 10 characters fit on a line
    let found = find("p { width: 80px }", "<p>one two three four</p>", "two three", false);
    assert_eq!(found.len(), 1);
    let rects = &found[0];
    assert_eq!(rects.len(), 2);
    assert_eq!((rects[0][0], rects[0][2]), (32.0, 24.0));
    assert_eq!((rects[1][0], rects[1][2]), (0.0, 40.0));
    assert!(rects[1][1] > rects[0][1]);
}

#[test]
fn white_space_in_the_query_matches_any_white_space() {
    assert_eq!(find("", "<p>one&nbsp;two</p>", "one  two", false).len(), 1);
    assert_eq!(find("", "<pre>one\ttwo</pre>", "one two", false).len(), 1);
}

#[test]
fn a_phrase_does_not_span_blocks() {
    assert_eq!(find("", "<p>one</p><p>two</p>", "one two", false).len(), 0);
    assert_eq!(find("", "<p>one</p><p>two</p>", "onetwo", false).len(), 0);
    assert_eq!(find("", "<div>one<p>mid</p>two</div>", "one two", false).len(), 0);
    assert_eq!(find("", "<table><tr><td>one</td><td>two</td></tr></table>", "one two", false).len(), 0);
}

#[test]
fn text_that_is_not_painted_is_not_found() {
    assert_eq!(find("", "<p style='display: none'>secret</p>", "secret", false).len(), 0);
    assert_eq!(find("", "<p style='visibility: hidden'>secret</p>", "secret", false).len(), 0);
    let clipped = "<div style='height: 0; overflow: hidden'><p>secret</p></div><p>secret</p>";
    assert_eq!(find("", clipped, "secret", false).len(), 1);
    // a visible child of a hidden parent is painted
    let shown = "<p style='visibility: hidden'>no <span style='visibility: visible'>yes</span></p>";
    assert_eq!(find("", shown, "yes", false).len(), 1);
    assert_eq!(find("", shown, "no", false).len(), 0);
}

#[test]
fn matches_are_in_document_order() {
    let found = find("", "<p>cat</p><p>dog cat</p><ul><li>cat</li></ul>", "CAT", false);
    assert_eq!(found.len(), 3);
    let tops: Vec<f64> = found.iter().map(|rects| rects[0][1]).collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "{tops:?}");
}
