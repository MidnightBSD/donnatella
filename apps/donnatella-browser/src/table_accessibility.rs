//! Expose painted HTML tables through GTK's accessibility tree.

use std::collections::{HashMap, HashSet};

use donnatella_dom::{Document, Namespace, NodeId, NodeKind};
use donnatella_layout::{BoxKind, BoxNode, BoxTree, Visibility};
use gtk4::accessible::{Property, Relation};
use gtk4::{Accessible, AccessibleRole, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl From<&BoxNode> for Bounds {
    fn from(node: &BoxNode) -> Self {
        Self {
            x: node.x,
            y: node.y,
            width: node.width,
            height: node.height,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CellRole {
    Data,
    RowHeader,
    ColumnHeader,
}

#[derive(Debug, PartialEq)]
struct Cell {
    node: NodeId,
    bounds: Bounds,
    role: CellRole,
    name: String,
    column: usize,
    columns: usize,
    rows: usize,
    headers: Vec<NodeId>,
}

#[derive(Debug, PartialEq)]
struct Row {
    bounds: Bounds,
    cells: Vec<Cell>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Table {
    bounds: Bounds,
    name: String,
    description: String,
    rows: Vec<Row>,
    columns: usize,
}

fn html_name(doc: &Document, node: NodeId) -> Option<&str> {
    if doc.element_namespace(node) == Some(&Namespace::Html) {
        doc.element_name(node)
    } else {
        None
    }
}

fn aria_hidden(doc: &Document, mut node: NodeId) -> bool {
    loop {
        if doc
            .get_attribute(node, "aria-hidden")
            .is_some_and(|value| value.eq_ignore_ascii_case("true"))
        {
            return true;
        }
        let Some(parent) = doc.parent(node) else {
            return false;
        };
        node = parent;
    }
}

fn clean_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('\0', "\u{fffd}")
}

fn label_text(doc: &Document, node: NodeId) -> String {
    fn collect(doc: &Document, node: NodeId, output: &mut String) {
        if matches!(
            html_name(doc, node),
            Some("table" | "script" | "style" | "template")
        ) || doc.has_attribute(node, "hidden")
            || doc
                .get_attribute(node, "aria-hidden")
                .is_some_and(|value| value.eq_ignore_ascii_case("true"))
        {
            return;
        }
        if let NodeKind::Text { data } | NodeKind::Cdata { data } = doc.kind(node) {
            output.push_str(data);
        } else {
            for &child in doc.children(node) {
                collect(doc, child, output);
            }
        }
    }

    let mut text = String::new();
    collect(doc, node, &mut text);
    clean_text(&text)
}

fn aria_name(doc: &Document, node: NodeId) -> Option<String> {
    if let Some(labels) = doc.get_attribute(node, "aria-labelledby") {
        let text = labels
            .split_ascii_whitespace()
            .filter_map(|id| doc.get_element_by_id(id))
            .map(|id| label_text(doc, id))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            return Some(text);
        }
    }
    doc.get_attribute(node, "aria-label")
        .map(clean_text)
        .filter(|text| !text.is_empty())
}

pub(crate) fn tables(doc: &Document, tree: &BoxTree) -> Vec<Table> {
    fn visit(doc: &Document, node: &BoxNode, tables: &mut Vec<Table>) {
        if let Some(id) = node
            .element
            .filter(|&id| html_name(doc, id) == Some("table"))
        {
            let presentation = doc
                .get_attribute(id, "role")
                .and_then(|role| role.split_ascii_whitespace().next())
                .is_some_and(|role| matches!(role, "none" | "presentation"));
            if !presentation
                && node.props.visibility == Visibility::Visible
                && !aria_hidden(doc, id)
            {
                tables.push(table(doc, id, node));
            }
        }
        for child in &node.children {
            visit(doc, child, tables);
        }
    }
    let mut output = Vec::new();
    visit(doc, &tree.root, &mut output);
    output
}

fn table(doc: &Document, id: NodeId, node: &BoxNode) -> Table {
    let name = aria_name(doc, id).unwrap_or_else(|| {
        doc.children(id)
            .iter()
            .find(|&&child| html_name(doc, child) == Some("caption"))
            .map_or_else(String::new, |&caption| label_text(doc, caption))
    });
    let description = doc
        .get_attribute(id, "summary")
        .map_or_else(String::new, clean_text);
    let source_rows: Vec<_> = node
        .children
        .iter()
        .filter(|row| row.kind == BoxKind::TableRow)
        .collect();
    let groups: Vec<_> = source_rows
        .iter()
        .map(|row| row.element.and_then(|id| doc.parent(id)))
        .collect();
    let mut rows = Vec::new();
    let mut occupied = Vec::<usize>::new();
    let mut group_end = 0;

    for (index, row) in source_rows.iter().enumerate() {
        if index == group_end {
            group_end = index
                + groups[index..]
                    .iter()
                    .take_while(|group| **group == groups[index])
                    .count();
        }
        let mut next_column = 0;
        let mut cells = Vec::new();
        let header_only = !row.children.iter().any(|cell| {
            cell.element
                .is_some_and(|node| html_name(doc, node) == Some("td"))
        });
        for cell in &row.children {
            while occupied.get(next_column).is_some_and(|&end| index < end) {
                next_column += 1;
            }
            let columns = cell.colspan.max(1);
            let rows = if cell.rowspan == 0 {
                group_end - index
            } else {
                cell.rowspan.min(group_end - index)
            };
            let end = next_column + columns;
            occupied.resize(occupied.len().max(end), 0);
            for limit in &mut occupied[next_column..end] {
                *limit = (*limit).max(index + rows);
            }
            if let Some(cell_id) = cell
                .element
                .filter(|&id| matches!(html_name(doc, id), Some("td" | "th")))
            {
                if cell.props.visibility == Visibility::Visible
                    && !cell.table_cell_fully_collapsed
                    && !aria_hidden(doc, cell_id)
                {
                    let role = if html_name(doc, cell_id) == Some("th") {
                        match doc
                            .get_attribute(cell_id, "scope")
                            .map(str::to_ascii_lowercase)
                            .as_deref()
                        {
                            Some("row" | "rowgroup") => CellRole::RowHeader,
                            Some("col" | "colgroup") => CellRole::ColumnHeader,
                            _ if header_only
                                || groups[index]
                                    .is_some_and(|id| html_name(doc, id) == Some("thead")) =>
                            {
                                CellRole::ColumnHeader
                            }
                            _ => CellRole::RowHeader,
                        }
                    } else {
                        CellRole::Data
                    };
                    cells.push(Cell {
                        node: cell_id,
                        bounds: cell.into(),
                        role,
                        name: aria_name(doc, cell_id).unwrap_or_else(|| label_text(doc, cell_id)),
                        column: next_column,
                        columns,
                        rows,
                        headers: Vec::new(),
                    });
                }
            }
            next_column = end;
        }
        rows.push(Row {
            bounds: (*row).into(),
            cells,
        });
    }

    let column_groups = column_group_ends(doc, id);
    associate_headers(doc, &mut rows, &groups, &column_groups);
    Table {
        bounds: node.into(),
        name,
        description,
        rows,
        columns: occupied
            .len()
            .max(column_groups.last().copied().unwrap_or(0)),
    }
}

fn column_group_ends(doc: &Document, table: NodeId) -> Vec<usize> {
    let span = |node| {
        let value = doc.get_attribute(node, "span").unwrap_or("").trim_start();
        let value = value.strip_prefix('+').unwrap_or(value);
        value
            .bytes()
            .take_while(u8::is_ascii_digit)
            .fold(0usize, |span, digit| {
                (span * 10 + usize::from(digit - b'0')).min(1000)
            })
            .max(1)
    };
    let mut ends = Vec::new();
    let mut end = 0;
    for &group in doc.children(table) {
        if html_name(doc, group) != Some("colgroup") {
            continue;
        }
        let columns: usize = doc
            .children(group)
            .iter()
            .filter(|&&child| html_name(doc, child) == Some("col"))
            .map(|&column| span(column))
            .sum();
        end += if columns == 0 { span(group) } else { columns };
        ends.push(end);
    }
    ends
}

fn has_cell_content(doc: &Document, node: NodeId) -> bool {
    doc.children(node)
        .iter()
        .any(|&child| match doc.kind(child) {
            NodeKind::Element { .. } => true,
            NodeKind::Text { data } | NodeKind::Cdata { data } => data
                .bytes()
                .any(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)),
            _ => false,
        })
}

#[derive(Clone, Copy)]
struct Header {
    node: NodeId,
    row: usize,
    column: usize,
}

fn associate_headers(
    doc: &Document,
    rows: &mut [Row],
    groups: &[Option<NodeId>],
    column_groups: &[usize],
) {
    // Index candidates by the tracks they cover so ordinary cells only visit
    // headers from their own rows, columns, and groups.
    let mut row_headers = HashMap::<usize, Vec<Header>>::new();
    let mut row_group_headers = HashMap::<NodeId, Vec<Header>>::new();
    let mut column_headers = HashMap::<usize, Vec<Header>>::new();
    let mut column_group_headers = HashMap::<usize, Vec<Header>>::new();
    let mut nonempty = HashSet::new();
    let column_group = |column| {
        let index = column_groups.partition_point(|&end| end <= column);
        (index < column_groups.len()).then_some(index)
    };

    for (index, row) in rows.iter().enumerate() {
        for cell in &row.cells {
            if !has_cell_content(doc, cell.node) {
                continue;
            }
            nonempty.insert(cell.node);
            let header = Header {
                node: cell.node,
                row: index,
                column: cell.column,
            };
            let scope = doc.get_attribute(cell.node, "scope").unwrap_or("");
            match cell.role {
                CellRole::RowHeader if scope.eq_ignore_ascii_case("rowgroup") => {
                    if let Some(group) = groups[index].filter(|&id| {
                        matches!(html_name(doc, id), Some("thead" | "tbody" | "tfoot"))
                    }) {
                        row_group_headers.entry(group).or_default().push(header);
                    }
                }
                CellRole::RowHeader => {
                    for row in index..index + cell.rows {
                        row_headers.entry(row).or_default().push(header);
                    }
                }
                CellRole::ColumnHeader if scope.eq_ignore_ascii_case("colgroup") => {
                    if let Some(group) = column_group(cell.column) {
                        column_group_headers.entry(group).or_default().push(header);
                    }
                }
                CellRole::ColumnHeader => {
                    for col in cell.column..cell.column + cell.columns {
                        column_headers.entry(col).or_default().push(header);
                    }
                }
                CellRole::Data => {}
            }
        }
    }

    let mut id_cache = HashMap::new();
    for (index, row) in rows.iter_mut().enumerate() {
        for cell in &mut row.cells {
            let mut seen = HashSet::new();
            let mut add = |node| {
                if node != cell.node && seen.insert(node) {
                    cell.headers.push(node);
                }
            };
            if let Some(names) = doc.get_attribute(cell.node, "headers") {
                for name in names.split_ascii_whitespace() {
                    let target = id_cache
                        .entry(name)
                        .or_insert_with(|| doc.get_element_by_id(name));
                    if let Some(node) = target.filter(|node| nonempty.contains(node)) {
                        add(node);
                    }
                }
                continue;
            }

            for col in cell.column..cell.column + cell.columns {
                if let Some(headers) = column_headers.get(&col) {
                    for header in headers.iter().take_while(|header| header.row < index) {
                        add(header.node);
                    }
                }
            }
            for row in index..index + cell.rows {
                if let Some(headers) = row_headers.get(&row) {
                    for header in headers.iter().filter(|header| header.column < cell.column) {
                        add(header.node);
                    }
                }
            }
            let row_group = groups[index].and_then(|id| row_group_headers.get(&id));
            let col_group = column_group(cell.column).and_then(|id| column_group_headers.get(&id));
            for header in [row_group, col_group]
                .into_iter()
                .flatten()
                .flat_map(|headers| headers.iter())
            {
                if header.column < cell.column + cell.columns && header.row < index + cell.rows {
                    add(header.node);
                }
            }
        }
    }
}

pub(crate) struct TableWidget {
    widget: gtk4::Fixed,
    bounds: Bounds,
}

impl TableWidget {
    pub(crate) fn new(table: &Table) -> Self {
        let widget = fixed(AccessibleRole::Table);
        widget.update_property(&[
            Property::Label(&table.name),
            Property::Description(&table.description),
        ]);
        widget.update_relation(&[
            Relation::RowCount(count(table.rows.len())),
            Relation::ColCount(count(table.columns)),
        ]);
        let mut widgets = HashMap::<NodeId, gtk4::Fixed>::new();
        for (index, row) in table.rows.iter().enumerate() {
            if row.cells.is_empty() {
                continue;
            }
            let row_widget = fixed(AccessibleRole::Row);
            put(&widget, &row_widget, row.bounds, table.bounds);
            row_widget.update_relation(&[Relation::RowIndex(count(index + 1))]);
            for cell in &row.cells {
                let role = match cell.role {
                    CellRole::Data => AccessibleRole::Cell,
                    CellRole::RowHeader => AccessibleRole::RowHeader,
                    CellRole::ColumnHeader => AccessibleRole::ColumnHeader,
                };
                let cell_widget = fixed(role);
                put(&row_widget, &cell_widget, cell.bounds, row.bounds);
                cell_widget.update_property(&[Property::Label(&cell.name)]);
                cell_widget.update_relation(&[
                    Relation::RowIndex(count(index + 1)),
                    Relation::RowSpan(count(cell.rows)),
                    Relation::ColIndex(count(cell.column + 1)),
                    Relation::ColSpan(count(cell.columns)),
                ]);
                widgets.insert(cell.node, cell_widget);
            }
        }
        for cell in table.rows.iter().flat_map(|row| &row.cells) {
            let refs: Vec<&Accessible> = cell
                .headers
                .iter()
                .filter_map(|id| widgets.get(id))
                .map(|widget| widget.upcast_ref())
                .collect();
            if !refs.is_empty() {
                widgets[&cell.node].update_relation(&[Relation::DescribedBy(&refs)]);
            }
        }
        Self {
            widget,
            bounds: table.bounds,
        }
    }

    pub(crate) fn parent(&self, parent: &impl IsA<gtk4::Widget>) {
        self.widget.set_parent(parent);
    }

    pub(crate) fn allocate(&self) {
        let bounds = self.bounds;
        let offset = gtk4::graphene::Point::new(bounds.x as f32, bounds.y as f32);
        self.widget.allocate(
            pixel_size(bounds.width),
            pixel_size(bounds.height),
            -1,
            Some(gtk4::gsk::Transform::new().translate(&offset)),
        );
    }

    pub(crate) fn unparent(self) {
        self.widget.unparent();
    }
}

fn fixed(role: AccessibleRole) -> gtk4::Fixed {
    gtk4::Fixed::builder()
        .accessible_role(role)
        .can_target(false)
        .focusable(false)
        .build()
}

fn count(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn pixel_size(value: f64) -> i32 {
    value.ceil().max(1.0) as i32
}

fn put(parent: &gtk4::Fixed, widget: &gtk4::Fixed, bounds: Bounds, origin: Bounds) {
    widget.set_size_request(pixel_size(bounds.width), pixel_size(bounds.height));
    parent.put(widget, bounds.x - origin.x, bounds.y - origin.y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use donnatella_layout::{MockMetrics, build_and_layout};

    fn example() -> Vec<Table> {
        let doc = donnatella_html::parse(
            "<table summary='Recorded scores'><caption>Scores</caption>
               <thead><tr><th scope=col>Player</th><th id=points scope=col>Points</th></tr></thead>
               <tbody><tr><th id=ada scope=row rowspan=0>Ada</th><td headers='points ada'>8</td></tr>
                      <tr><td>9</td></tr></tbody>
             </table>
             <table role=presentation><tr><td>Layout only</td></tr></table>
             <div aria-hidden=true><table><tr><td>Hidden</td></tr></table></div>",
        );
        tables(&doc, &build_and_layout(&doc, "", 500.0, &MockMetrics))
    }

    #[test]
    fn maps_table_caption_span_and_header_associations() {
        let tables = example();
        assert_eq!(tables.len(), 1);
        let table = &tables[0];
        assert_eq!(
            (&*table.name, &*table.description, table.columns),
            ("Scores", "Recorded scores", 2)
        );
        assert_eq!(table.rows.len(), 3);
        let points = &table.rows[0].cells[1];
        let ada = &table.rows[1].cells[0];
        assert_eq!(points.role, CellRole::ColumnHeader);
        assert_eq!((ada.role, ada.rows), (CellRole::RowHeader, 2));
        for row in &table.rows[1..] {
            let score = row.cells.last().unwrap();
            assert_eq!(score.column, 1);
            assert_eq!(score.headers, [points.node, ada.node]);
        }
    }

    #[test]
    fn associates_group_headers_and_uses_first_document_id() {
        let doc = donnatella_html::parse(
            "<div id=duplicate></div>
             <table>
               <colgroup span=1></colgroup>
               <colgroup><col span=2></colgroup>
               <thead><tr><td></td><th id=group scope=colgroup>Time</th><td></td></tr></thead>
               <tbody>
                 <tr><th id=station scope=rowgroup rowspan=2>Station</th>
                     <td>morning</td><td>night</td></tr>
                 <tr><td id=duplicate>10</td><th id=explicit scope=col headers='duplicate group explicit group'>11</th></tr>
               </tbody>
               <tbody><tr><td>next station</td><td>15</td><td>20</td></tr></tbody>
             </table>",
        );
        let models = tables(&doc, &build_and_layout(&doc, "", 500.0, &MockMetrics));
        let table = &models[0];
        let group = table.rows[0].cells[1].node;
        let station = table.rows[1].cells[0].node;
        assert_eq!(table.columns, 3);
        for morning_or_night in &table.rows[1].cells[1..] {
            assert_eq!(morning_or_night.headers, [station, group]);
        }
        assert_eq!(table.rows[2].cells[1].headers, [group]);
        assert!(table.rows[3].cells[0].headers.is_empty());
        assert_eq!(table.rows[3].cells[1].headers, [group]);
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn gtk_accessibility_tree_exposes_rows_and_cells() {
        gtk4::init().unwrap();
        let webview = crate::webview::WebView::new();
        webview.set_accessible_tables(example());
        let table = webview.first_accessible_child().unwrap();
        assert_eq!(table.accessible_role(), AccessibleRole::Table);
        let row = table.first_accessible_child().unwrap();
        assert_eq!(row.accessible_role(), AccessibleRole::Row);
        let header = row.first_accessible_child().unwrap();
        assert_eq!(header.accessible_role(), AccessibleRole::ColumnHeader);
        let body = row.next_accessible_sibling().unwrap();
        let row_header = body.first_accessible_child().unwrap();
        assert_eq!(row_header.accessible_role(), AccessibleRole::RowHeader);
        let cell = row_header.next_accessible_sibling().unwrap();
        assert_eq!(cell.accessible_role(), AccessibleRole::Cell);
        assert!(gtk4::test_accessible_has_relation(
            &cell,
            gtk4::AccessibleRelation::DescribedBy,
        ));
        webview.set_accessible_tables(Vec::new());
        assert!(webview.first_accessible_child().is_none());
    }
}
