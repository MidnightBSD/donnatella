use boa_engine::symbol::JsSymbol;

use super::{
    Attribute, Context, Document, ElCap, Finalize, FunctionObjectBuilder, JsData,
    JsNativeError, JsObject, JsResult2, JsString, JsValue, Namespace, NativeFunction, NodeId,
    PropertyDescriptor, Trace, invalidate_image_request, js_string, reflect_url, token_list,
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Interface {
    Html,
    Head,
    Body,
    Title,
    Meta,
    Link,
    Style,
    Script,
    Base,
    Anchor,
    Area,
    Map,
    Div,
    Pre,
    Canvas,
    Image,
    Picture,
    Span,
    Details,
    Dialog,
    Embed,
    Object,
    Param,
    Time,
    Data,
    Mod,
    Quote,
    Hr,
    Br,
    Paragraph,
    Heading,
    IFrame,
    Frame,
    FrameSet,
    OrderedList,
    UnorderedList,
    DefinitionList,
    Menu,
    Directory,
    ListItem,
    Font,
    BaseFont,
    Applet,
    Table,
    TableCaption,
    TableCol,
    TableSection,
    TableRow,
    TableCell,
    Media,
    Audio,
    Video,
    Source,
    Track,
    Form,
    Button,
    Label,
    Fieldset,
    Legend,
    Input,
    Select,
    Option,
    OptGroup,
    Datalist,
    Output,
    Progress,
    Meter,
    SelectedContent,
    Template,
    Slot,
    Marquee,
    /// A tag HTML does not define and no custom element can use.
    Unknown,
    Textarea,
}

impl Interface {
    pub(super) fn for_element(doc: &Document, node: NodeId) -> Option<Self> {
        if doc.element_namespace(node) != Some(&Namespace::Html) {
            return None;
        }
        match doc.element_name(node)? {
            "html" => Some(Self::Html),
            "head" => Some(Self::Head),
            "body" => Some(Self::Body),
            "title" => Some(Self::Title),
            "meta" => Some(Self::Meta),
            "link" => Some(Self::Link),
            "style" => Some(Self::Style),
            "script" => Some(Self::Script),
            "base" => Some(Self::Base),
            "a" => Some(Self::Anchor),
            "area" => Some(Self::Area),
            "map" => Some(Self::Map),
            "div" => Some(Self::Div),
            "pre" | "listing" | "xmp" => Some(Self::Pre),
            "canvas" => Some(Self::Canvas),
            "img" => Some(Self::Image),
            "picture" => Some(Self::Picture),
            "span" => Some(Self::Span),
            "details" => Some(Self::Details),
            "dialog" => Some(Self::Dialog),
            "embed" => Some(Self::Embed),
            "object" => Some(Self::Object),
            "param" => Some(Self::Param),
            "time" => Some(Self::Time),
            "data" => Some(Self::Data),
            "ins" | "del" => Some(Self::Mod),
            "blockquote" | "q" => Some(Self::Quote),
            "hr" => Some(Self::Hr),
            "br" => Some(Self::Br),
            "p" => Some(Self::Paragraph),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Some(Self::Heading),
            "iframe" => Some(Self::IFrame),
            "frame" => Some(Self::Frame),
            "frameset" => Some(Self::FrameSet),
            "ol" => Some(Self::OrderedList),
            "ul" => Some(Self::UnorderedList),
            "dl" => Some(Self::DefinitionList),
            "menu" => Some(Self::Menu),
            "dir" => Some(Self::Directory),
            "li" => Some(Self::ListItem),
            "font" => Some(Self::Font),
            "basefont" if doc.legacy_html_compatibility => Some(Self::BaseFont),
            "applet" if doc.legacy_html_compatibility => Some(Self::Applet),
            "table" => Some(Self::Table),
            "caption" => Some(Self::TableCaption),
            "col" | "colgroup" => Some(Self::TableCol),
            "thead" | "tbody" | "tfoot" => Some(Self::TableSection),
            "tr" => Some(Self::TableRow),
            "td" | "th" => Some(Self::TableCell),
            "audio" => Some(Self::Audio),
            "video" => Some(Self::Video),
            "source" => Some(Self::Source),
            "track" => Some(Self::Track),
            "form" => Some(Self::Form),
            "button" => Some(Self::Button),
            "label" => Some(Self::Label),
            "fieldset" => Some(Self::Fieldset),
            "legend" => Some(Self::Legend),
            "input" => Some(Self::Input),
            "select" => Some(Self::Select),
            "option" => Some(Self::Option),
            "optgroup" => Some(Self::OptGroup),
            "datalist" => Some(Self::Datalist),
            "output" => Some(Self::Output),
            "progress" => Some(Self::Progress),
            "meter" => Some(Self::Meter),
            "selectedcontent" => Some(Self::SelectedContent),
            "template" => Some(Self::Template),
            "slot" => Some(Self::Slot),
            "textarea" => Some(Self::Textarea),
            "marquee" => Some(Self::Marquee),
            "abbr" | "acronym" | "address" | "article" | "aside" | "b" | "bdi" | "bdo" | "big" | "center" | "cite"
            | "code" | "dd" | "dfn" | "dt" | "em" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "i"
            | "kbd" | "basefont" | "main" | "mark" | "nav" | "nobr" | "noembed" | "noframes" | "noscript" | "plaintext"
            | "rb" | "rp" | "rt" | "rtc" | "ruby" | "s" | "samp" | "search" | "section" | "small" | "strike"
            | "strong" | "sub" | "summary" | "sup" | "tt" | "u" | "var" | "wbr" => None,
            // a valid custom element name is an HTMLElement until it is defined
            name if name.contains('-') && name.starts_with(|first: char| first.is_ascii_lowercase())
                && !name.contains(|c: char| c.is_ascii_uppercase()) => None,
            _ => Some(Self::Unknown),
        }
    }

    pub(super) fn prototype(self, ctx: &Context) -> Option<JsObject> {
        ctx.realm().host_defined().get::<Prototypes>()
            .map(|prototypes| prototypes.0[self as usize].clone())
    }
}

#[derive(Trace, Finalize, JsData)]
struct Prototypes([JsObject; Interface::Textarea as usize + 1]);

#[derive(Clone, Copy)]
enum Reflection {
    DomString,
    /// `autocomplete` on a control: the autofill tokens, or "" if they make none.
    Autofill,
    UsvString,
    UsvUrl,
    DomUrl,
    FormActionUrl,
    ButtonType,
    Boolean,
    Unsigned,
    LimitedUnsigned(u32, u32, u32),
    Signed(i32),
    /// "limited long": a non-negative integer, -1 when absent or invalid.
    NonNegative,
    /// "limited unsigned long": positive; setting zero throws.
    Positive(u32),
    /// "limited unsigned long with fallback": setting zero stores the default.
    PositiveFallback(u32),
    UnsignedDefault(u32),
    NullAsEmptyString,
    Enumerated(&'static [&'static str], &'static str),
    EnumeratedDefaults {
        keywords: &'static [&'static str],
        missing: Option<&'static str>,
        empty: &'static str,
        invalid: &'static str,
    },
    TokenList(token_list::Metadata),
}

/// The shared `Node`/`Element`/`HTMLElement` prototype chain, stored in the
/// realm so `element_obj` can root generic elements at `HTMLElement.prototype`
/// and `instanceof` works against the registered constructors.
#[derive(Trace, Finalize, JsData)]
pub(super) struct DomPrototypes {
    pub node: JsObject,
    pub element: JsObject,
    pub html_element: JsObject,
    pub character_data: JsObject,
    pub text: JsObject,
    pub processing_instruction: JsObject,
    pub comment: JsObject,
    pub document_type: JsObject,
}

pub(super) fn install(ctx: &mut Context, cap: &super::Cap, legacy_html_compatibility: bool) -> JsResult2<()> {
    use Reflection::*;
    use boa_engine::builtins::object::OrdinaryObject;
    // Node.prototype <- Element.prototype <- HTMLElement.prototype, so
    // `el instanceof HTMLElement` (and Element/Node) walks the chain.
    let object_proto = ctx.intrinsics().constructors().object().prototype();
    let node_proto = JsObject::from_proto_and_data(object_proto, OrdinaryObject);
    let element_proto = JsObject::from_proto_and_data(node_proto.clone(), OrdinaryObject);
    let check_visibility = FunctionObjectBuilder::new(
        ctx.realm(), NativeFunction::from_fn_ptr(super::geometry::check_visibility),
    ).name(js_string!("checkVisibility")).build();
    element_proto.define_property_or_throw(
        js_string!("checkVisibility"),
        PropertyDescriptor::builder().value(check_visibility).writable(true).configurable(true).build(),
        ctx,
    )?;
    let html_element_proto = JsObject::from_proto_and_data(element_proto.clone(), OrdinaryObject);
    let access_key_label = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(
        |this, _, ctx| {
            let cap = super::element_cap(this, ctx).filter(|cap| {
                cap.host.doc.borrow().element_namespace(cap.node) == Some(&donnatella_dom::Namespace::Html)
            }).ok_or_else(|| JsNativeError::typ().with_message("Invalid HTMLElement receiver"))?;
            let label = cap.host.doc.borrow().access_key(cap.node)
                .map_or_else(String::new, |key| format!("Alt+Shift+{key}"));
            Ok(boa_engine::JsString::from(label).into())
        },
    )).name(js_string!("get accessKeyLabel")).build();
    super::define_accessor(&html_element_proto, "accessKeyLabel", access_key_label.into(), None, ctx)?;
    super::popover::install(&html_element_proto, ctx)?;
    let character_data = JsObject::from_proto_and_data(node_proto.clone(), OrdinaryObject);
    let text = JsObject::from_proto_and_data(character_data.clone(), OrdinaryObject);
    let processing_instruction = JsObject::from_proto_and_data(character_data.clone(), OrdinaryObject);
    let comment = JsObject::from_proto_and_data(character_data.clone(), OrdinaryObject);
    let document_type = JsObject::from_proto_and_data(node_proto.clone(), OrdinaryObject);
    for (name, proto) in [
        ("Node", &node_proto),
        ("DocumentType", &document_type),
        ("CharacterData", &character_data),
        ("Text", &text),
        ("Comment", &comment),
        ("ProcessingInstruction", &processing_instruction),
        ("Element", &element_proto),
        ("HTMLElement", &html_element_proto),
    ] {
        let native = match name {
            "Text" => NativeFunction::from_copy_closure_with_captures(super::text_ctor, cap.clone()),
            "Comment" => NativeFunction::from_copy_closure_with_captures(super::comment_ctor, cap.clone()),
            _ => NativeFunction::from_fn_ptr(|_, _, _| {
                Err(JsNativeError::typ().with_message("Illegal constructor").into())
            }),
        };
        let constructor = FunctionObjectBuilder::new(ctx.realm(), native)
            .name(js_string!(name)).constructor(true).build();
        constructor.define_property_or_throw(
            js_string!("prototype"),
            PropertyDescriptor::builder().value(proto.clone()).build(),
            ctx,
        )?;
        proto.define_property_or_throw(
            js_string!("constructor"),
            PropertyDescriptor::builder()
                .value(constructor.clone())
                .writable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
        proto.define_property_or_throw(
            JsSymbol::to_string_tag(),
            PropertyDescriptor::builder()
                .value(js_string!(name))
                .configurable(true)
                .build(),
            ctx,
        )?;
        let constants: &[(&str, i32)] = match name {
            "Node" => &[
                ("ELEMENT_NODE", 1),
                ("TEXT_NODE", 3),
                ("CDATA_SECTION_NODE", 4),
                ("PROCESSING_INSTRUCTION_NODE", 7),
                ("COMMENT_NODE", 8),
                ("DOCUMENT_NODE", 9),
                ("DOCUMENT_TYPE_NODE", 10),
                ("DOCUMENT_FRAGMENT_NODE", 11),
            ],
            "Element" | "HTMLElement" => &[("ELEMENT_NODE", 1)],
            _ => &[],
        };
        for (k, v) in constants {
            constructor.create_data_property_or_throw(js_string!(*k), JsValue::from(*v), ctx)?;
        }
        ctx.register_global_property(
            js_string!(name),
            constructor,
            Attribute::WRITABLE | Attribute::CONFIGURABLE,
        )?;
    }
    for attribute in ["autofocus", "inert"] {
        let getter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(
            move |this, _, ctx| {
                let cap = super::element_cap(this, ctx).ok_or_else(|| JsNativeError::typ().with_message("Invalid HTMLElement receiver"))?;
                let present = cap.host.doc.borrow().has_attribute(cap.node, attribute);
                Ok(present.into())
            },
        )).name(js_string!(format!("get {attribute}"))).build();
        let setter = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(
            move |this, args, ctx| {
                let cap = super::element_cap(this, ctx).ok_or_else(|| JsNativeError::typ().with_message("Invalid HTMLElement receiver"))?;
                let mut doc = cap.host.doc.borrow_mut();
                if args.first().is_some_and(JsValue::to_boolean) {
                    doc.set_attribute(cap.node, attribute, "");
                } else {
                    doc.remove_attribute(cap.node, attribute);
                }
                cap.host.mark_dirty();
                Ok(JsValue::undefined())
            },
        )).name(js_string!(format!("set {attribute}"))).length(1).build();
        super::define_accessor(&html_element_proto, attribute, getter.into(), Some(setter.into()), ctx)?;
    }
    for &event in ["click", "formdata"].iter().chain(crate::events::HANDLER_EVENTS) {
        let property: &'static str = format!("on{event}").leak();
        let get = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(
            move |this, _, ctx| {
                let cap = super::element_cap(this, ctx)
                    .ok_or_else(|| JsNativeError::typ().with_message("Invalid HTMLElement receiver"))?;
                Ok(cap.host.element_handler_override(cap.node, event)
                    .unwrap_or_else(|| crate::events::attribute_handler(ctx, &cap.host, cap.node, event)))
            },
        )).name(js_string!(format!("get {property}"))).build();
        let set = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_copy_closure(
            move |this, args, ctx| {
                let cap = super::element_cap(this, ctx)
                    .ok_or_else(|| JsNativeError::typ().with_message("Invalid HTMLElement receiver"))?;
                cap.host.set_element_handler(cap.node, event, args.first().cloned().unwrap_or_else(JsValue::null));
                Ok(JsValue::undefined())
            },
        )).name(js_string!(format!("set {property}"))).length(1).build();
        super::define_accessor(&html_element_proto, property, get.into(), Some(set.into()), ctx)?;
    }
    let remove = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, args, ctx| {
        let cap = super::element_cap(this, ctx)
            .filter(|cap| cap.host.doc.borrow().is_element(cap.node))
            .ok_or_else(|| JsNativeError::typ().with_message("Invalid Element receiver"))?;
        let result = super::el_remove(this, args, &cap, ctx);
        super::finish_dom_operation(&cap.host, ctx);
        result
    })).name(js_string!("remove")).build();
    element_proto.define_property_or_throw(js_string!("remove"),
        PropertyDescriptor::builder().value(remove).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    super::install_parent_node_methods(&element_proto, ctx)?;
    super::install_is_connected(&node_proto, ctx)?;
    let target = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, _, ctx| {
        let cap = super::element_cap(this, ctx)
            .ok_or_else(|| JsNativeError::typ().with_message("Expected a ProcessingInstruction"))?;
        let doc = cap.host.doc.borrow();
        match doc.kind(cap.node) {
            donnatella_dom::NodeKind::ProcessingInstruction { target, .. } => Ok(JsString::from(target.as_str()).into()),
            _ => Err(JsNativeError::typ().with_message("Expected a ProcessingInstruction").into()),
        }
    })).name(js_string!("get target")).build();
    super::define_accessor(&processing_instruction, "target", target.into(), None, ctx)?;
    let has_children = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(|this, _, ctx| {
        let node = super::node_location(this, ctx)
            .ok_or_else(|| JsNativeError::typ().with_message("Expected a Node"))?;
        let has_children = !node.host.doc.borrow().children(node.node).is_empty();
        Ok(has_children.into())
    })).name(js_string!("hasChildNodes")).build();
    node_proto.define_property_or_throw(js_string!("hasChildNodes"),
        PropertyDescriptor::builder().value(has_children).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    ctx.realm().host_defined_mut().insert(DomPrototypes {
        node: node_proto,
        element: element_proto,
        html_element: html_element_proto.clone(),
        character_data,
        text,
        processing_instruction,
        comment,
        document_type,
    });
    let prototypes: [JsObject; Interface::Textarea as usize + 1] = std::array::from_fn(|_| {
        JsObject::from_proto_and_data(html_element_proto.clone(), OrdinaryObject)
    });
    for interface in [Interface::Audio, Interface::Video] {
        prototypes[interface as usize].set_prototype(Some(prototypes[Interface::Media as usize].clone()));
    }
    let date_time = ("dateTime", "datetime", DomString);
    let cite = ("cite", "cite", UsvUrl);
    let value = ("value", "value", DomString);
    let media_type = ("type", "type", DomString);
    let media = ("media", "media", DomString);
    let name = ("name", "name", DomString);
    let align = ("align", "align", DomString);
    let width = ("width", "width", DomString);
    let height = ("height", "height", DomString);
    let src = ("src", "src", UsvUrl);
    let scrolling = ("scrolling", "scrolling", DomString);
    let frame_border = ("frameBorder", "frameborder", DomString);
    let long_desc = ("longDesc", "longdesc", UsvUrl);
    let margin_height = ("marginHeight", "marginheight", NullAsEmptyString);
    let margin_width = ("marginWidth", "marginwidth", NullAsEmptyString);
    let compact = ("compact", "compact", Boolean);
    let ch = ("ch", "char", DomString);
    let ch_off = ("chOff", "charoff", DomString);
    let valign = ("vAlign", "valign", DomString);
    let bg_color = ("bgColor", "bgcolor", NullAsEmptyString);
    let form_encodings = &["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];
    let form_methods = &["get", "post", "dialog"];
    let disabled = ("disabled", "disabled", Boolean);
    let form_action = ("formAction", "formaction", FormActionUrl);
    let form_target = ("formTarget", "formtarget", DomString);
    let form_no_validate = ("formNoValidate", "formnovalidate", Boolean);
    let form_enctype = ("formEnctype", "formenctype", EnumeratedDefaults {
        keywords: form_encodings, missing: Some(""), empty: "application/x-www-form-urlencoded", invalid: "application/x-www-form-urlencoded",
    });
    let form_method = ("formMethod", "formmethod", EnumeratedDefaults {
        keywords: form_methods, missing: Some(""), empty: "get", invalid: "get",
    });
    let rel = ("rel", "rel", DomString);
    let hyperlink_rel = ("relList", "rel", TokenList(token_list::HYPERLINK_REL));
    let target = ("target", "target", DomString);
    let download = ("download", "download", DomString);
    let ping = ("ping", "ping", UsvString);
    let coords = ("coords", "coords", DomString);
    let shape = ("shape", "shape", DomString);
    let referrer_policy = ("referrerPolicy", "referrerpolicy", Enumerated(&[
        "no-referrer", "no-referrer-when-downgrade", "origin", "origin-when-cross-origin",
        "same-origin", "strict-origin", "strict-origin-when-cross-origin", "unsafe-url",
    ], ""));
    let cross_origin = ("crossOrigin", "crossorigin", EnumeratedDefaults {
        keywords: &["anonymous", "use-credentials"], missing: None,
        empty: "anonymous", invalid: "anonymous",
    });
    let mut media_constructor = None;
    for (interface, name, attributes) in [
        (Interface::Html, "HTMLHtmlElement", &[("version", "version", DomString)][..]),
        (Interface::Head, "HTMLHeadElement", &[("profile", "profile", DomString)][..]),
        (Interface::Body, "HTMLBodyElement", &[
            bg_color, ("text", "text", NullAsEmptyString), ("link", "link", NullAsEmptyString),
            ("vLink", "vlink", NullAsEmptyString), ("aLink", "alink", NullAsEmptyString),
            ("background", "background", DomString),
        ][..]),
        (Interface::Title, "HTMLTitleElement", &[][..]),
        (Interface::Meta, "HTMLMetaElement", &[
            name, ("httpEquiv", "http-equiv", DomString), ("content", "content", DomString),
            media, ("scheme", "scheme", DomString),
        ][..]),
        (Interface::Link, "HTMLLinkElement", &[
            ("href", "href", UsvUrl), ("rel", "rel", DomString), media, media_type, disabled,
            ("as", "as", Enumerated(&[
                "fetch", "font", "image", "script", "style", "track", "audioworklet",
                "paintworklet", "serviceworker", "sharedworker", "worker",
            ], "")),
            ("imageSrcset", "imagesrcset", UsvString), ("imageSizes", "imagesizes", DomString),
            ("integrity", "integrity", DomString), cross_origin, referrer_policy,
            ("relList", "rel", TokenList(token_list::LINK_REL)),
            ("sizes", "sizes", TokenList(token_list::LINK_SIZES)),
            ("hreflang", "hreflang", DomString), ("target", "target", DomString),
            ("charset", "charset", DomString), ("rev", "rev", DomString),
            ("as", "as", Enumerated(&[
                "fetch", "audio", "document", "embed", "font", "image", "manifest", "object",
                "report", "script", "sharedworker", "style", "track", "video", "worker", "xslt",
            ], "")),
            ("crossOrigin", "crossorigin", EnumeratedDefaults {
                keywords: &["anonymous", "use-credentials"], missing: None, empty: "anonymous", invalid: "anonymous",
            }),
            referrer_policy, ("integrity", "integrity", DomString),
            ("fetchPriority", "fetchpriority", Enumerated(&["high", "low", "auto"], "auto")),
            ("imageSrcset", "imagesrcset", UsvString), ("imageSizes", "imagesizes", DomString),
        ][..]),
        (Interface::Anchor, "HTMLAnchorElement", &[
            target, download, ping, rel, hyperlink_rel, referrer_policy, name, coords, shape,
            ("charset", "charset", DomString), ("rev", "rev", DomString),
            ("hreflang", "hreflang", DomString), media_type,
        ][..]),
        (Interface::Area, "HTMLAreaElement", &[
            target, download, ping, rel, hyperlink_rel, referrer_policy, coords, shape,
            ("alt", "alt", DomString), ("noHref", "nohref", Boolean),
            ("hreflang", "hreflang", DomString), media_type,
        ][..]),
        (Interface::Map, "HTMLMapElement", &[name][..]),
        (Interface::Div, "HTMLDivElement", &[align][..]),
        (Interface::Pre, "HTMLPreElement", &[("width", "width", Signed(0))][..]),
        (Interface::Canvas, "HTMLCanvasElement", &[][..]),
        (Interface::Image, "HTMLImageElement", &[
            src, ("alt", "alt", DomString), ("srcset", "srcset", UsvString),
            ("sizes", "sizes", DomString), ("useMap", "usemap", DomString),
            ("isMap", "ismap", Boolean), ("controls", "controls", Boolean),
            cross_origin,
            referrer_policy,
            ("decoding", "decoding", Enumerated(&["sync", "async", "auto"], "auto")),
            ("loading", "loading", Enumerated(&["eager", "lazy"], "eager")),
            ("fetchPriority", "fetchpriority", Enumerated(&["high", "low", "auto"], "auto")),
            name, ("lowsrc", "lowsrc", UsvUrl), long_desc, align,
            ("hspace", "hspace", Unsigned), ("vspace", "vspace", Unsigned),
            ("border", "border", NullAsEmptyString),
        ][..]),
        (Interface::Picture, "HTMLPictureElement", &[][..]),
        (Interface::Span, "HTMLSpanElement", &[][..]),
        (Interface::Details, "HTMLDetailsElement", &[name, ("open", "open", Boolean)][..]),
        (Interface::Dialog, "HTMLDialogElement", &[("open", "open", Boolean)][..]),
        (Interface::Style, "HTMLStyleElement", &[media, media_type][..]),
        (Interface::Script, "HTMLScriptElement", &[
            src, media_type, ("charset", "charset", DomString), ("language", "language", DomString),
            ("htmlFor", "for", DomString), ("event", "event", DomString),
            ("defer", "defer", Boolean), ("noModule", "nomodule", Boolean),
            ("integrity", "integrity", DomString),
            ("crossOrigin", "crossorigin", EnumeratedDefaults {
                keywords: &["anonymous", "use-credentials"],
                missing: None, empty: "anonymous", invalid: "anonymous",
            }),
            ("referrerPolicy", "referrerpolicy", Enumerated(&[
                "no-referrer", "no-referrer-when-downgrade", "origin", "origin-when-cross-origin",
                "same-origin", "strict-origin", "strict-origin-when-cross-origin", "unsafe-url",
            ], "")),
            ("fetchPriority", "fetchpriority", Enumerated(&["high", "low", "auto"], "auto")),
            ("blocking", "blocking", TokenList(token_list::SCRIPT_BLOCKING)),
        ][..]),

        (Interface::Form, "HTMLFormElement", &[
            name, ("acceptCharset", "accept-charset", DomString), ("action", "action", FormActionUrl),
            ("autocomplete", "autocomplete", Enumerated(&["on", "off"], "on")),
            ("enctype", "enctype", Enumerated(form_encodings, "application/x-www-form-urlencoded")),
            ("encoding", "enctype", Enumerated(form_encodings, "application/x-www-form-urlencoded")),
            ("method", "method", Enumerated(form_methods, "get")),
            ("noValidate", "novalidate", Boolean), ("target", "target", DomString),
        ][..]),
        (Interface::Button, "HTMLButtonElement", &[
            name, disabled, value, ("type", "type", ButtonType),
            form_action, form_target, form_no_validate, form_enctype, form_method,
        ][..]),
        (Interface::Input, "HTMLInputElement", &[
            src, ("alt", "alt", DomString), ("dirName", "dirname", DomString),
            form_action, form_target, form_no_validate, form_enctype, form_method,
            ("alpha", "alpha", Boolean),
            ("colorSpace", "colorspace", Enumerated(&["limited-srgb", "display-p3"], "limited-srgb")),
            ("min", "min", DomString), ("max", "max", DomString), ("pattern", "pattern", DomString),
            ("step", "step", DomString), ("defaultValue", "value", DomString),
            ("accept", "accept", DomString), ("autocomplete", "autocomplete", Autofill),
            ("defaultChecked", "checked", Boolean), ("maxLength", "maxlength", NonNegative),
            ("minLength", "minlength", NonNegative), ("size", "size", Positive(20)),
            ("useMap", "usemap", DomString), ("switch", "switch", Boolean), align,
            ("placeholder", "placeholder", DomString),
            ("type", "type", Enumerated(&[
                "hidden", "text", "search", "tel", "url", "email", "password", "date", "month",
                "week", "time", "datetime-local", "number", "range", "color", "checkbox", "radio",
                "file", "submit", "image", "reset", "button",
            ], "text")),
        ][..]),
        (Interface::Select, "HTMLSelectElement", &[
            name, disabled, ("required", "required", Boolean), ("multiple", "multiple", Boolean),
            ("size", "size", Unsigned), ("autocomplete", "autocomplete", Autofill),
        ][..]),
        (Interface::Option, "HTMLOptionElement", &[
            disabled, ("defaultSelected", "selected", Boolean),
        ][..]),
        (Interface::OptGroup, "HTMLOptGroupElement", &[disabled, ("label", "label", DomString)][..]),
        (Interface::Datalist, "HTMLDataListElement", &[][..]),
        (Interface::Progress, "HTMLProgressElement", &[][..]),
        (Interface::Meter, "HTMLMeterElement", &[][..]),
        (Interface::Output, "HTMLOutputElement", &[
            name, ("htmlFor", "for", TokenList(token_list::OUTPUT_FOR)),
        ][..]),
        (Interface::SelectedContent, "HTMLSelectedContentElement", &[][..]),
        (Interface::Template, "HTMLTemplateElement", &[
            ("shadowRootMode", "shadowrootmode", Enumerated(&["open", "closed"], "")),
            ("shadowRootDelegatesFocus", "shadowrootdelegatesfocus", Boolean),
            ("shadowRootClonable", "shadowrootclonable", Boolean),
            ("shadowRootSerializable", "shadowrootserializable", Boolean),
            ("shadowRootSlotAssignment", "shadowrootslotassignment", Enumerated(&["manual", "named"], "named")),
        ][..]),
        (Interface::Slot, "HTMLSlotElement", &[name][..]),
        (Interface::Unknown, "HTMLUnknownElement", &[][..]),
        (Interface::Textarea, "HTMLTextAreaElement", &[
            name, disabled, ("placeholder", "placeholder", DomString), ("wrap", "wrap", DomString),
            ("dirName", "dirname", DomString), ("autocomplete", "autocomplete", Autofill),
            ("maxLength", "maxlength", NonNegative), ("minLength", "minlength", NonNegative),
            ("cols", "cols", PositiveFallback(20)), ("rows", "rows", PositiveFallback(2)),
            ("required", "required", Boolean), ("readOnly", "readonly", Boolean),
        ][..]),
        (Interface::Label, "HTMLLabelElement", &[("htmlFor", "for", DomString)][..]),
        (Interface::Fieldset, "HTMLFieldSetElement", &[name, disabled][..]),
        (Interface::Legend, "HTMLLegendElement", &[align][..]),
        (Interface::Media, "HTMLMediaElement", &[
            src, ("autoplay", "autoplay", Boolean), ("loop", "loop", Boolean),
            ("controls", "controls", Boolean), ("defaultMuted", "muted", Boolean),
            ("controlsList", "controlslist", TokenList(token_list::MEDIA_CONTROLS)),
            ("loading", "loading", Enumerated(&["eager", "lazy"], "eager")),
            ("preload", "preload", EnumeratedDefaults {
                keywords: &["none", "metadata", "auto"], missing: Some("metadata"), empty: "auto", invalid: "metadata",
            }),
            ("crossOrigin", "crossorigin", EnumeratedDefaults {
                keywords: &["anonymous", "use-credentials"], missing: None, empty: "anonymous", invalid: "anonymous",
            }),
        ][..]),
        (Interface::Audio, "HTMLAudioElement", &[][..]),
        (Interface::Video, "HTMLVideoElement", &[
            ("width", "width", Unsigned), ("height", "height", Unsigned),
            ("poster", "poster", UsvUrl), ("playsInline", "playsinline", Boolean),
        ][..]),
        (Interface::Source, "HTMLSourceElement", &[
            src, media_type, ("srcset", "srcset", DomString), ("sizes", "sizes", DomString),
            ("media", "media", DomString), ("width", "width", Unsigned), ("height", "height", Unsigned),
        ][..]),
        (Interface::Track, "HTMLTrackElement", &[
            src, ("kind", "kind", EnumeratedDefaults {
                keywords: &["subtitles", "captions", "descriptions", "chapters", "metadata"],
                missing: Some("subtitles"), empty: "metadata", invalid: "metadata",
            }),
            ("srclang", "srclang", DomString), ("label", "label", DomString), ("default", "default", Boolean),
        ][..]),
        (Interface::Table, "HTMLTableElement", &[
            align, ("border", "border", DomString), ("frame", "frame", DomString),
            ("rules", "rules", DomString), ("summary", "summary", DomString), width,
            bg_color, ("cellPadding", "cellpadding", NullAsEmptyString),
            ("cellSpacing", "cellspacing", NullAsEmptyString),
        ][..]),
        (Interface::TableCaption, "HTMLTableCaptionElement", &[align][..]),
        (Interface::TableCol, "HTMLTableColElement", &[
            ("span", "span", LimitedUnsigned(1, 1, 1000)), align, ch, ch_off, valign, width,
        ][..]),
        (Interface::TableSection, "HTMLTableSectionElement", &[align, ch, ch_off, valign][..]),
        (Interface::TableRow, "HTMLTableRowElement", &[align, ch, ch_off, valign, bg_color][..]),
        (Interface::TableCell, "HTMLTableCellElement", &[
            ("colSpan", "colspan", LimitedUnsigned(1, 1, 1000)),
            ("rowSpan", "rowspan", LimitedUnsigned(1, 0, 65534)),
            ("headers", "headers", DomString), ("abbr", "abbr", DomString),
            ("scope", "scope", Enumerated(&["row", "col", "rowgroup", "colgroup"], "")),
            align, ("axis", "axis", DomString), height, width, ch, ch_off,
            ("noWrap", "nowrap", Boolean), valign, bg_color,
        ][..]),
        (Interface::Applet, "HTMLAppletElement", &[
            align, ("alt", "alt", DomString), ("archive", "archive", DomString),
            ("code", "code", DomString), ("codeBase", "codebase", DomUrl), height,
            ("hspace", "hspace", Signed(0)), name, ("object", "object", DomString),
            ("vspace", "vspace", Signed(0)), width,
        ][..]),
        (Interface::Font, "HTMLFontElement", &[
            ("color", "color", NullAsEmptyString), ("face", "face", DomString), ("size", "size", DomString),
        ][..]),
        (Interface::BaseFont, "HTMLBaseFontElement", &[
            ("color", "color", DomString), ("face", "face", DomString), ("size", "size", Signed(3)),
        ][..]),
        (
            Interface::Base,
            "HTMLBaseElement",
            &[("href", "href", UsvUrl), ("target", "target", DomString)][..],
        ),
        (
            Interface::Embed,
            "HTMLEmbedElement",
            &[
                ("src", "src", UsvUrl),
                media_type,
                width,
                height,
                align,
                name,
            ][..],
        ),
        (
            Interface::Object,
            "HTMLObjectElement",
            &[
                ("data", "data", UsvUrl),
                media_type,
                name,
                width,
                height,
                align,
                ("archive", "archive", DomString),
                ("code", "code", DomString),
                ("declare", "declare", Boolean),
                ("hspace", "hspace", Unsigned),
                ("standby", "standby", DomString),
                ("vspace", "vspace", Unsigned),
                ("codeBase", "codebase", DomUrl),
                ("codeType", "codetype", DomString),
                ("useMap", "usemap", DomString),
                ("border", "border", NullAsEmptyString),
            ][..],
        ),
        (
            Interface::Param,
            "HTMLParamElement",
            &[
                name,
                value,
                media_type,
                ("valueType", "valuetype", DomString),
            ][..],
        ),
        (Interface::Time, "HTMLTimeElement", &[date_time][..]),
        (Interface::Data, "HTMLDataElement", &[value][..]),
        (Interface::Mod, "HTMLModElement", &[cite, date_time][..]),
        (Interface::Quote, "HTMLQuoteElement", &[cite][..]),
        (
            Interface::Hr,
            "HTMLHRElement",
            &[align, width, ("color", "color", DomString), ("size", "size", DomString), ("noShade", "noshade", Boolean)][..],
        ),
        (Interface::Br, "HTMLBRElement", &[("clear", "clear", DomString)][..]),
        (Interface::Paragraph, "HTMLParagraphElement", &[align][..]),
        (Interface::Heading, "HTMLHeadingElement", &[align][..]),
        (
            Interface::IFrame,
            "HTMLIFrameElement",
            &[
                src, name, width, height, align, scrolling, frame_border, long_desc,
                margin_height, margin_width, ("srcdoc", "srcdoc", DomString),
                ("allow", "allow", DomString), ("allowFullscreen", "allowfullscreen", Boolean),
                ("sandbox", "sandbox", TokenList(token_list::IFRAME_SANDBOX)),
                ("loading", "loading", Enumerated(&["eager", "lazy"], "eager")),
                ("referrerPolicy", "referrerpolicy", Enumerated(&[
                    "", "no-referrer", "no-referrer-when-downgrade", "same-origin",
                    "origin", "strict-origin", "origin-when-cross-origin",
                    "strict-origin-when-cross-origin", "unsafe-url",
                ], "")),
            ][..],
        ),
        (
            Interface::Frame,
            "HTMLFrameElement",
            &[src, name, scrolling, frame_border, long_desc, margin_height, margin_width,
                ("noResize", "noresize", Boolean)][..],
        ),
        (
            Interface::FrameSet,
            "HTMLFrameSetElement",
            &[("rows", "rows", DomString), ("cols", "cols", DomString)][..],
        ),
        (
            Interface::OrderedList,
            "HTMLOListElement",
            &[compact, ("reversed", "reversed", Boolean), ("start", "start", Signed(1)), media_type][..],
        ),
        (Interface::UnorderedList, "HTMLUListElement", &[compact, media_type][..]),
        (Interface::DefinitionList, "HTMLDListElement", &[compact][..]),
        (Interface::Menu, "HTMLMenuElement", &[compact][..]),
        (Interface::Directory, "HTMLDirectoryElement", &[compact][..]),
        (Interface::ListItem, "HTMLLIElement", &[("value", "value", Signed(0)), media_type][..]),
        (Interface::Marquee, "HTMLMarqueeElement", &[
            ("behavior", "behavior", DomString),
            ("bgColor", "bgcolor", DomString),
            ("direction", "direction", DomString),
            height, ("hspace", "hspace", Unsigned), ("scrollAmount", "scrollamount", UnsignedDefault(6)),
            ("scrollDelay", "scrolldelay", UnsignedDefault(85)), ("trueSpeed", "truespeed", Boolean),
            ("vspace", "vspace", Unsigned), width,
        ][..]),
    ] {
        if matches!(interface, Interface::BaseFont | Interface::Applet) && !legacy_html_compatibility {
            continue;
        }
        let prototype = &prototypes[interface as usize];
        if interface == Interface::Button {
            super::command::install(prototype, ctx)?;
        }
        if matches!(interface, Interface::Button | Interface::Input) {
            super::popover::install_invoker(prototype, interface, ctx)?;
        }
        if matches!(interface, Interface::Object | Interface::Embed | Interface::IFrame | Interface::Frame) {
            super::child_document::install(prototype, interface, ctx)?;
        }
        if interface == Interface::Form {
            super::install_form_prototype(prototype, ctx)?;
        } else if interface == Interface::Input {
            super::validation::install_input_prototype(prototype, ctx)?;
            super::input_numeric::install(prototype, ctx)?;
            super::text_selection::install(prototype, interface, ctx)?;
            super::picker::install(prototype, interface, ctx)?;
        } else if interface == Interface::Select {
            super::picker::install(prototype, interface, ctx)?;
            super::selection::install(prototype, interface, ctx)?;
        } else if interface == Interface::Option {
            super::selection::install(prototype, interface, ctx)?;
        } else if interface == Interface::Output {
            super::output::install(prototype, ctx)?;
            super::validation::install_output_prototype(prototype, ctx)?;
        } else if matches!(interface, Interface::Table | Interface::TableSection | Interface::TableRow | Interface::TableCell) {
            super::table::install_prototype(prototype, interface, ctx)?;
        } else if interface == Interface::Datalist {
            install_accessors(prototype, interface, &[("options", super::table::datalist_options, None)], ctx)?;
        } else if matches!(interface, Interface::Progress | Interface::Meter) {
            crate::gauge::install(prototype, interface, ctx)?;
        } else if matches!(interface, Interface::Anchor | Interface::Area) {
            super::hyperlink::install(prototype, interface, ctx)?;
        } else if interface == Interface::Map {
            install_accessors(prototype, interface, &[("areas", super::table::map_areas, None)], ctx)?;
        } else if interface == Interface::Canvas {
            install_canvas(prototype, ctx)?;
        } else if interface == Interface::Image {
            super::install_image_prototype(prototype, ctx)?;
        } else if matches!(interface, Interface::Object | Interface::Embed) {
            super::install_embedded_resource_handlers(prototype, interface, ctx)?;
        } else if interface == Interface::Dialog {
            super::install_dialog_prototype(prototype, ctx)?;
        } else if interface == Interface::Textarea {
            super::textarea::install(prototype, ctx)?;
            super::text_selection::install(prototype, interface, ctx)?;
        } else if interface == Interface::Marquee {
            super::marquee::install(prototype, ctx)?;
        }
        let name = js_string!(name);
        let constructor = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_fn_ptr(|_, _, _| {
                Err(JsNativeError::typ()
                    .with_message("Illegal constructor")
                    .into())
            }),
        )
        .name(name.clone())
        .constructor(true)
        .build();
        if interface == Interface::Script {
            super::script_element::install(prototype, &constructor.clone().into(), ctx)?;
        }
        match interface {
            Interface::Media => media_constructor = Some(constructor.clone()),
            Interface::Audio | Interface::Video => {
                constructor.set_prototype(media_constructor.clone().map(Into::into));
            }
            _ => {}
        }
        constructor.define_property_or_throw(
            js_string!("prototype"),
            PropertyDescriptor::builder()
                .value(prototype.clone())
                .build(),
            ctx,
        )?;
        prototype.define_property_or_throw(
            js_string!("constructor"),
            PropertyDescriptor::builder()
                .value(constructor.clone())
                .writable(true)
                .configurable(true)
                .build(),
            ctx,
        )?;
        prototype.define_property_or_throw(
            JsSymbol::to_string_tag(),
            PropertyDescriptor::builder()
                .value(name.clone())
                .configurable(true)
                .build(),
            ctx,
        )?;
        for &(property, attribute, reflection) in attributes {
            let getter = NativeFunction::from_copy_closure(move |this, _, ctx| {
                let (host, node) = receiver(this, interface, ctx)?;
                if let TokenList(attribute) = reflection {
                    return token_list::cached(&ElCap::new(host, node), attribute, ctx).map(Into::into);
                }
                let doc = host.doc.borrow();
                let value = if interface == Interface::Image {
                    doc.content_attribute(node, attribute)
                } else {
                    doc.get_attribute(node, attribute)
                };
                match reflection {
                    TokenList(_) => unreachable!("token-list getter uses the live wrapper"),
                    UsvUrl | DomUrl => reflect_url(&host, &doc, node, attribute),
                    FormActionUrl if value.is_none_or(str::is_empty) => Ok(JsString::from(
                        if super::node_owner_document_depth(&host, node) != 0 { "about:blank" } else { doc.url.as_deref().unwrap_or("") }
                    ).into()),
                    FormActionUrl => reflect_url(&host, &doc, node, attribute),
                    ButtonType => Ok(js_string!(if doc.is_submit_button(node) {
                        "submit"
                    } else if value.is_some_and(|value| value.eq_ignore_ascii_case("reset")) {
                        "reset"
                    } else {
                        "button"
                    }).into()),
                    Boolean => Ok(value.is_some().into()),
                    Unsigned => Ok(value.and_then(parse_unsigned).unwrap_or(0).into()),
                    LimitedUnsigned(default, min, max) => {
                        let number = value.and_then(parse_unsigned_large).unwrap_or(u64::from(default));
                        let number = if number < u64::from(min) { default } else { number.min(u64::from(max)) as u32 };
                        Ok(number.into())
                    }
                    Signed(default) => Ok(value.and_then(donnatella_dom::parse_html_integer).unwrap_or(default).into()),
                    NonNegative => Ok(value.and_then(donnatella_dom::parse_html_integer).filter(|&n| n >= 0).unwrap_or(-1).into()),
                    Positive(default) | PositiveFallback(default) => Ok(value.and_then(parse_unsigned)
                        .and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0).unwrap_or(default).into()),
                    UnsignedDefault(default) => Ok(value.and_then(parse_unsigned)
                        .and_then(|n| u32::try_from(n).ok()).unwrap_or(default).into()),
                    DomString | NullAsEmptyString | UsvString => Ok(JsString::from(value.unwrap_or("")).into()),
                    Autofill => Ok(JsString::from(autofill_value(value.unwrap_or_default()).as_str()).into()),
                    Enumerated(keywords, fallback) => {
                        let keyword = value.and_then(|value| {
                            keywords.iter().copied().find(|keyword| keyword.eq_ignore_ascii_case(value))
                        }).unwrap_or(fallback);
                        Ok(JsString::from(keyword).into())
                    }
                    EnumeratedDefaults { keywords, missing, empty, invalid } => {
                        let keyword = match value {
                            None => missing,
                            Some("") => Some(empty),
                            Some(value) => Some(keywords.iter().copied()
                                .find(|keyword| keyword.eq_ignore_ascii_case(value)).unwrap_or(invalid)),
                        };
                        Ok(keyword.map_or_else(JsValue::null, |value| JsString::from(value).into()))
                    }
                }
            });
            let setter = NativeFunction::from_copy_closure(move |this, args, ctx| {
                let (host, node) = receiver(this, interface, ctx)?;
                if matches!(reflection, TokenList(_)) {
                    let tokens = this.as_object().expect("validated element receiver")
                        .get(js_string!(property), ctx)?;
                    let tokens = tokens.as_object().ok_or_else(|| {
                        JsNativeError::typ().with_message("Reflected token list is not an object")
                    })?;
                    return token_list::forward_value(&tokens, args, ctx);
                }
                let undefined = JsValue::undefined();
                let input = args.first().unwrap_or(&undefined);
                let protected = (interface == Interface::Script && attribute == "src") || attribute == "srcdoc";
                let value = match reflection {
                    _ if protected => Some(super::trusted_attribute_value(&ElCap::new(host.clone(), node), attribute, input, ctx)?),
                    Boolean => input.to_boolean().then(String::new),
                    Unsigned => {
                        let number = input.to_u32(ctx)?;
                        Some(i32::try_from(number).unwrap_or(0).to_string())
                    }
                    LimitedUnsigned(_, _, _) => Some(input.to_u32(ctx)?.to_string()),
                    Signed(_) => Some(input.to_i32(ctx)?.to_string()),
                    NonNegative => {
                        let number = input.to_i32(ctx)?;
                        if number < 0 {
                            return Err(crate::dom_exception::new_error("IndexSizeError", "The value must not be negative", ctx));
                        }
                        Some(number.to_string())
                    }
                    Positive(default) => {
                        let number = input.to_u32(ctx)?;
                        if number == 0 {
                            return Err(crate::dom_exception::new_error("IndexSizeError", "The value must be positive", ctx));
                        }
                        Some(if number > i32::MAX as u32 { default } else { number }.to_string())
                    }
                    PositiveFallback(default) => {
                        let number = input.to_u32(ctx)?;
                        Some(if number == 0 || number > i32::MAX as u32 { default } else { number }.to_string())
                    }
                    UnsignedDefault(default) => {
                        let number = input.to_u32(ctx)?;
                        Some(if number > i32::MAX as u32 { default } else { number }.to_string())
                    }
                    UsvUrl | UsvString | FormActionUrl => Some(input.to_string(ctx)?.to_std_string_lossy()),
                    NullAsEmptyString if input.is_null() => Some(String::new()),
                    EnumeratedDefaults { missing: None, .. } if input.is_null() || input.is_undefined() => None,
                    _ => Some(input.to_string(ctx)?.to_std_string_escaped()),
                };
                let (host, node) = if protected {
                    let current = receiver(this, interface, ctx)?;
                    if !std::rc::Rc::ptr_eq(&host, &current.0) && current.0.doc.borrow().policy.requires_trusted_types() {
                        return Err(JsNativeError::typ().with_message("Trusted Types target changed during conversion").into());
                    }
                    current
                } else if matches!(interface, Interface::Script | Interface::Image) {
                    receiver(this, interface, ctx)?
                } else {
                    (host, node)
                };
                let track_source = (interface == Interface::Track && attribute == "src").then(|| {
                    let cap = ElCap::new(host.clone(), node);
                    let source = super::text_tracks::loading::attribute_source(&cap, attribute);
                    (cap, source)
                });
                {
                    let mut doc = host.doc.borrow_mut();
                    if let Some(value) = value {
                        if interface == Interface::Image {
                            doc.set_attribute_ns(node, donnatella_dom::Attribute {
                                name: attribute.to_owned(), value, namespace: None, prefix: None,
                            });
                        } else {
                            doc.set_attribute(node, attribute, &value);
                        }
                    } else {
                        doc.remove_attribute(node, attribute);
                    }
                    donnatella_css::color_input_attribute_changed(&mut doc, node, attribute);
                }
                if matches!(attribute, "slot" | "name") {
                    super::shadow::schedule_slot_changes(&host, ctx);
                }
                if matches!(interface, Interface::Source | Interface::Input | Interface::Image) {
                    invalidate_image_request(&ElCap::new(host.clone(), node), attribute);
                }
                if let Some((cap, source)) = track_source {
                    super::text_tracks::loading::source_changed(&cap, source, ctx)?;
                }
                host.observe_refresh_meta(node, attribute);
                host.mark_dirty();
                if interface == Interface::Script && attribute == "src" {
                    crate::script::changed(&host, node, ctx)?;
                }
                Ok(JsValue::undefined())
            });
            let getter = FunctionObjectBuilder::new(ctx.realm(), getter)
                .name(js_string!(format!("get {property}")))
                .build();
            let setter = FunctionObjectBuilder::new(ctx.realm(), setter)
                .name(js_string!(format!("set {property}")))
                .length(1)
                .build();
            prototype.define_property_or_throw(
                js_string!(property),
                PropertyDescriptor::builder()
                    .get(getter)
                    .set(setter)
                    .enumerable(true)
                    .configurable(true)
                    .build(),
                ctx,
            )?;
        }
        let own_state = match interface {
            Interface::Title => Some(("text", NativeFunction::from_fn_ptr(title_text), NativeFunction::from_fn_ptr(set_title_text))),
            Interface::Style => Some(("disabled", NativeFunction::from_fn_ptr(style_disabled), NativeFunction::from_fn_ptr(set_style_disabled))),
            _ => None,
        };
        if let Some((property, get, set)) = own_state {
            let get = FunctionObjectBuilder::new(ctx.realm(), get)
                .name(js_string!(format!("get {property}"))).build();
            let set = FunctionObjectBuilder::new(ctx.realm(), set)
                .name(js_string!(format!("set {property}"))).length(1).build();
            prototype.define_property_or_throw(
                js_string!(property),
                PropertyDescriptor::builder().get(get).set(set).enumerable(true).configurable(true).build(),
                ctx,
            )?;
        }
        ctx.register_global_property(
            name,
            constructor,
            Attribute::WRITABLE | Attribute::CONFIGURABLE,
        )?;
    }
    ctx.realm().host_defined_mut().insert(Prototypes(prototypes));
    Ok(())
}

fn title_text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let (host, node) = receiver(this, Interface::Title, ctx)?;
    let text = host.doc.borrow().child_text_content(node);
    Ok(JsString::from(text).into())
}

fn set_title_text(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    receiver(this, Interface::Title, ctx)?;
    let text = args.first().unwrap_or(&JsValue::undefined()).to_string(ctx)?.to_std_string_escaped();
    let (host, node) = receiver(this, Interface::Title, ctx)?;
    host.doc.borrow_mut().set_text_content(node, &text);
    host.mark_dirty();
    Ok(JsValue::undefined())
}

fn style_disabled(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let (host, node) = receiver(this, Interface::Style, ctx)?;
    let disabled = host.doc.borrow().style_element_disabled(node);
    Ok(disabled.into())
}

fn set_style_disabled(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult2<JsValue> {
    let (host, node) = receiver(this, Interface::Style, ctx)?;
    let disabled = args.first().is_some_and(JsValue::to_boolean);
    host.doc.borrow_mut().set_style_element_disabled(node, disabled);
    host.mark_dirty();
    Ok(JsValue::undefined())
}

pub(super) fn parse_unsigned_large(value: &str) -> Option<u64> {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let value = value.strip_prefix('+').unwrap_or(value);
    let end = value.find(|c: char| !c.is_ascii_digit()).unwrap_or(value.len());
    if end == 0 { return None; }
    Some(value[..end].bytes().fold(0u64, |n, digit| n.saturating_mul(10).saturating_add(u64::from(digit - b'0'))))
}

fn parse_unsigned(value: &str) -> Option<i32> {
    let value = value.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    // "-0" is a valid non-negative integer
    if let Some(digits) = value.strip_prefix('-') {
        let zero = digits.starts_with('0') && !digits.trim_start_matches('0').starts_with(|c: char| c.is_ascii_digit());
        return zero.then_some(0);
    }
    let value = value.strip_prefix('+').unwrap_or(value);
    let end = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    value[..end].parse().ok()
}

pub(super) fn bound_method(interface: Interface, method: super::ElementGetter) -> NativeFunction {
    NativeFunction::from_copy_closure(move |this, args, ctx| {
        let (host, node) = receiver(this, interface, ctx)?;
        let cap = ElCap::new(host, node);
        let result = method(this, args, &cap, ctx);
        super::finish_dom_operation(&cap.current().host, ctx);
        result
    })
}

pub(crate) fn install_accessors(
    prototype: &JsObject,
    interface: Interface,
    attributes: &[(&str, super::ElementGetter, Option<super::ElementGetter>)],
    ctx: &mut Context,
) -> JsResult2<()> {
    for &(name, get, set) in attributes {
        let get = FunctionObjectBuilder::new(ctx.realm(), bound_method(interface, get))
            .name(js_string!(format!("get {name}"))).build();
        let set = set.map(|method| {
            FunctionObjectBuilder::new(ctx.realm(), bound_method(interface, method))
                .name(js_string!(format!("set {name}"))).length(1).build().into()
        });
        super::define_accessor(prototype, name, get.into(), set, ctx)?;
    }
    Ok(())
}

pub(super) fn receiver(
    this: &JsValue,
    interface: Interface,
    ctx: &mut Context,
) -> JsResult2<(std::rc::Rc<crate::DomHost>, NodeId)> {
    if let Some(cap) = super::element_cap(this, ctx) {
        let actual = Interface::for_element(&cap.host.doc.borrow(), cap.node);
        if actual == Some(interface) || (interface == Interface::Media
            && matches!(actual, Some(Interface::Audio | Interface::Video))) {
            return Ok((cap.host.clone(), cap.node));
        }
    }
    Err(JsNativeError::typ()
        .with_message("Invalid HTML element receiver")
        .into())
}

fn install_canvas(prototype: &JsObject, ctx: &mut Context) -> JsResult2<()> {
    use crate::canvas::{self, export};
    install_accessors(prototype, Interface::Canvas, &[
        ("width", canvas::width, Some(canvas::set_width)),
        ("height", canvas::height, Some(canvas::set_height)),
    ], ctx)?;
    for (name, length, method) in [
        ("getContext", 1, canvas::get_context as super::ElementGetter),
        ("transferControlToOffscreen", 0, canvas::offscreen::transfer_control),
        ("toDataURL", 0, export::data_url as super::ElementGetter),
        ("toBlob", 1, export::to_blob as super::ElementGetter),
    ] {
        let function = FunctionObjectBuilder::new(ctx.realm(), bound_method(Interface::Canvas, method))
            .name(js_string!(name)).length(length).build();
        prototype.define_property_or_throw(js_string!(name), PropertyDescriptor::builder()
            .value(function).writable(true).enumerable(true).configurable(true).build(), ctx)?;
    }
    Ok(())
}

/// HTML's "autofill detail tokens": an optional `section-*`, `shipping` or
/// `billing`, a contact type and the field name, optionally before `webauthn`.
fn autofill_value(attribute: &str) -> String {
    const CONTACT: [&str; 9] = [
        "tel", "tel-country-code", "tel-national", "tel-area-code", "tel-local",
        "tel-local-prefix", "tel-local-suffix", "tel-extension", "email",
    ];
    const FIELDS: &str = "name honorific-prefix given-name additional-name family-name honorific-suffix \
        nickname username new-password current-password one-time-code organization-title organization \
        street-address address-line1 address-line2 address-line3 address-level4 address-level3 \
        address-level2 address-level1 country country-name postal-code cc-name cc-given-name \
        cc-additional-name cc-family-name cc-number cc-exp cc-exp-month cc-exp-year cc-csc cc-type \
        transaction-currency transaction-amount language bday bday-day bday-month bday-year sex url photo";
    let lower = attribute.to_ascii_lowercase();
    let mut rest: Vec<&str> = lower.split_ascii_whitespace().collect();
    let joined = rest.join(" ");
    if matches!(joined.as_str(), "on" | "off" | "webauthn") {
        return joined;
    }
    if rest.last() == Some(&"webauthn") {
        rest.pop();
    }
    let Some(field) = rest.pop() else { return String::new() };
    if CONTACT.contains(&field) || field == "impp" {
        if matches!(rest.last(), Some(&("home" | "work" | "mobile" | "fax" | "pager"))) {
            rest.pop();
        }
    } else if !FIELDS.split_ascii_whitespace().any(|known| known == field) {
        return String::new();
    }
    if matches!(rest.last(), Some(&("shipping" | "billing"))) {
        rest.pop();
    }
    if rest.last().is_some_and(|token| token.starts_with("section-")) {
        rest.pop();
    }
    if rest.is_empty() { joined } else { String::new() }
}
