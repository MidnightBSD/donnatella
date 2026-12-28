//! Expose HTML progress bars and meters to assistive technology.

use std::collections::{HashMap, HashSet};

use donnatella_dom::{Document, NodeId};
use donnatella_layout::{BoxNode, BoxTree, Visibility};
use gtk4::accessible::Property;
use gtk4::{AccessibleProperty, AccessibleRole, glib, prelude::*, subclass::prelude::*};

use crate::accessibility::{
    Bounds, aria_hidden, aria_name, aria_reference_text, clean_text, referenced_text,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Progress,
    Meter,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    min: f64,
    max: f64,
    value: f64,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Gauge {
    pub(crate) node: NodeId,
    kind: Kind,
    pub(crate) bounds: Bounds,
    name: String,
    description: String,
    range: Option<Range>,
    value_text: String,
}

impl Gauge {
    pub(crate) fn new(doc: &Document, id: NodeId, bounds: Bounds) -> Option<Self> {
        let (kind, range) = if let Some(progress) = doc.progress(id) {
            (
                Kind::Progress,
                progress.value.map(|value| Range {
                    min: 0.0,
                    max: progress.max,
                    value,
                }),
            )
        } else {
            let meter = doc.meter(id)?;
            (
                Kind::Meter,
                Some(Range {
                    min: meter.min,
                    max: meter.max,
                    value: meter.value,
                }),
            )
        };
        if aria_hidden(doc, id)
            || !doc.dialog_allows_interaction(id)
            || doc
                .get_attribute(id, "role")
                .and_then(|role| role.split_ascii_whitespace().next())
                .is_some_and(|role| matches!(role, "none" | "presentation"))
        {
            return None;
        }
        let name = aria_name(doc, id).or_else(|| {
            let labels = doc
                .labels_for(id)
                .into_iter()
                .map(|label| referenced_text(doc, label, id))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (!labels.is_empty()).then_some(labels)
        });
        let title = doc
            .get_attribute(id, "title")
            .map(clean_text)
            .unwrap_or_default();
        let description = aria_reference_text(doc, id, "aria-describedby")
            .or_else(|| {
                doc.get_attribute(id, "aria-description")
                    .map(clean_text)
                    .filter(|text| !text.is_empty())
            })
            .or_else(|| name.is_some().then(|| title.clone()))
            .unwrap_or_default();
        Some(Self {
            node: id,
            kind,
            bounds,
            name: name.unwrap_or(title),
            description,
            range,
            value_text: doc
                .get_attribute(id, "aria-valuetext")
                .map(clean_text)
                .unwrap_or_default(),
        })
    }
}

pub(crate) fn gauges(doc: &Document, tree: &BoxTree) -> Vec<Gauge> {
    fn visit(doc: &Document, node: &BoxNode, seen: &mut HashSet<NodeId>, output: &mut Vec<Gauge>) {
        if let Some(id) = node.element {
            if node.props.visibility == Visibility::Visible
                && node.width > 0.0
                && node.height > 0.0
                && !seen.contains(&id)
            {
                if let Some(gauge) = Gauge::new(doc, id, node.into()) {
                    seen.insert(id);
                    output.push(gauge);
                    return;
                }
            }
        }
        for child in &node.children {
            visit(doc, child, seen, output);
        }
    }
    let mut output = Vec::new();
    visit(doc, &tree.root, &mut HashSet::new(), &mut output);
    output
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct GaugeProxy;

    #[glib::object_subclass]
    impl ObjectSubclass for GaugeProxy {
        const NAME: &'static str = "DonnatellaGaugeProxy";
        type Type = super::GaugeProxy;
        type ParentType = gtk4::Widget;
        type Interfaces = (gtk4::AccessibleRange,);
    }

    impl ObjectImpl for GaugeProxy {}
    impl WidgetImpl for GaugeProxy {}
    impl AccessibleImpl for GaugeProxy {}
    impl AccessibleRangeImpl for GaugeProxy {
        fn set_current_value(&self, _value: f64) -> bool {
            false
        }
    }
}

glib::wrapper! {
    pub struct GaugeProxy(ObjectSubclass<imp::GaugeProxy>)
        @extends gtk4::Widget, @implements gtk4::Accessible, gtk4::AccessibleRange, gtk4::Buildable, gtk4::ConstraintTarget;
}

pub(crate) struct GaugeWidget {
    pub(crate) widget: GaugeProxy,
    pub(crate) model: Gauge,
}

impl GaugeWidget {
    pub(crate) fn new(model: Gauge) -> Self {
        let role = match model.kind {
            Kind::Progress => AccessibleRole::ProgressBar,
            Kind::Meter => AccessibleRole::Meter,
        };
        let widget: GaugeProxy = glib::Object::builder()
            .property("accessible-role", role)
            .property("can-target", false)
            .property("focusable", false)
            .build();
        widget.update_property(&[Property::ReadOnly(true)]);
        let proxy = Self { widget, model };
        proxy.update_properties(None);
        proxy
    }

    pub(crate) fn update(&mut self, model: Gauge) {
        let previous = std::mem::replace(&mut self.model, model);
        self.update_properties(Some(&previous));
    }

    fn update_properties(&self, previous: Option<&Gauge>) {
        let gauge = &self.model;
        if previous.is_none_or(|old| old.name != gauge.name) {
            self.widget.update_property(&[Property::Label(&gauge.name)]);
        }
        if previous.is_none_or(|old| old.description != gauge.description) {
            self.widget
                .update_property(&[Property::Description(&gauge.description)]);
        }
        if previous.is_none_or(|old| old.value_text != gauge.value_text) {
            if gauge.value_text.is_empty() {
                self.widget.reset_property(AccessibleProperty::ValueText);
            } else {
                self.widget
                    .update_property(&[Property::ValueText(&gauge.value_text)]);
            }
        }
        if previous.is_none_or(|old| old.range != gauge.range) {
            if let Some(range) = gauge.range {
                self.widget.update_property(&[
                    Property::ValueMin(range.min),
                    Property::ValueMax(range.max),
                    Property::ValueNow(range.value),
                ]);
            } else {
                for property in [
                    AccessibleProperty::ValueMin,
                    AccessibleProperty::ValueMax,
                    AccessibleProperty::ValueNow,
                ] {
                    self.widget.reset_property(property);
                }
            }
        }
    }

    pub(crate) fn allocate(&self, origin: [f64; 2]) {
        self.model.bounds.allocate(&self.widget, origin);
    }
}

pub(crate) fn reconcile_gauges(
    parent: &impl IsA<gtk4::Widget>,
    widgets: &mut Vec<GaugeWidget>,
    gauges: Vec<Gauge>,
) -> bool {
    if widgets.iter().map(|widget| &widget.model).eq(&gauges) {
        return false;
    }
    let reordered = !widgets
        .iter()
        .map(|widget| widget.model.node)
        .eq(gauges.iter().map(|gauge| gauge.node));
    let mut old: HashMap<_, _> = std::mem::take(widgets)
        .into_iter()
        .map(|widget| (widget.model.node, widget))
        .collect();
    for model in gauges {
        let widget = if let Some(mut widget) = old.remove(&model.node) {
            widget.update(model);
            widget
        } else {
            GaugeWidget::new(model)
        };
        if reordered {
            widget.widget.insert_before(parent, None::<&gtk4::Widget>);
        }
        widgets.push(widget);
    }
    for widget in old.into_values() {
        widget.widget.unparent();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use donnatella_layout::{MockMetrics, build_and_layout};

    fn models(doc: &Document) -> Vec<Gauge> {
        gauges(doc, &build_and_layout(doc, "", 520.0, &MockMetrics))
    }

    #[test]
    fn exposes_visible_native_gauges_with_resolved_labels_and_ranges() {
        let doc = donnatella_html::parse(
            r#"
            <label for=upload hidden>File <strong>upload</strong></label>
            <label for=upload>Progress</label>
            <progress id=upload value=9 max=8 title='Background task'>Fallback text</progress>
            <span id=signal-name hidden>Signal strength</span>
            <meter id=signal aria-label='Override ignored' aria-labelledby=signal-name
                aria-valuetext='Within range' min=-10 max=15 value=-3 style='appearance:none'></meter>
            <label>Waiting <progress id=waiting>Indeterminate fallback</progress></label>
            <progress aria-label='Hidden' style='visibility:hidden' value=1></progress>
            <meter aria-label='Display none' hidden value=1></meter>
            <div aria-hidden=true><meter aria-label='Hidden ancestor' value=1></meter></div>
            <meter role=presentation aria-label='Presentation' value=1></meter>
        "#,
        );
        let models = models(&doc);
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].name, "File upload Progress");
        assert_eq!(models[0].description, "Background task");
        assert_eq!(
            models[0].range,
            Some(Range {
                min: 0.,
                max: 8.,
                value: 8.
            })
        );
        assert_eq!(models[1].name, "Signal strength");
        assert_eq!(models[1].value_text, "Within range");
        assert_eq!(
            models[1].range,
            Some(Range {
                min: -10.,
                max: 15.,
                value: -3.
            })
        );
        assert_eq!(models[2].name, "Waiting");
        assert_eq!(models[2].range, None);
    }

    #[test]
    #[ignore = "requires a GTK display"]
    fn gtk_gauge_updates_keep_identity_and_reset_indeterminate_values() {
        gtk4::init().unwrap();
        let view = crate::webview::WebView::new();
        let mut doc = donnatella_html::parse(
            "<progress id=p value=3 max=8></progress><meter id=m min=-5 max=5></meter>",
        );
        let progress = doc.get_element_by_id("p").unwrap();
        view.set_accessible_gauges(models(&doc));
        let first = view.first_accessible_child().unwrap();
        assert_eq!(first.accessible_role(), AccessibleRole::ProgressBar);
        assert_eq!(
            first.next_accessible_sibling().unwrap().accessible_role(),
            AccessibleRole::Meter
        );
        assert!(gtk4::test_accessible_has_property(
            &first,
            AccessibleProperty::ValueNow
        ));

        doc.remove_attribute(progress, "value");
        view.set_accessible_gauges(models(&doc));
        assert_eq!(view.first_accessible_child().unwrap(), first);
        assert!(!gtk4::test_accessible_has_property(
            &first,
            AccessibleProperty::ValueNow
        ));
        assert!(!gtk4::test_accessible_has_property(
            &first,
            AccessibleProperty::ValueMax
        ));

        doc.set_attribute(progress, "value", "5");
        view.set_accessible_gauges(models(&doc));
        assert_eq!(view.first_accessible_child().unwrap(), first);
        assert!(gtk4::test_accessible_has_property(
            &first,
            AccessibleProperty::ValueNow
        ));
        view.set_accessible_gauges(Vec::new());
        assert!(view.first_accessible_child().is_none());
    }
}
