use std::io::Cursor;

use donnatella_render::decode_favicon;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

#[test]
fn ico_favicon_decodes_and_scales_to_tab_size() {
    let mut bytes = Cursor::new(Vec::new());
    let icon = RgbaImage::from_pixel(48, 32, Rgba([230, 10, 25, 255]));
    DynamicImage::ImageRgba8(icon)
        .write_to(&mut bytes, ImageFormat::Ico)
        .unwrap();
    let icon = decode_favicon(bytes.get_ref(), 16).unwrap();
    assert_eq!(icon.natural_size(), (16, 11));
    assert_eq!(&icon.rgba[..4], &[230, 10, 25, 255]);
}

#[test]
fn svg_favicon_rasterizes_at_tab_size() {
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100000" height="50000">
                     <rect width="100000" height="50000" fill="blue" />
                   </svg>"#;
    let icon = decode_favicon(svg, 16).unwrap();
    assert_eq!(icon.natural_size(), (16, 8));
    assert_eq!(&icon.rgba[(16 * 8 - 1) * 4..], &[0, 0, 255, 255]);
}
