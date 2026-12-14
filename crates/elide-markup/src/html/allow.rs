//! The HTML allowlist: the elements and attributes a browser renders, and
//! what it never displays.
//!
//! It covers the SVG and MathML a page embeds, and says what anything else is
//! recorded as when the rebuild leaves it out.
//!
//! Element and attribute names are compared lowercased, as a browser matches
//! them in an HTML document; attribute values are read as the tree holds
//! them, their character references decoded.

use std::borrow::Cow;

use elide_core::content::{ContentClass, EffectiveContentPolicy};
use html5ever::{Namespace, ns};

use super::dom::{Attr, Element as Read};
use super::meta::{MetaTag, PropertyField};
use super::url::{
    css_loads_remote, css_uncommented, reaches_server, runs_script, srcset_reaches_server,
};
use crate::engine::markup::local_name;

/// The vocabulary an element is read in: HTML, or the SVG or MathML a document
/// embeds with an `<svg>` or `<math>` element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Space {
    Html,
    Svg,
    Math,
}

impl Space {
    /// The vocabulary of the namespace `ns`, if the allowlist reads it.
    fn of(ns: &Namespace) -> Option<Self> {
        match *ns {
            ns!(html) => Some(Self::Html),
            ns!(svg) => Some(Self::Svg),
            ns!(mathml) => Some(Self::Math),
            _ => None,
        }
    }
}

/// An element as the allowlist reads it.
#[derive(Debug)]
pub(super) struct Tag<'a> {
    /// The vocabulary it is read in.
    pub(super) space: Space,
    /// Its name, lowercased.
    pub(super) name: Cow<'a, str>,
    pub(super) element: &'a Read,
}

impl<'a> Tag<'a> {
    /// `element` as the allowlist reads it, `None` in a vocabulary it does not
    /// read.
    pub(super) fn of(element: &'a Read) -> Option<Self> {
        let space = Space::of(&element.name.ns)?;
        let local: &'a str = &element.name.local;
        // Only SVG names are written in mixed case.
        let name = if local.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(local.to_ascii_lowercase())
        } else {
            Cow::Borrowed(local)
        };
        Some(Self {
            space,
            name,
            element,
        })
    }

    /// The value of its attribute `key` (lowercased).
    pub(super) fn attribute(&self, key: &str) -> Option<&'a str> {
        self.element
            .attributes
            .iter()
            .find(|attr| attr.key == key)
            .map(|attr| attr.value.as_str())
    }
}

/// Whether a browser displays content, and whether it may be kept if not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Visibility {
    /// Displayed.
    Shown,
    /// Never displayed: kept when the policy keeps [`Undisplayed`] content.
    ///
    /// [`Undisplayed`]: ContentClass::Undisplayed
    Hidden,
    /// Never displayed, and never kept: what is inside it is read otherwise
    /// by another reader than a browser running script (a `<noscript>`), or
    /// in another vocabulary (an `annotation-xml`).
    HiddenNeverKept,
}

impl Visibility {
    /// Whether content so displayed is kept under `policy`.
    pub(super) fn kept(self, policy: EffectiveContentPolicy) -> bool {
        match self {
            Self::Shown => true,
            Self::Hidden => policy.keeps(ContentClass::Undisplayed),
            Self::HiddenNeverKept => false,
        }
    }
}

/// HTML elements that render: the document structure, the elements of a page's
/// body, and the presentational ones a browser still renders. A `<meta>`,
/// `<link>`, or `<style>` is kept only when it neither describes nor loads (see
/// [`element`]).
const HTML_ELEMENTS: &[&str] = &[
    "a",
    "abbr",
    "acronym",
    "address",
    "area",
    "article",
    "aside",
    "audio",
    "b",
    "bdi",
    "bdo",
    "big",
    "blockquote",
    "body",
    "br",
    "button",
    "canvas",
    "caption",
    "center",
    "cite",
    "code",
    "col",
    "colgroup",
    "data",
    "datalist",
    "dd",
    "del",
    "details",
    "dfn",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "em",
    "fieldset",
    "figcaption",
    "figure",
    "font",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "i",
    "img",
    "input",
    "ins",
    "kbd",
    "label",
    "legend",
    "li",
    "link",
    "main",
    "map",
    "mark",
    "menu",
    "meta",
    "meter",
    "nav",
    "nobr",
    "noscript",
    "ol",
    "optgroup",
    "option",
    "output",
    "p",
    "picture",
    "pre",
    "progress",
    "q",
    "rp",
    "rt",
    "ruby",
    "s",
    "samp",
    "search",
    "section",
    "select",
    "small",
    "source",
    "span",
    "strike",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "time",
    "title",
    "tr",
    "track",
    "tt",
    "u",
    "ul",
    "var",
    "video",
    "wbr",
];

/// HTML elements that run or embed active content: a script, a plugin object,
/// and a frame that loads another page or carries one inline.
const ACTIVE_ELEMENTS: &[&str] = &[
    "applet",
    "embed",
    "fencedframe",
    "frame",
    "frameset",
    "iframe",
    "object",
    "portal",
];

/// SVG elements that draw, or define what is drawn, lowercased.
const SVG_ELEMENTS: &[&str] = &[
    "a",
    "circle",
    "clippath",
    "defs",
    "desc",
    "ellipse",
    "feblend",
    "fecolormatrix",
    "fecomponenttransfer",
    "fecomposite",
    "feconvolvematrix",
    "fediffuselighting",
    "fedisplacementmap",
    "fedistantlight",
    "fedropshadow",
    "feflood",
    "fefunca",
    "fefuncb",
    "fefuncg",
    "fefuncr",
    "fegaussianblur",
    "feimage",
    "femerge",
    "femergenode",
    "femorphology",
    "feoffset",
    "fepointlight",
    "fespecularlighting",
    "fespotlight",
    "fetile",
    "feturbulence",
    "filter",
    "g",
    "image",
    "line",
    "lineargradient",
    "marker",
    "mask",
    "path",
    "pattern",
    "polygon",
    "polyline",
    "radialgradient",
    "rect",
    "stop",
    "style",
    "svg",
    "switch",
    "symbol",
    "text",
    "textpath",
    "title",
    "tspan",
    "use",
    "view",
];

/// SVG elements that animate: each can set another element's attributes, a
/// link's target among them, as the document runs.
const SVG_ANIMATIONS: &[&str] = &["animate", "animatemotion", "animatetransform", "set"];

/// MathML elements, those that never show among them (see [`Visibility`]).
const MATH_ELEMENTS: &[&str] = &[
    "annotation",
    "math",
    "menclose",
    "merror",
    "mfenced",
    "mfrac",
    "mi",
    "mlabeledtr",
    "mmultiscripts",
    "mn",
    "mo",
    "mover",
    "mpadded",
    "mphantom",
    "mprescripts",
    "mroot",
    "mrow",
    "ms",
    "mspace",
    "msqrt",
    "mstyle",
    "msub",
    "msubsup",
    "msup",
    "mtable",
    "mtd",
    "mtext",
    "mtr",
    "munder",
    "munderover",
    "none",
    "semantics",
];

/// Attributes every HTML element may carry. `hidden` is kept only as
/// `until-found`, which a reader can still find and show; `aria-*` attributes
/// are read below.
const HTML_GLOBAL: &[&str] = &[
    "accesskey",
    "autocapitalize",
    "autofocus",
    "class",
    "contenteditable",
    "dir",
    "draggable",
    "enterkeyhint",
    "hidden",
    "id",
    "inert",
    "inputmode",
    "lang",
    "popover",
    "role",
    "spellcheck",
    "style",
    "tabindex",
    "title",
    "translate",
    "xml:lang",
    "xmlns",
];

/// SVG presentation attributes whose value a browser reads as CSS that may name
/// an image or a resource: a `url()` in them loads like one in a style.
const SVG_CSS_ATTRIBUTES: &[&str] = &[
    "clip-path",
    "color-profile",
    "cursor",
    "fill",
    "filter",
    "marker",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "src",
    "stroke",
];

/// Attributes every SVG element may carry: its geometry, presentation, and
/// references to the definitions it draws with.
const SVG_GLOBAL: &[&str] = &[
    "alignment-baseline",
    "baseline-shift",
    "class",
    "clip-path",
    "clip-rule",
    "clippathunits",
    "color",
    "color-interpolation",
    "color-interpolation-filters",
    "cx",
    "cy",
    "d",
    "direction",
    "display",
    "dominant-baseline",
    "dx",
    "dy",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "filterunits",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-size-adjust",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "fr",
    "fx",
    "fy",
    "gradienttransform",
    "gradientunits",
    "height",
    "href",
    "id",
    "image-rendering",
    "isolation",
    "lang",
    "lengthadjust",
    "letter-spacing",
    "marker-end",
    "marker-mid",
    "marker-start",
    "markerheight",
    "markerunits",
    "markerwidth",
    "mask",
    "maskcontentunits",
    "maskunits",
    "mix-blend-mode",
    "opacity",
    "orient",
    "overflow",
    "paint-order",
    "pathlength",
    "patterncontentunits",
    "patterntransform",
    "patternunits",
    "points",
    "preserveaspectratio",
    "primitiveunits",
    "r",
    "refx",
    "refy",
    "role",
    "rotate",
    "rx",
    "ry",
    "shape-rendering",
    "spreadmethod",
    "startoffset",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "style",
    "tabindex",
    "text-anchor",
    "text-decoration",
    "text-rendering",
    "textlength",
    "transform",
    "transform-origin",
    "vector-effect",
    "version",
    "viewbox",
    "visibility",
    "width",
    "word-spacing",
    "writing-mode",
    "x",
    "x1",
    "x2",
    "xlink:href",
    "xml:lang",
    "xml:space",
    "xmlns",
    "xmlns:xlink",
    "y",
    "y1",
    "y2",
];

/// The attributes of SVG's filter primitives.
const SVG_FILTER: &[&str] = &[
    "amplitude",
    "azimuth",
    "basefrequency",
    "bias",
    "diffuseconstant",
    "divisor",
    "edgemode",
    "elevation",
    "exponent",
    "in",
    "in2",
    "intercept",
    "k1",
    "k2",
    "k3",
    "k4",
    "kernelmatrix",
    "kernelunitlength",
    "limitingconeangle",
    "mode",
    "numoctaves",
    "offset",
    "operator",
    "order",
    "pointsatx",
    "pointsaty",
    "pointsatz",
    "preservealpha",
    "radius",
    "result",
    "scale",
    "seed",
    "slope",
    "specularconstant",
    "specularexponent",
    "stddeviation",
    "stitchtiles",
    "surfacescale",
    "tablevalues",
    "targetx",
    "targety",
    "type",
    "values",
    "xchannelselector",
    "ychannelselector",
    "z",
];

/// Attributes every MathML element may carry.
const MATH_GLOBAL: &[&str] = &[
    "accent",
    "accentunder",
    "align",
    "class",
    "close",
    "columnalign",
    "columnlines",
    "columnspacing",
    "columnspan",
    "depth",
    "dir",
    "display",
    "displaystyle",
    "fence",
    "frame",
    "height",
    "id",
    "largeop",
    "linethickness",
    "lspace",
    "mathbackground",
    "mathcolor",
    "mathsize",
    "mathvariant",
    "maxsize",
    "minsize",
    "movablelimits",
    "notation",
    "open",
    "rowalign",
    "rowlines",
    "rowspacing",
    "rowspan",
    "rspace",
    "scriptlevel",
    "separator",
    "separators",
    "stretchy",
    "style",
    "symmetric",
    "voffset",
    "width",
    "xmlns",
];

/// The attributes of an element quoting a source.
const CITE: &[&str] = &["cite"];

/// The attribute of an element aligned by it.
const ALIGN: &[&str] = &["align"];

/// The attributes of a table column.
const COLUMN: &[&str] = &["align", "span", "valign", "width"];

/// The attributes of an edit.
const EDIT: &[&str] = &["cite", "datetime"];

/// The attributes of a table section or row.
const TABLE_SECTION: &[&str] = &["align", "bgcolor", "valign"];

/// The attributes of a table cell.
const CELL: &[&str] = &[
    "abbr", "align", "bgcolor", "colspan", "headers", "height", "nowrap", "rowspan", "scope",
    "valign", "width",
];

/// The attributes each HTML element carries besides the global ones, sorted by
/// element, each list sorted.
const HTML_ATTRIBUTES: &[(&str, &[&str])] = &[
    (
        "a",
        &[
            "download",
            "href",
            "hreflang",
            "referrerpolicy",
            "rel",
            "target",
            "type",
        ],
    ),
    (
        "area",
        &[
            "alt",
            "coords",
            "download",
            "href",
            "referrerpolicy",
            "rel",
            "shape",
            "target",
        ],
    ),
    (
        "audio",
        &[
            "autoplay",
            "controls",
            "crossorigin",
            "loop",
            "muted",
            "preload",
            "src",
        ],
    ),
    ("blockquote", CITE),
    (
        "body",
        &["alink", "background", "bgcolor", "link", "text", "vlink"],
    ),
    ("br", &["clear"]),
    (
        "button",
        &[
            "disabled",
            "form",
            "formaction",
            "formenctype",
            "formmethod",
            "formnovalidate",
            "formtarget",
            "name",
            "popovertarget",
            "popovertargetaction",
            "type",
            "value",
        ],
    ),
    ("canvas", &["height", "width"]),
    ("caption", ALIGN),
    ("col", COLUMN),
    ("colgroup", COLUMN),
    ("data", &["value"]),
    ("del", EDIT),
    ("details", &["name", "open"]),
    ("dialog", &["open"]),
    ("div", ALIGN),
    ("fieldset", &["disabled", "form", "name"]),
    ("font", &["color", "face", "size"]),
    (
        "form",
        &[
            "accept-charset",
            "action",
            "autocomplete",
            "enctype",
            "method",
            "name",
            "novalidate",
            "rel",
            "target",
        ],
    ),
    ("h1", ALIGN),
    ("h2", ALIGN),
    ("h3", ALIGN),
    ("h4", ALIGN),
    ("h5", ALIGN),
    ("h6", ALIGN),
    ("hr", &["align", "color", "noshade", "size", "width"]),
    ("html", &["version"]),
    (
        "img",
        &[
            "align",
            "alt",
            "border",
            "crossorigin",
            "decoding",
            "fetchpriority",
            "height",
            "hspace",
            "ismap",
            "loading",
            "referrerpolicy",
            "sizes",
            "src",
            "srcset",
            "usemap",
            "vspace",
            "width",
        ],
    ),
    (
        "input",
        &[
            "accept",
            "alt",
            "autocomplete",
            "checked",
            "dirname",
            "disabled",
            "form",
            "formaction",
            "formenctype",
            "formmethod",
            "formnovalidate",
            "formtarget",
            "height",
            "list",
            "max",
            "maxlength",
            "min",
            "minlength",
            "multiple",
            "name",
            "pattern",
            "placeholder",
            "popovertarget",
            "popovertargetaction",
            "readonly",
            "required",
            "size",
            "src",
            "step",
            "type",
            "value",
            "width",
        ],
    ),
    ("ins", EDIT),
    ("label", &["for"]),
    ("legend", ALIGN),
    ("li", &["type", "value"]),
    (
        "link",
        &[
            "as",
            "crossorigin",
            "href",
            "hreflang",
            "media",
            "referrerpolicy",
            "rel",
            "sizes",
            "type",
        ],
    ),
    ("map", &["name"]),
    (
        "meta",
        &[
            "charset",
            "content",
            "http-equiv",
            "itemprop",
            "name",
            "property",
        ],
    ),
    ("meter", &["high", "low", "max", "min", "optimum", "value"]),
    ("ol", &["reversed", "start", "type"]),
    ("optgroup", &["disabled", "label"]),
    ("option", &["disabled", "label", "selected", "value"]),
    ("output", &["for", "form", "name"]),
    ("p", ALIGN),
    ("pre", &["width"]),
    ("progress", &["max", "value"]),
    ("q", CITE),
    (
        "select",
        &[
            "autocomplete",
            "disabled",
            "form",
            "multiple",
            "name",
            "required",
            "size",
        ],
    ),
    (
        "source",
        &["height", "media", "sizes", "src", "srcset", "type", "width"],
    ),
    ("style", &["media", "type"]),
    (
        "table",
        &[
            "align",
            "bgcolor",
            "border",
            "cellpadding",
            "cellspacing",
            "frame",
            "rules",
            "summary",
            "width",
        ],
    ),
    ("tbody", TABLE_SECTION),
    ("td", CELL),
    (
        "textarea",
        &[
            "autocomplete",
            "cols",
            "dirname",
            "disabled",
            "form",
            "maxlength",
            "minlength",
            "name",
            "placeholder",
            "readonly",
            "required",
            "rows",
            "wrap",
        ],
    ),
    ("tfoot", TABLE_SECTION),
    ("th", CELL),
    ("thead", TABLE_SECTION),
    ("time", &["datetime"]),
    ("tr", TABLE_SECTION),
    ("track", &["default", "kind", "label", "src", "srclang"]),
    ("ul", &["type"]),
    (
        "video",
        &[
            "autoplay",
            "controls",
            "crossorigin",
            "height",
            "loop",
            "muted",
            "playsinline",
            "poster",
            "preload",
            "src",
            "width",
        ],
    ),
];

/// The attributes the HTML element `element` carries besides the global ones.
fn html_attributes(element: &str) -> &'static [&'static str] {
    HTML_ATTRIBUTES
        .binary_search_by_key(&element, |(name, _)| name)
        .map_or(&[], |at| HTML_ATTRIBUTES[at].1)
}

/// The attributes whose value is a URL the page loads when it is opened. A
/// hyperlink's `href` is not among them: a link a reader follows is visible
/// content.
const LOADING_ATTRIBUTES: &[&str] = &[
    "action",
    "background",
    "data",
    "formaction",
    "icon",
    "longdesc",
    "manifest",
    "poster",
    "src",
    "srcset",
];

/// The `http-equiv` directives that act when the page opens: a redirect, and a
/// cookie set on the reader's browser.
const ACTING_DIRECTIVES: &[&str] = &["refresh", "set-cookie"];

/// What the rebuild does with an element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Element {
    /// Copy it, with the attributes [`attribute`] keeps; a `<meta>` whose
    /// `content` is a field of the document's properties with that field.
    Keep(Option<PropertyField>),
    /// Leave it out with everything inside it, as the content of the class it
    /// is.
    Drop(ContentClass),
}

/// What the rebuild writes of an attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Attribute {
    /// Leave it out, as the content of the class it is.
    Drop(ContentClass),
    /// Write it, its value an `item` unless it decides whether the element
    /// displays.
    Keep { item: bool },
    /// Write its name alone: a `hidden`, which stays so however its value
    /// reads.
    Bare,
}

/// Whether a browser displays `tag`, and anything inside it.
///
/// Never displayed are an element marked `hidden` (one only hidden until found
/// shows), a `<template>`, a closed `<dialog>`, a hidden `<input>`, a
/// `<noscript>` (a browser runs script), SVG whose `display` is `none`, and the
/// MathML that never shows.
pub(super) fn visibility(tag: &Tag<'_>) -> Visibility {
    let name = &*tag.name;
    let hidden = tag
        .attribute("hidden")
        .is_some_and(|hidden| !hidden.eq_ignore_ascii_case("until-found"))
        || match tag.space {
            Space::Html => match name {
                // A dialog shows only once opened by script, which never runs.
                "dialog" => tag.attribute("open").is_none(),
                "input" => tag
                    .attribute("type")
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("hidden")),
                "template" => true,
                _ => false,
            },
            Space::Svg => tag.attribute("display").is_some_and(css_none),
            Space::Math => matches!(name, "annotation" | "mphantom"),
        };
    let never_kept = match tag.space {
        Space::Html => name == "noscript",
        Space::Math => name == "annotation-xml",
        Space::Svg => false,
    };
    if never_kept {
        Visibility::HiddenNeverKept
    } else if hidden {
        Visibility::Hidden
    } else {
        Visibility::Shown
    }
}

/// Whether the attribute `key` (lowercased) of `tag` decides whether it
/// displays (see [`visibility`]), or how: structure, never an item.
fn decides_display(tag: &Tag<'_>, key: &str) -> bool {
    match key {
        "hidden" | "style" => true,
        "type" => tag.space == Space::Html && tag.name == "input",
        "open" => tag.space == Space::Html && tag.name == "dialog",
        "display" | "visibility" => tag.space == Space::Svg,
        _ => false,
    }
}

/// Whether the SVG presentation attribute `value`, read as CSS, is the keyword
/// `none`: its comments taken out, trimmed, in any case. One holding a CSS
/// escape is taken for it, failing closed.
fn css_none(value: &str) -> bool {
    value.contains('\\')
        || css_uncommented(value)
            .trim_matches(|c: char| c.is_ascii_whitespace())
            .eq_ignore_ascii_case("none")
}

/// What the rebuild does with `tag` under `policy`.
pub(super) fn element(tag: &Tag<'_>, policy: EffectiveContentPolicy) -> Element {
    let name = &*tag.name;
    match tag.space {
        Space::Html => html_element(tag, policy),
        Space::Svg => match name {
            "script" => Element::Drop(ContentClass::Script),
            _ if listed(SVG_ANIMATIONS, name) => Element::Drop(ContentClass::Action),
            "metadata" => Element::Drop(ContentClass::Properties),
            _ if listed(SVG_ELEMENTS, name) => Element::Keep(None),
            _ => Element::Drop(ContentClass::ApplicationData),
        },
        Space::Math if listed(MATH_ELEMENTS, name) => Element::Keep(None),
        Space::Math => Element::Drop(ContentClass::ApplicationData),
    }
}

/// [`element`] in HTML.
fn html_element(tag: &Tag<'_>, policy: EffectiveContentPolicy) -> Element {
    let name = &*tag.name;
    match name {
        "script" => Element::Drop(ContentClass::Script),
        _ if listed(ACTIVE_ELEMENTS, name) => Element::Drop(ContentClass::Control),
        "base" => Element::Drop(ContentClass::Link),
        "link" if tag.attribute("href").is_some_and(reaches_server) => {
            Element::Drop(ContentClass::Link)
        }
        // The copy of a repeated attribute a browser ignores still decides,
        // for a reader of the source, what the tag is, so such a tag goes
        // whole.
        "meta" if tag.element.repeats => Element::Drop(ContentClass::Properties),
        "meta" => meta(&MetaTag::of(tag.element), policy),
        _ if listed(HTML_ELEMENTS, name) => Element::Keep(None),
        _ => Element::Drop(ContentClass::ApplicationData),
    }
}

/// What the rebuild does with the `<meta>` tag `tag` under `policy`: a
/// directive that acts on opening goes whatever the policy, one that renders
/// the page stays, and any other field is one of the document's properties,
/// kept when the policy keeps them.
fn meta(tag: &MetaTag<'_>, policy: EffectiveContentPolicy) -> Element {
    let acts = tag.directive().is_some_and(|directive| {
        ACTING_DIRECTIVES
            .iter()
            .any(|acting| directive.eq_ignore_ascii_case(acting))
    });
    if acts {
        return Element::Drop(ContentClass::Action);
    }
    if !tag.renders() && !policy.keeps(ContentClass::Properties) {
        return Element::Drop(ContentClass::Properties);
    }
    Element::Keep(tag.field())
}

/// What the rebuild writes of the attribute `attr` of `tag`.
///
/// An element marked `hidden` is kept only when the policy keeps what is never
/// displayed, and then stays hidden, in whatever vocabulary: only
/// `until-found` is written with its value. Any other attribute goes as
/// [`removal`] says.
pub(super) fn attribute(tag: &Tag<'_>, attr: &Attr) -> Attribute {
    let (key, value) = (attr.key.as_str(), attr.value.as_str());
    if key == "hidden" {
        return if value.eq_ignore_ascii_case("until-found") {
            Attribute::Keep { item: false }
        } else {
            Attribute::Bare
        };
    }
    match removal(tag, key, value) {
        Some(class) => Attribute::Drop(class),
        None => Attribute::Keep {
            item: !decides_display(tag, key),
        },
    }
}

/// What the attribute `key` (lowercased) with `value` of `tag` is left out as,
/// or `None` when it is copied: an `on*` event handler or a URL that runs
/// script, a URL the page loads from a server, a `ping` that reports a
/// followed link, inline style or an SVG presentation attribute read as CSS
/// that loads from a server, and anything else that no reader of the page
/// sees.
///
/// The value is read as a browser reads it, its character references decoded;
/// CSS reads its line breaks, which a URL parser drops.
fn removal(tag: &Tag<'_>, key: &str, value: &str) -> Option<ContentClass> {
    let element = &*tag.name;
    let local = local_name(key);
    if key.starts_with("on") || runs_script(value) {
        return Some(ContentClass::Script);
    }
    let hyperlink = element == "a" || element == "area";
    let loads = listed(LOADING_ATTRIBUTES, local)
        && if local == "srcset" {
            srcset_reaches_server(value)
        } else {
            reaches_server(value)
        };
    if local == "ping"
        || loads
        || (local == "href" && !hyperlink && reaches_server(value))
        || ((local == "style" || (tag.space == Space::Svg && listed(SVG_CSS_ATTRIBUTES, local)))
            && css_loads_remote(value))
    {
        return Some(ContentClass::Link);
    }
    let allowed = match tag.space {
        Space::Html => listed(HTML_GLOBAL, key) || listed(html_attributes(element), key),
        Space::Svg => {
            listed(SVG_GLOBAL, key) || (element.starts_with("fe") && listed(SVG_FILTER, key))
        }
        Space::Math => listed(MATH_GLOBAL, key),
    };
    // Accessible names and descriptions are read to the reader by assistive
    // technology, and extracted like any other attribute value.
    (!allowed && !key.starts_with("aria-")).then_some(ContentClass::ApplicationData)
}

/// Whether `name` is in `table`, which is sorted.
fn listed(table: &[&str], name: &str) -> bool {
    table.binary_search(&name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_is_sorted() {
        for table in [
            HTML_ELEMENTS,
            ACTIVE_ELEMENTS,
            SVG_ELEMENTS,
            SVG_ANIMATIONS,
            MATH_ELEMENTS,
            HTML_GLOBAL,
            SVG_CSS_ATTRIBUTES,
            SVG_GLOBAL,
            SVG_FILTER,
            MATH_GLOBAL,
            LOADING_ATTRIBUTES,
        ] {
            assert!(table.is_sorted(), "{table:?}");
        }
        assert!(HTML_ATTRIBUTES.is_sorted_by_key(|(element, _)| *element));
        for (element, attributes) in HTML_ATTRIBUTES {
            assert!(attributes.is_sorted(), "{element}");
        }
    }
}
