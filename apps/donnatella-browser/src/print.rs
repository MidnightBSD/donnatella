//! Printing the current page.
//!
//! What is printed is the picture the tab shows, scaled to the width of the
//! paper and cut into pages. Cuts are moved up to a blank row of the picture
//! where one is near, so that lines of text are not split.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;

/// How far above the end of a page a cut may move, as a share of the page.
const SEARCH_SHARE: usize = 4;

/// The rows of a picture in which every pixel has the same colour.
fn blank_rows(pixels: &[u8], width: usize, stride: usize) -> Vec<bool> {
    pixels
        .chunks(stride)
        .map(|row| {
            let row = &row[..(width * 4).min(row.len())];
            row.chunks_exact(4).all(|pixel| pixel == &row[..4])
        })
        .collect()
}

/// The first row of each page for a picture of `blank.len()` rows printed
/// `rows_per_page` rows at a time.
fn page_starts(blank: &[bool], rows_per_page: usize) -> Vec<usize> {
    let rows_per_page = rows_per_page.max(1);
    let mut starts = vec![0];
    let mut start = 0;
    while start + rows_per_page < blank.len() {
        let end = start + rows_per_page;
        let earliest = end - rows_per_page / SEARCH_SHARE;
        start = (earliest..=end)
            .rev()
            .find(|&row| row > start && blank[row])
            .unwrap_or(end);
        starts.push(start);
    }
    starts
}

/// A file name, without its extension, for a page printed to a file.
fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':') { ' ' } else { c })
        .collect();
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    let name = name.trim_matches(['.', ' ']);
    if name.is_empty() { "page".to_owned() } else { name.to_owned() }
}

/// Show the print dialog for the picture in `texture`. Returns what to put
/// in the status bar when nothing was sent to a printer.
pub(crate) fn print_page(
    window: &gtk4::ApplicationWindow,
    texture: &gtk4::gdk::Texture,
    title: &str,
) -> Result<(), String> {
    let (width, height) = (texture.width(), texture.height());
    if width <= 0 || height <= 0 {
        return Err("Nothing to print.".to_owned());
    }
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    texture.download(&mut pixels, stride);
    let blank = blank_rows(&pixels, width as usize, stride);
    // The download is premultiplied BGRA: cairo's ARGB32 on this machine.
    let surface = cairo::ImageSurface::create_for_data(pixels, cairo::Format::ARgb32, width, height, stride as i32)
        .map_err(|error| format!("Could not print: {error}"))?;

    let operation = gtk4::PrintOperation::new();
    if !title.trim().is_empty() {
        operation.set_job_name(title.trim());
    }
    operation.set_embed_page_setup(true);
    // "Print to File" otherwise offers output.pdf in the directory the
    // browser was started from.
    let settings = gtk4::PrintSettings::new();
    settings.set("output-basename", Some(&file_name(title)));
    let folder = gtk4::glib::user_special_dir(gtk4::glib::UserDirectory::Documents)
        .filter(|folder| folder.is_dir())
        .or_else(std::env::home_dir);
    if let Some(folder) = folder.as_deref().and_then(|folder| folder.to_str()) {
        settings.set("output-dir", Some(folder));
    }
    operation.set_print_settings(Some(&settings));
    let starts: Rc<RefCell<Vec<usize>>> = Rc::new(RefCell::new(vec![0]));
    operation.connect_begin_print({
        let starts = starts.clone();
        move |operation, context| {
            let scale = context.width() / f64::from(width);
            let rows_per_page = (context.height() / scale).floor().max(1.0) as usize;
            let pages = page_starts(&blank, rows_per_page);
            operation.set_n_pages(pages.len() as i32);
            *starts.borrow_mut() = pages;
        }
    });
    operation.connect_draw_page(move |_, context, page| {
        let starts = starts.borrow();
        let Some(&start) = starts.get(page as usize) else {
            return;
        };
        let end = starts.get(page as usize + 1).copied().unwrap_or(height as usize);
        let scale = context.width() / f64::from(width);
        let cr = context.cairo_context();
        let drawn = cr.save().and_then(|()| {
            cr.rectangle(0.0, 0.0, context.width(), (end - start) as f64 * scale);
            cr.clip();
            cr.scale(scale, scale);
            cr.set_source_surface(&surface, 0.0, -(start as f64))?;
            cr.paint()?;
            cr.restore()
        });
        if let Err(error) = drawn {
            eprintln!("[donnatella] print page {page}: {error}");
        }
    });
    match operation.run(gtk4::PrintOperationAction::PrintDialog, Some(window)) {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("Could not print: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_rows_are_those_of_one_colour() {
        // 3 pixels wide with 4 bytes of padding in each row
        let white = [255u8; 4];
        let black = [0u8, 0, 0, 255];
        let mut pixels = Vec::new();
        for row in [[white, white, white], [white, black, white], [black, black, black]] {
            for pixel in row {
                pixels.extend_from_slice(&pixel);
            }
            pixels.extend_from_slice(&[7, 7, 7, 7]);
        }
        assert_eq!(blank_rows(&pixels, 3, 16), [true, false, true]);
    }

    #[test]
    fn file_names_come_from_the_title() {
        assert_eq!(file_name("  Long Print\tPage "), "Long Print Page");
        assert_eq!(file_name("a/b\\c: d"), "a b c d");
        assert_eq!(file_name("https://example.test/x.html"), "https example.test x.html");
        assert_eq!(file_name("..."), "page");
        assert_eq!(file_name(""), "page");
        assert_eq!(file_name(&"é".repeat(200)).chars().count(), 80);
    }

    #[test]
    fn a_short_picture_is_one_page() {
        assert_eq!(page_starts(&[false; 50], 100), [0]);
        assert_eq!(page_starts(&[false; 100], 100), [0]);
        assert_eq!(page_starts(&[], 100), [0]);
    }

    #[test]
    fn pages_are_cut_at_the_page_height_without_blank_rows() {
        assert_eq!(page_starts(&[false; 250], 100), [0, 100, 200]);
    }

    #[test]
    fn a_cut_moves_up_to_the_nearest_blank_row() {
        let mut blank = [false; 250];
        blank[90] = true;
        blank[80] = true;
        // too far above the end of the first page to be used
        blank[40] = true;
        // the second page ends at row 190
        blank[170] = true;
        assert_eq!(page_starts(&blank, 100), [0, 90, 170]);
    }

    #[test]
    fn a_blank_picture_still_ends() {
        assert_eq!(page_starts(&[true; 250], 100), [0, 100, 200]);
        assert_eq!(page_starts(&[true; 5], 0), [0, 1, 2, 3, 4]);
    }
}
