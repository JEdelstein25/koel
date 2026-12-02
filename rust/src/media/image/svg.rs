//! Port of `App\Services\Image\SvgSanitizer`, which runs enshrined/svg-sanitize 1.0.0 with its
//! defaults: elements and attributes outside its allow lists are removed (scripts, `foreignObject`,
//! event handlers such as `onload`), with them anything inside a removed element; `href` and
//! `xlink:href` keep only fragment, relative, HTTP(S) and PNG/GIF/JPEG data URIs (no
//! `javascript:`); a `use` may only point into the document (`#id`); `font` elements that set
//! `face`, `color` or `size` go; and the DOCTYPE (so its entities), comments and processing
//! instructions are dropped, CDATA becoming text. Remote references aren't removed, as
//! `removeRemoteReferences` is off by default.
//!
//! Not ported: the library's limit on how many times one element may be `use`d (1000) and on
//! nested `use` references (15), which guard against expansion bombs. The output is the cleaned
//! markup, not libxml's reformatted document, so its bytes differ from PHP's.

use std::borrow::Cow;

use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use quick_xml::{Reader, Writer, XmlVersion};

/// The cleaned SVG, an empty string for empty input, or `None` when the input isn't well-formed
/// XML (`Sanitizer::sanitize` returning `false`).
pub fn sanitize(dirty: &[u8]) -> Option<String> {
    if dirty.is_empty() || dirty == b"0" {
        return Some(String::new());
    }

    let dirty = std::str::from_utf8(dirty).ok()?;
    let mut reader = Reader::from_str(dirty);
    reader.config_mut().check_comments = true;
    let mut writer = Writer::new(Vec::new());
    writer
        .get_mut()
        .extend_from_slice(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");

    let mut depth = 0usize;
    // While inside a removed element: the depth it started at.
    let mut removed_at: Option<usize> = None;
    let mut seen_root = false;

    loop {
        let event = reader.read_event().ok()?;

        match event {
            Event::Start(element) => {
                if depth == 0 && seen_root {
                    return None;
                }
                seen_root = true;
                depth += 1;

                if removed_at.is_none() {
                    match clean(&element)? {
                        Some(clean) => writer.write_event(Event::Start(clean)).ok()?,
                        None => removed_at = Some(depth),
                    }
                }
            }
            Event::Empty(element) => {
                if depth == 0 && seen_root {
                    return None;
                }
                seen_root = true;

                if removed_at.is_none()
                    && let Some(clean) = clean(&element)?
                {
                    writer.write_event(Event::Empty(clean)).ok()?;
                }
            }
            Event::End(element) => {
                if removed_at == Some(depth) {
                    removed_at = None;
                } else if removed_at.is_none() {
                    writer.write_event(Event::End(element)).ok()?;
                }
                depth = depth.checked_sub(1)?;
            }
            Event::Text(text) => {
                if depth == 0 {
                    if !text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')) {
                        return None;
                    }
                } else if removed_at.is_none() {
                    writer.write_event(Event::Text(text)).ok()?;
                }
            }
            Event::GeneralRef(reference) => {
                // Only the predefined entities and character references exist without a DTD...
                let known = reference.is_char_ref() || matches!(&*reference, "amp" | "lt" | "gt" | "quot" | "apos");
                if !known || depth == 0 {
                    return None;
                }
                if reference.is_char_ref() {
                    reference.resolve_char_ref().ok()??;
                }
                if removed_at.is_none() {
                    writer.write_event(Event::GeneralRef(reference)).ok()?;
                }
            }
            Event::CData(data) => {
                if depth == 0 {
                    return None;
                }
                if removed_at.is_none() {
                    writer.write_event(Event::Text(data.escape().ok()?)).ok()?;
                }
            }
            Event::Eof => break,
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }

    (seen_root && depth == 0).then(|| String::from_utf8(writer.into_inner()).ok())?
}

/// The element with only its safe attributes, `Some(None)` when the whole element goes, or `None`
/// when its attributes aren't well-formed.
fn clean<'a>(element: &'a BytesStart<'a>) -> Option<Option<BytesStart<'a>>> {
    let name = element.name().as_ref().to_lowercase();

    if !ALLOWED_TAGS.contains(&name.as_str()) {
        return Some(None);
    }

    let mut clean = BytesStart::new(element.name().as_ref().to_owned());
    let mut href = None;
    let mut breaks_out_of_foreign_content = false;

    for attribute in element.attributes() {
        let attribute = attribute.ok()?;
        let raw_name = attribute.key.as_ref();
        let lower = raw_name.to_lowercase();
        let value = attribute.normalized_value(XmlVersion::Implicit1_0).ok()?;

        // Namespace declarations aren't attributes in PHP's DOM, so they stay...
        if raw_name == "xmlns" || raw_name.starts_with("xmlns:") {
            clean.push_attribute(attribute);
            continue;
        }

        // An `xlink:href` whose prefix isn't spelled `xlink`, such as `XLinK:href`, goes...
        if lower == "xlink:href" && raw_name != "xlink:href" {
            continue;
        }

        if !ALLOWED_ATTRIBUTES.contains(&lower.as_str()) && !lower.starts_with("aria-") && !lower.starts_with("data-") {
            continue;
        }

        if lower.contains("href") && !is_safe_href(&value) {
            continue;
        }

        if name == "font" && matches!(lower.as_str(), "face" | "color" | "size") {
            breaks_out_of_foreign_content = true;
        }

        if lower == "href" || lower == "xlink:href" {
            href = Some(value.into_owned());
        }

        // `HrEf` becomes `href`...
        let key = if lower == "href" { "href" } else { raw_name };
        clean.push_attribute(Attribute {
            key: QName(key),
            value: Cow::Owned(attribute.value.into_owned()),
        });
    }

    let dirty_use = name == "use" && href.is_some_and(|href| !href.is_empty() && !href.starts_with('#'));

    if dirty_use || breaks_out_of_foreign_content {
        return Some(None);
    }

    Some(Some(clean.into_owned()))
}

/// `Sanitizer::isHrefSafeValue`.
fn is_safe_href(value: &str) -> bool {
    const DATA_URIS: [&str; 10] = [
        "data:image/png",
        "data:image/gif",
        "data:image/jpg",
        "data:image/jpe",
        "data:image/pjp",
        "data:img/png",
        "data:img/gif",
        "data:img/jpg",
        "data:img/jpe",
        "data:img/pjp",
    ];

    value.is_empty()
        || value == "0"
        || value.starts_with('#')
        || value.starts_with('/')
        || value.starts_with("https://")
        || value.starts_with("http://")
        || DATA_URIS.iter().any(|prefix| value.starts_with(prefix))
}

/// enshrined's `AllowedTags`, lowercased.
const ALLOWED_TAGS: &[&str] = &[
    "a",
    "font",
    "image",
    "style",
    "svg",
    "altglyph",
    "altglyphdef",
    "altglyphitem",
    "animatecolor",
    "animatemotion",
    "animatetransform",
    "circle",
    "clippath",
    "defs",
    "desc",
    "ellipse",
    "filter",
    "g",
    "glyph",
    "glyphref",
    "hkern",
    "line",
    "lineargradient",
    "marker",
    "mask",
    "metadata",
    "mpath",
    "path",
    "pattern",
    "polygon",
    "polyline",
    "radialgradient",
    "rect",
    "stop",
    "switch",
    "symbol",
    "text",
    "textpath",
    "title",
    "tref",
    "tspan",
    "use",
    "view",
    "vkern",
    "feblend",
    "fecolormatrix",
    "fecomponenttransfer",
    "fecomposite",
    "feconvolvematrix",
    "fediffuselighting",
    "fedisplacementmap",
    "fedistantlight",
    "feflood",
    "fefunca",
    "fefuncb",
    "fefuncg",
    "fefuncr",
    "fegaussianblur",
    "femerge",
    "femergenode",
    "femorphology",
    "feoffset",
    "fepointlight",
    "fespecularlighting",
    "fespotlight",
    "fetile",
    "feturbulence",
];

/// enshrined's `AllowedAttributes`, lowercased.
const ALLOWED_ATTRIBUTES: &[&str] = &[
    "about",
    "accept",
    "action",
    "align",
    "alt",
    "autocomplete",
    "background",
    "bgcolor",
    "border",
    "cellpadding",
    "cellspacing",
    "checked",
    "cite",
    "class",
    "clear",
    "color",
    "cols",
    "colspan",
    "coords",
    "crossorigin",
    "datetime",
    "default",
    "dir",
    "disabled",
    "download",
    "enctype",
    "encoding",
    "face",
    "for",
    "headers",
    "height",
    "hidden",
    "high",
    "href",
    "hreflang",
    "id",
    "integrity",
    "ismap",
    "label",
    "lang",
    "list",
    "loop",
    "low",
    "max",
    "maxlength",
    "media",
    "method",
    "min",
    "multiple",
    "name",
    "noshade",
    "novalidate",
    "nowrap",
    "open",
    "optimum",
    "pattern",
    "placeholder",
    "poster",
    "preload",
    "pubdate",
    "radiogroup",
    "readonly",
    "rel",
    "required",
    "rev",
    "reversed",
    "role",
    "rows",
    "rowspan",
    "spellcheck",
    "scope",
    "selected",
    "shape",
    "size",
    "sizes",
    "span",
    "srclang",
    "start",
    "src",
    "srcset",
    "step",
    "style",
    "summary",
    "tabindex",
    "title",
    "type",
    "usemap",
    "valign",
    "value",
    "version",
    "width",
    "xmlns",
    "accent-height",
    "accumulate",
    "additivive",
    "alignment-baseline",
    "ascent",
    "attributename",
    "attributetype",
    "azimuth",
    "basefrequency",
    "baseline-shift",
    "begin",
    "bias",
    "by",
    "clip",
    "clip-path",
    "clip-rule",
    "color-interpolation",
    "color-interpolation-filters",
    "color-profile",
    "color-rendering",
    "cx",
    "cy",
    "d",
    "dx",
    "dy",
    "diffuseconstant",
    "direction",
    "display",
    "divisor",
    "dominant-baseline",
    "dur",
    "edgemode",
    "elevation",
    "end",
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
    "fx",
    "fy",
    "g1",
    "g2",
    "glyph-name",
    "glyphref",
    "gradientunits",
    "gradienttransform",
    "image-rendering",
    "in",
    "in2",
    "k",
    "k1",
    "k2",
    "k3",
    "k4",
    "kerning",
    "keypoints",
    "keysplines",
    "keytimes",
    "lengthadjust",
    "letter-spacing",
    "kernelmatrix",
    "kernelunitlength",
    "lighting-color",
    "local",
    "marker-end",
    "marker-mid",
    "marker-start",
    "markerheight",
    "markerunits",
    "markerwidth",
    "maskcontentunits",
    "maskunits",
    "mask",
    "mode",
    "numoctaves",
    "offset",
    "operator",
    "opacity",
    "order",
    "orient",
    "orientation",
    "origin",
    "overflow",
    "paint-order",
    "path",
    "pathlength",
    "patterncontentunits",
    "patterntransform",
    "patternunits",
    "points",
    "preservealpha",
    "preserveaspectratio",
    "r",
    "rx",
    "ry",
    "radius",
    "refx",
    "refy",
    "repeatcount",
    "repeatdur",
    "restart",
    "result",
    "rotate",
    "scale",
    "seed",
    "shape-rendering",
    "specularconstant",
    "specularexponent",
    "spreadmethod",
    "stddeviation",
    "stitchtiles",
    "stop-color",
    "stop-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke",
    "stroke-width",
    "surfacescale",
    "targetx",
    "targety",
    "transform",
    "text-anchor",
    "text-decoration",
    "text-rendering",
    "textlength",
    "u1",
    "u2",
    "unicode",
    "values",
    "viewbox",
    "visibility",
    "vector-effect",
    "vert-adv-y",
    "vert-origin-x",
    "vert-origin-y",
    "word-spacing",
    "wrap",
    "writing-mode",
    "xchannelselector",
    "ychannelselector",
    "x",
    "x1",
    "x2",
    "y",
    "y1",
    "y2",
    "z",
    "zoomandpan",
    "accent",
    "accentunder",
    "bevelled",
    "close",
    "columnsalign",
    "columnlines",
    "columnspan",
    "denomalign",
    "depth",
    "displaystyle",
    "fence",
    "frame",
    "largeop",
    "length",
    "linethickness",
    "lspace",
    "lquote",
    "mathbackground",
    "mathcolor",
    "mathsize",
    "mathvariant",
    "maxsize",
    "minsize",
    "movablelimits",
    "notation",
    "numalign",
    "rowalign",
    "rowlines",
    "rowspacing",
    "rspace",
    "rquote",
    "scriptlevel",
    "scriptminsize",
    "scriptsizemultiplier",
    "selection",
    "separator",
    "separators",
    "slope",
    "stretchy",
    "subscriptshift",
    "supscriptshift",
    "symmetric",
    "voffset",
    "xlink:href",
    "xml:id",
    "xlink:title",
    "xml:space",
    "xmlns:xlink",
];
