use std::cell::RefCell;

use donnatella_dom::{Document, NodeId};
use donnatella_render::{
    Image, ImageViewport, SelectedImage, image_intrinsic_sizes, load_selected_images,
    select_image_sources, select_images_for_layout,
};

fn page(html: &str) -> Document {
    let mut doc = donnatella_html::parse(html);
    doc.url = Some("https://example.test/folder/page.html".into());
    doc
}

fn viewport(width: f64, device_pixel_ratio: f64) -> ImageViewport {
    ImageViewport {
        width,
        height: Some(640.0),
        device_pixel_ratio,
    }
}

fn image(doc: &Document, name: &str) -> NodeId {
    doc.get_element_by_id(name).unwrap()
}

#[test]
fn picture_uses_the_first_matching_supported_source_before_img() {
    let doc = page(
        "<base href=/assets/><picture>
           <source type=image/avif srcset=unsupported.avif>
           <source media='(min-width: 600px)' srcset=large.png>
           <source srcset='editorial.png 1x, editorial-high.png 2x'>
           <img id=art src=fallback.png>
           <source srcset=late.png>
         </picture>
         <picture><img id=early src=early.png><source srcset=late.png></picture>",
    );
    let art = image(&doc, "art");
    let early = image(&doc, "early");
    let narrow = select_image_sources(&doc, viewport(500.0, 2.0));
    assert_eq!(
        narrow[&art].url,
        "https://example.test/assets/editorial-high.png"
    );
    assert_eq!(narrow[&early].url, "https://example.test/assets/early.png");
    let wide = select_image_sources(&doc, viewport(600.0, 2.0));
    assert_eq!(wide[&art].url, "https://example.test/assets/large.png");
}

#[test]
fn sizes_and_pixel_ratio_select_candidates_without_fetching_fallbacks() {
    let doc = page(
        "<img id=art src=fallback.png sizes='(max-width: 500px) calc(50vw - 25px), 400px'
              srcset='small.png 200w, medium.png 400w, large.png 800w'>",
    );
    let id = image(&doc, "art");
    let narrow = select_image_sources(&doc, viewport(450.0, 1.0));
    assert_eq!(narrow[&id].url, "https://example.test/folder/small.png");
    let high_density = select_image_sources(&doc, viewport(620.0, 2.0));
    assert_eq!(
        high_density[&id],
        SelectedImage {
            url: "https://example.test/folder/large.png".into(),
            density: 2.0,
        }
    );
    let requested = RefCell::new(Vec::new());
    let loaded = load_selected_images(&high_density, &|url| {
        requested.borrow_mut().push(url.to_owned());
        Some(Image {
            width: 800,
            height: 400,
            rgba: Vec::new().into(),
        })
    });
    assert_eq!(
        &*requested.borrow(),
        &["https://example.test/folder/large.png"]
    );
    assert_eq!(loaded[&id].natural_size(), (800, 400));
    assert_eq!(
        image_intrinsic_sizes(&loaded, &high_density)[&id],
        (400, 200)
    );
}

#[test]
fn src_supplies_only_a_missing_default_density_candidate() {
    let doc = page(
        "<img id=density src=default.png srcset='high.png 2x'>
         <img id=explicit src=default.png srcset='override.png 1x, other.png 1x'>
         <img id=ignored src=default.png srcset='small.png 200w'>",
    );
    let request = select_image_sources(&doc, viewport(500.0, 1.0));
    assert!(
        request[&image(&doc, "density")]
            .url
            .ends_with("/default.png")
    );
    assert!(
        request[&image(&doc, "explicit")]
            .url
            .ends_with("/override.png")
    );
    assert!(request[&image(&doc, "ignored")].url.ends_with("/small.png"));
}

#[test]
fn data_url_commas_and_invalid_descriptors_follow_the_candidate_boundaries() {
    let doc = page(
        "<img id=data srcset='broken.png 1x 2x, data:image/svg+xml;base64,PHN2Zz4= 1x'>
         <img id=invalid srcset='broken.png é, broken.png 1x 1h, safe.png 1x'>
         <img id=parentheses srcset='bad.png ((( , swallowed.png 1x, ), good.png'>",
    );
    let request = select_image_sources(&doc, viewport(500.0, 1.0));
    assert_eq!(
        request[&image(&doc, "data")].url,
        "data:image/svg+xml;base64,PHN2Zz4="
    );
    assert!(request[&image(&doc, "invalid")].url.ends_with("/safe.png"));
    assert!(
        request[&image(&doc, "parentheses")]
            .url
            .ends_with("/good.png")
    );
}

#[test]
fn auto_sizes_use_layout_and_the_selected_picture_sizes_list() {
    let doc = page(
        "<div style='width: 80px'>
           <img id=percent loading=lazy sizes=auto style='width: 50%'
                srcset='small.png 50w, medium.png 300w, large.png 1000w'>
           <img id=default loading=lazy sizes=AUTO
                srcset='small.png 50w, medium.png 300w, large.png 1000w'>
           <img id=calc loading=lazy sizes=auto style='width: calc(25px + 20px - 5px)'
                srcset='small.png 50w, medium.png 300w, large.png 1000w'>
           <img id=override loading=lazy sizes=auto style='contain-intrinsic-size: 40px 10px'
                srcset='small.png 50w, medium.png 300w, large.png 1000w'>
           <img id=eager sizes='auto, 10px' width=300
                srcset='small.png 50w, medium.png 300w, large.png 1000w'>
           <img id=hidden loading=lazy sizes='auto, 300px' width=10 style='display: none'
                srcset='small.png 50w, medium.png 300w, large.png 1000w'>
           <picture>
             <source sizes='(min-width: 0px) auto, 300px'
                     srcset='small.png 50w, medium.png 300w, large.png 1000w'>
             <img id=invalid loading=lazy sizes=auto width=10>
           </picture>
           <picture>
             <source srcset='small.png 50w, medium.png 300w, large.png 1000w'>
             <img id=omitted loading=lazy sizes=auto width=10>
           </picture>
         </div>",
    );
    let sources = select_images_for_layout(
        &doc, "", viewport(800.0, 1.0), &donnatella_layout::MockMetrics,
    );
    for (id, expected, density) in [
        ("percent", "/small.png", 1.25),
        ("default", "/medium.png", 1.0),
        ("calc", "/small.png", 1.25),
        ("override", "/small.png", 1.25),
        ("eager", "/small.png", 5.0),
        ("hidden", "/medium.png", 1.0),
        ("invalid", "/medium.png", 1.0),
        ("omitted", "/small.png", 5.0),
    ] {
        let source = &sources[&image(&doc, id)];
        assert!(source.url.ends_with(expected), "{id}: {}", source.url);
        assert_eq!(source.density, density, "{id}");
    }
}
