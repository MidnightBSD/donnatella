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
            options: donnatella_render::ImageRequestOptions { responsive: true, ..Default::default() },
            url: "https://example.test/folder/large.png".into(),
            density: 2.0,
        }
    );
    let requested = RefCell::new(Vec::new());
    let loaded = load_selected_images(&high_density, &|url| {
        requested.borrow_mut().push(url.to_owned());
        Some(Image::from_rgba(800, 400, Vec::new()))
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

#[test]
fn fitted_picture_paints_in_the_content_box_using_css_natural_size() {
    fn find(node: &donnatella_layout::BoxNode, id: NodeId) -> Option<&donnatella_layout::BoxNode> {
        (node.element == Some(id)).then_some(node)
            .or_else(|| node.children.iter().find_map(|child| find(child, id)))
    }

    let doc = page(
        "<picture><source srcset='photo.png 2x'><img id=photo src=fallback.png></picture>",
    );
    let node = image(&doc, "photo");
    let pixels = (0..12).flat_map(|_| (0..24).flat_map(|x| {
        if x < 12 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }
    })).collect::<Vec<_>>();
    let sources = select_image_sources(&doc, viewport(100.0, 2.0));
    let images = load_selected_images(&sources, &|url| {
        assert!(url.ends_with("/photo.png"));
        Some(Image::from_rgba(24, 12, pixels.clone()))
    });
    let natural = image_intrinsic_sizes(&images, &sources);
    assert_eq!(natural[&node], (12, 6));
    let metrics = donnatella_render::PangoMetrics::new();
    let red = [0, 0, 255, 255];
    let blue = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let black = [0, 0, 0, 255];
    let cases = [
        ("", (3, 3, red), (36, 30, blue)),
        ("object-fit: contain; object-fit: invalid; object-position: bottom right;", (8, 8, green), (36, 30, blue)),
        ("object-fit: cover; object-position: right 50%;", (3, 6, blue), (36, 30, blue)),
        ("object-fit: none; object-position: bottom 1px right 2px;", (25, 35, green), (36, 35, blue)),
        ("object-fit: scale-down; object-position: 20% calc(50% + 2px);", (6, 22, red), (1, 22, green)),
        ("object-fit: fill; object-position: 5px 0;", (3, 3, green), (36, 30, blue)),
    ];
    for (style, first, second) in cases {
        let css = format!("body {{ margin: 0 }} img {{
            display: block; width: 40px; height: 40px; padding: 3px;
            border: 2px solid black; background: lime; {style}
        }}");
        let (tree, markers) = donnatella_render::layout_with_responsive_images(
            &doc, &css, 100.0, None, &metrics, &natural, &Default::default(), &|_| None,
        );
        let target = find(&tree.root, node).unwrap();
        assert_eq!(target.image_content_rect(), Some([5.0, 5.0, 40.0, 40.0]));
        let resources = donnatella_render::ImageResources {
            elements: &images, markers: &markers, posters: &Default::default(), text_ink: None, progress_position: None,
        };
        let mut surface = donnatella_render::render_to_surface_with_resources(
            100, 70, &tree, resources, &metrics,
        ).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let at = |x: usize, y: usize| {
            let start = (y + 5) * stride + (x + 5) * 4;
            &data[start..start + 4]
        };
        assert_eq!(&data[..4], black, "{style}");
        for (x, y, expected) in [first, second] {
            assert_eq!(at(x, y), expected, "{style} at ({x}, {y}), {:?}", target.image_object_style);
        }
    }
}

#[test]
fn svg_picture_uses_the_object_viewport_and_its_own_viewbox_alignment() {
    let doc = page("<picture><source srcset='vector.svg 2x'><img id=photo src=fallback.png></picture>");
    let node = image(&doc, "photo");
    let sources = select_image_sources(&doc, viewport(120.0, 2.0));
    let images = load_selected_images(&sources, &|url| {
        assert!(url.ends_with("/vector.svg"));
        donnatella_render::decode_image(br#"<svg xmlns="http://www.w3.org/2000/svg"
            width="20" height="20" viewBox="0 0 20 20" preserveAspectRatio="xMaxYMin meet">
            <rect width="50%" height="100%" fill="blue"/>
        </svg>"#)
    });
    let natural = image_intrinsic_sizes(&images, &sources);
    assert_eq!(natural[&node], (10, 10));
    let metrics = donnatella_render::PangoMetrics::new();
    let blue = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let cases = [
        ("", (10, 20, green), (70, 20, blue)),
        ("object-fit: cover; object-position: right top;", (15, 20, blue), (70, 20, green)),
        ("object-fit: none; object-position: right top;", (92, 3, blue), (97, 3, green)),
    ];
    for (style, first, second) in cases {
        let css = format!("body {{ margin: 0 }} img {{
            display: block; width: 100px; height: 40px; background: lime; {style}
        }}");
        let (tree, markers) = donnatella_render::layout_with_responsive_images(
            &doc, &css, 120.0, None, &metrics, &natural, &Default::default(), &|_| None,
        );
        let resources = donnatella_render::ImageResources {
            elements: &images, markers: &markers, posters: &Default::default(), text_ink: None, progress_position: None,
        };
        let mut surface = donnatella_render::render_to_surface_with_resources(
            120, 105, &tree, resources, &metrics,
        ).unwrap();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let pixel = |x: usize, y: usize| &data[y * stride + x * 4..y * stride + x * 4 + 4];
        for (x, y, expected) in [first, second] {
            assert_eq!(pixel(x, y), expected, "{style} at ({x}, {y})");
        }
        assert_eq!(pixel(10, 42), [255; 4], "{style} painted beyond the content box");
    }
}
