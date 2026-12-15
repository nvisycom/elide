//! An XMP packet (ISO 16684-1): the properties a document's metadata stream
//! holds.
//!
//! They are read from its RDF/XML and written back in one canonical form.
//!
//! A packet is read into its properties, each a simple value, an array of
//! items (`rdf:Seq`, `rdf:Bag`, `rdf:Alt`), or a structure of fields, whatever
//! RDF shorthand it was written in. What is written back is always the same
//! serialization of them, so a packet read and written twice is written alike.
//! A property in a shape the model does not hold is left out, and counted.
//!
//! Each simple value is a leaf, named by its path: `dc:creator[1]`,
//! `xmpMM:History[2]/stEvt:when`. A namespace is written under its usual prefix
//! when it has one, so a path names the same property whatever prefix the
//! packet used.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt::{Display, Write};

use elide_core::{Error, Result};
use quick_xml::escape::{escape, resolve_xml_entity};
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::name::{PrefixDeclaration, ResolveResult};
use quick_xml::{NsReader, XmlVersion};

/// The RDF namespace.
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
/// The XML namespace, of `xml:lang`.
const XML: &str = "http://www.w3.org/XML/1998/namespace";
/// The namespace of the `x:xmpmeta` wrapper.
const META: &str = "adobe:ns:meta/";

/// Dublin Core.
pub(crate) const DC: &str = "http://purl.org/dc/elements/1.1/";
/// XMP basic.
pub(crate) const XMP: &str = "http://ns.adobe.com/xap/1.0/";
/// Adobe PDF.
pub(crate) const PDF: &str = "http://ns.adobe.com/pdf/1.3/";
/// XMP media management.
pub(crate) const XMP_MM: &str = "http://ns.adobe.com/xap/1.0/mm/";
/// The resource event structure of `xmpMM:History`.
pub(crate) const ST_EVT: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceEvent#";
/// The resource reference structure of `xmpMM:DerivedFrom`.
pub(crate) const ST_REF: &str = "http://ns.adobe.com/xap/1.0/sType/ResourceRef#";
/// The job structure of `xmpBJ:JobRef`.
pub(crate) const ST_JOB: &str = "http://ns.adobe.com/xap/1.0/sType/Job#";
/// XMP dynamic media.
pub(crate) const XMP_DM: &str = "http://ns.adobe.com/xmp/1.0/DynamicMedia/";
/// The Adobe PDF custom properties: the document information entries a writer
/// adds, mirrored.
pub(crate) const PDFX: &str = "http://ns.adobe.com/pdfx/1.3/";
/// XMP rights management.
pub(crate) const XMP_RIGHTS: &str = "http://ns.adobe.com/xap/1.0/rights/";
/// Photoshop.
pub(crate) const PHOTOSHOP: &str = "http://ns.adobe.com/photoshop/1.0/";
/// PDF/A identification.
pub(crate) const PDFA_ID: &str = "http://www.aiim.org/pdfa/ns/id/";
/// PDF/UA identification.
pub(crate) const PDFUA_ID: &str = "http://www.aiim.org/pdfua/ns/id/";
/// PDF/X identification.
pub(crate) const PDFX_ID: &str = "http://www.npes.org/pdfx/ns/id/";

/// The usual prefix of each namespace that has one.
const USUAL: [(&str, &str); 17] = [
    (RDF, "rdf"),
    (XML, "xml"),
    (META, "x"),
    (DC, "dc"),
    (XMP, "xmp"),
    (PDF, "pdf"),
    (XMP_MM, "xmpMM"),
    (ST_EVT, "stEvt"),
    (ST_REF, "stRef"),
    (XMP_RIGHTS, "xmpRights"),
    (PHOTOSHOP, "photoshop"),
    (PDFX, "pdfx"),
    ("http://ns.adobe.com/xap/1.0/g/img/", "xmpGImg"),
    ("http://ns.adobe.com/xap/1.0/t/pg/", "xmpTPg"),
    (PDFA_ID, "pdfaid"),
    (PDFUA_ID, "pdfuaid"),
    ("http://www.aiim.org/pdfa/ns/extension/", "pdfaExtension"),
];

/// The most bytes a packet is read to, and so the most a packet is written to.
pub(crate) const MAX_PACKET_BYTES: usize = 1 << 22;

/// How deep the packet's XML elements may nest.
const MAX_XML_DEPTH: usize = 32;

/// The packet wrapper's id, fixed by the specification.
const PACKET_ID: &str = "W5M0MpCehiHzreSzNTczkc9d";

/// A namespaced name: its namespace URI and local part.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    /// The namespace URI, empty for none.
    pub(crate) ns: String,
    /// The local part.
    pub(crate) local: String,
}

impl Name {
    /// Whether this is `local` in the namespace `ns`.
    pub(crate) fn is(&self, ns: &str, local: &str) -> bool {
        self.ns == ns && self.local == local
    }
}

/// One property: its name and value.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Property {
    name: Name,
    value: Value,
}

/// A property's value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    /// A simple value.
    Text(String),
    /// An ordered, unordered, or alternative array.
    Array(Array, Vec<Item>),
    /// A structure of fields.
    Struct(Vec<Property>),
}

/// An array's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Array {
    Seq,
    Bag,
    Alt,
}

impl Array {
    /// The RDF element of this kind.
    fn element(self) -> &'static str {
        match self {
            Self::Seq => "Seq",
            Self::Bag => "Bag",
            Self::Alt => "Alt",
        }
    }
}

/// An array item: its language, for an alternative, and its value.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    lang: Option<String>,
    value: Value,
}

/// A leaf of a packet: one simple value and where it is.
pub(crate) struct Leaf<'a> {
    /// The leaf's path, as named in the module docs.
    pub(crate) path: &'a str,
    /// The top-level property it is in.
    pub(crate) top: &'a Name,
    /// The path of the top-level item it is in: the item of the top-level
    /// property's array (`xmp:Thumbnails[1]`), or else the property.
    pub(crate) item: &'a str,
    /// The property, or structure field, holding it.
    pub(crate) name: &'a Name,
}

/// A parsed XMP packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Packet {
    properties: Vec<Property>,
    /// The prefix each namespace is written under.
    prefixes: BTreeMap<String, String>,
}

impl Packet {
    /// The packet `bytes` hold, and how many of its properties it left out (in
    /// a shape it does not model, or named twice).
    ///
    /// # Errors
    ///
    /// [`MalformedInput`] for bytes that are not UTF-8 XML holding an
    /// `rdf:RDF`, or nest past what is read.
    ///
    /// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
    pub(crate) fn parse(bytes: &[u8]) -> Result<(Self, usize)> {
        let bytes = bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(bytes);
        let text = str::from_utf8(bytes)
            .map_err(|_| Error::malformed("an XMP packet that is not UTF-8"))?;
        let mut prefixes = Prefixes::default();
        let root = tree(text, &mut prefixes)?;
        let rdf =
            find_rdf(root).ok_or_else(|| Error::malformed("an XMP packet with no rdf:RDF"))?;
        let mut reading = Reading::default();
        let mut properties = Vec::new();
        for description in rdf.children {
            if description.name.is(RDF, "Description") {
                properties.extend(reading.description(description, 0));
            } else {
                reading.left_out += 1;
            }
        }
        let properties = reading.unique(properties);
        let packet = Self {
            properties,
            prefixes: prefixes.given,
        };
        Ok((packet, reading.left_out))
    }

    /// Whether the packet holds no property.
    pub(crate) fn is_empty(&self) -> bool {
        self.properties.is_empty()
    }

    /// Visit every leaf, with its value: `visit` may rewrite the value, and
    /// returns whether to keep the leaf. An array or structure left with
    /// nothing in it goes too, and the property holding it.
    pub(crate) fn retain(&mut self, visit: impl FnMut(&Leaf<'_>, &mut String) -> bool) {
        let mut walk = Retain {
            prefixes: &self.prefixes,
            visit,
            path: String::new(),
            item: 0,
        };
        self.properties.retain_mut(|Property { name, value }| {
            walk.path.clear();
            qualify(&mut walk.path, walk.prefixes, name);
            walk.item = walk.path.len();
            walk.value(value, name, name, true)
        });
    }

    /// The packet written out, wrapped as a packet, or `None` when it would be
    /// larger than [`MAX_PACKET_BYTES`]: a packet is never written that would
    /// not be read back.
    pub(crate) fn write(&self) -> Option<Vec<u8>> {
        let mut used = BTreeMap::new();
        for property in &self.properties {
            declared(&self.prefixes, property, &mut used);
        }
        let mut out = format!(
            "<?xpacket begin=\"\u{feff}\" id=\"{PACKET_ID}\"?>\n\
             <x:xmpmeta xmlns:x=\"{META}\">\n\
             <rdf:RDF xmlns:rdf=\"{RDF}\">\n\
             <rdf:Description rdf:about=\"\""
        );
        for (prefix, ns) in &used {
            let _ = write!(out, " xmlns:{prefix}=\"{}\"", escape(ns.as_str()));
        }
        out.push_str(">\n");
        let mut writer = Writer {
            prefixes: &self.prefixes,
            out,
        };
        for property in &self.properties {
            writer.property(property);
        }
        let mut out = writer.out;
        out.push_str("</rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>");
        (out.len() <= MAX_PACKET_BYTES).then(|| out.into_bytes())
    }
}

/// A walk of a packet's leaves, visiting each through `visit`.
struct Retain<'a, F> {
    /// The prefix each namespace is written under.
    prefixes: &'a BTreeMap<String, String>,
    visit: F,
    /// The path of the value walked.
    path: String,
    /// How much of `path` is the top-level item walked: the item of the
    /// top-level property's array, or else the property.
    item: usize,
}

impl<F: FnMut(&Leaf<'_>, &mut String) -> bool> Retain<'_, F> {
    /// Visit the leaves of `value`, at the path walked, held by the property
    /// or field `name` within the top-level property `top`, itself `top_level`
    /// or within it; whether anything of it is kept.
    fn value(&mut self, value: &mut Value, name: &Name, top: &Name, top_level: bool) -> bool {
        let len = self.path.len();
        match value {
            Value::Text(text) => {
                let leaf = Leaf {
                    path: &self.path,
                    top,
                    item: &self.path[..self.item],
                    name,
                };
                (self.visit)(&leaf, text)
            }
            Value::Array(_, items) => {
                let mut index = 0;
                items.retain_mut(|item| {
                    index += 1;
                    let _ = write!(self.path, "[{index}]");
                    if top_level {
                        self.item = self.path.len();
                    }
                    let kept = self.value(&mut item.value, name, top, false);
                    self.path.truncate(len);
                    kept
                });
                !items.is_empty()
            }
            Value::Struct(fields) => {
                fields.retain_mut(|field| {
                    self.path.push('/');
                    qualify(&mut self.path, self.prefixes, &field.name);
                    let kept = self.value(&mut field.value, &field.name, top, false);
                    self.path.truncate(len);
                    kept
                });
                !fields.is_empty()
            }
        }
    }
}

/// Write `name` into `out` as `prefix:local`.
fn qualify(out: &mut String, prefixes: &BTreeMap<String, String>, name: &Name) {
    if let Some(prefix) = prefixes.get(&name.ns) {
        out.push_str(prefix);
        out.push(':');
    }
    out.push_str(&name.local);
}

/// Collect into `used` the prefix and namespace of every name `property`
/// writes, besides RDF's and XML's, declared on the description.
fn declared(
    prefixes: &BTreeMap<String, String>,
    property: &Property,
    used: &mut BTreeMap<String, String>,
) {
    if let Some(prefix) = prefixes.get(&property.name.ns)
        && property.name.ns != RDF
        && property.name.ns != XML
    {
        used.insert(prefix.clone(), property.name.ns.clone());
    }
    nested(prefixes, &property.value, used);
}

/// [`declared`] for the names `value` writes.
fn nested(prefixes: &BTreeMap<String, String>, value: &Value, used: &mut BTreeMap<String, String>) {
    match value {
        Value::Text(_) => {}
        Value::Array(_, items) => {
            for item in items {
                nested(prefixes, &item.value, used);
            }
        }
        Value::Struct(fields) => {
            for field in fields {
                declared(prefixes, field, used);
            }
        }
    }
}

/// The writing of a packet's properties as XML.
struct Writer<'a> {
    /// The prefix each namespace is written under.
    prefixes: &'a BTreeMap<String, String>,
    out: String,
}

impl Writer<'_> {
    /// Write `property` as an element.
    fn property(&mut self, property: &Property) {
        let mut name = String::new();
        qualify(&mut name, self.prefixes, &property.name);
        self.element(&name, None, &property.value);
    }

    /// Write `value` as the element `name` (a property, or `rdf:li`) of
    /// language `lang`.
    fn element(&mut self, name: &str, lang: Option<&str>, value: &Value) {
        let _ = write!(self.out, "<{name}");
        if let Some(lang) = lang {
            let _ = write!(self.out, " xml:lang=\"{}\"", escape(lang));
        }
        match value {
            Value::Text(text) => {
                self.out.push('>');
                self.out.push_str(&escape(text.as_str()));
            }
            Value::Array(kind, items) => {
                let kind = kind.element();
                let _ = write!(self.out, "><rdf:{kind}>");
                for item in items {
                    self.element("rdf:li", item.lang.as_deref(), &item.value);
                }
                let _ = write!(self.out, "</rdf:{kind}>");
            }
            Value::Struct(fields) => {
                self.out.push_str(" rdf:parseType=\"Resource\">");
                for field in fields {
                    self.property(field);
                }
            }
        }
        let _ = writeln!(self.out, "</{name}>");
    }
}

/// The prefix each namespace of a packet is written under: its usual one, else
/// the one the packet gave it when no other namespace has that, else a fresh
/// one.
#[derive(Default)]
struct Prefixes {
    /// The prefix given each namespace.
    given: BTreeMap<String, String>,
    /// The prefixes given.
    taken: HashSet<String>,
    /// The number of the last fresh prefix given (`ns<n>`).
    fresh: usize,
}

impl Prefixes {
    /// Give `ns`, written with `prefix`, its prefix, if it has none yet.
    fn assign(&mut self, ns: &str, prefix: Option<&str>) {
        if ns.is_empty() || self.given.contains_key(ns) {
            return;
        }
        let taken = |taken: &HashSet<String>, candidate: &str| {
            taken.contains(candidate) || USUAL.iter().any(|(_, usual)| *usual == candidate)
        };
        let prefix = match USUAL.iter().find(|(usual, _)| *usual == ns) {
            Some((_, usual)) => (*usual).to_owned(),
            None => match prefix {
                Some(prefix) if !taken(&self.taken, prefix) && !prefix.starts_with("xml") => {
                    prefix.to_owned()
                }
                // Every `ns<n>` up to the last given is taken: a prefix is
                // never freed.
                _ => loop {
                    self.fresh += 1;
                    let candidate = format!("ns{}", self.fresh);
                    if !taken(&self.taken, &candidate) {
                        break candidate;
                    }
                },
            },
        };
        self.taken.insert(prefix.clone());
        self.given.insert(ns.to_owned(), prefix);
    }
}

/// An element of the packet's XML.
struct Node {
    name: Name,
    attributes: Vec<(Name, String)>,
    children: Vec<Node>,
    text: String,
}

impl Node {
    /// The value of the attribute `local` in the namespace `ns`.
    fn attribute(&self, ns: &str, local: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(name, _)| name.is(ns, local))
            .map(|(_, value)| value.as_str())
    }

    /// Take the value of the attribute `local` in the namespace `ns`.
    fn take_attribute(&mut self, ns: &str, local: &str) -> Option<String> {
        let at = self
            .attributes
            .iter()
            .position(|(name, _)| name.is(ns, local))?;
        Some(self.attributes.remove(at).1)
    }

    /// Whether any attribute is a property.
    fn has_property_attributes(&self) -> bool {
        self.attributes.iter().any(|(name, _)| is_property(name))
    }
}

/// The root element of the XML `text`, each namespace it uses given its prefix
/// in `prefixes`.
///
/// # Errors
///
/// [`MalformedInput`] for text that is not well-formed XML, or nests past
/// [`MAX_XML_DEPTH`].
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn tree(text: &str, prefixes: &mut Prefixes) -> Result<Node> {
    let malformed = |e: quick_xml::Error| Error::malformed(format!("an XMP packet: {e}"));
    let mut reader = NsReader::from_str(text);
    let mut stack: Vec<Node> = Vec::new();
    loop {
        let (resolved, event) = reader.read_resolved_event().map_err(malformed)?;
        match event {
            Event::Start(start) => {
                let ns = bound(&resolved);
                let node = node(&reader, &start, ns, prefixes)?;
                if reach(&stack, &node) > MAX_XML_DEPTH {
                    return Err(Error::malformed("an XMP packet nests too deep"));
                }
                stack.push(node);
            }
            Event::Empty(start) => {
                let ns = bound(&resolved);
                let node = node(&reader, &start, ns, prefixes)?;
                if reach(&stack, &node) > MAX_XML_DEPTH {
                    return Err(Error::malformed("an XMP packet nests too deep"));
                }
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None => return Ok(node),
                }
            }
            Event::End(_) => {
                let Some(node) = stack.pop() else {
                    return Err(Error::malformed(
                        "an XMP packet closes what it never opened",
                    ));
                };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None => return Ok(node),
                }
            }
            Event::Text(text) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&text.xml10_content());
                }
            }
            Event::CData(data) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&data.xml10_content());
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(node) = stack.last_mut() {
                    node.text.push_str(&resolved_ref(&reference)?);
                }
            }
            Event::Eof => return Err(Error::malformed("an XMP packet with no root element")),
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) | Event::DocType(_) => {}
        }
    }
}

/// How deep the element `node`, opened under `stack`, is written: its own
/// level, one more when its property attributes are written as elements under
/// it, and one more when the packet has no wrapper around its `rdf:RDF`, which
/// the packet written has. An element counts this whether it is empty or not,
/// so what is read is written no deeper than it reads back.
fn reach(stack: &[Node], node: &Node) -> usize {
    let root = stack.first().unwrap_or(node);
    stack.len()
        + usize::from(root.name.is(RDF, "RDF"))
        + usize::from(node.has_property_attributes())
}

/// The namespace `resolved` binds a name to, or empty for none.
fn bound(resolved: &ResolveResult<'_>) -> String {
    match resolved {
        ResolveResult::Bound(ns) => ns.into_inner().to_owned(),
        _ => String::new(),
    }
}

/// The node of the element `start` in the namespace `ns`, its attributes
/// resolved; each namespace it names given its prefix in `prefixes`.
///
/// # Errors
///
/// [`MalformedInput`] for an attribute that is not well-formed.
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn node(
    reader: &NsReader<&[u8]>,
    start: &BytesStart<'_>,
    ns: String,
    prefixes: &mut Prefixes,
) -> Result<Node> {
    let malformed = |e: &dyn Display| Error::malformed(format!("an XMP packet: {e}"));
    let name = start.name();
    prefixes.assign(&ns, name.prefix().map(|prefix| prefix.into_inner()));
    let mut attributes = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|e| malformed(&e))?;
        if attribute.key.as_namespace_binding().is_some() {
            if let Some(PrefixDeclaration::Named(prefix)) = attribute.key.as_namespace_binding() {
                let value = attribute
                    .normalized_value_with(XmlVersion::Implicit1_0, 1, resolve_xml_entity)
                    .map_err(|e| malformed(&e))?;
                prefixes.assign(&value, Some(prefix));
            }
            continue;
        }
        let (resolved, local) = reader.resolver().resolve_attribute(attribute.key);
        let attribute_ns = bound(&resolved);
        prefixes.assign(
            &attribute_ns,
            attribute.key.prefix().map(|prefix| prefix.into_inner()),
        );
        let value = attribute
            .normalized_value_with(XmlVersion::Implicit1_0, 1, resolve_xml_entity)
            .map_err(|e| malformed(&e))?;
        attributes.push((
            Name {
                ns: attribute_ns,
                local: local.into_inner().to_owned(),
            },
            value.into_owned(),
        ));
    }
    Ok(Node {
        name: Name {
            ns,
            local: start.local_name().into_inner().to_owned(),
        },
        attributes,
        children: Vec::new(),
        text: String::new(),
    })
}

/// The text the reference `reference` stands for: a character, or one of the
/// five entities XML predefines.
///
/// # Errors
///
/// [`MalformedInput`] for any other reference.
///
/// [`MalformedInput`]: elide_core::ErrorKind::MalformedInput
fn resolved_ref(reference: &BytesRef<'_>) -> Result<Cow<'static, str>> {
    if let Ok(Some(character)) = reference.resolve_char_ref() {
        return Ok(Cow::Owned(character.to_string()));
    }
    resolve_xml_entity(reference.as_ref())
        .map(Cow::Borrowed)
        .ok_or_else(|| Error::malformed("an XMP packet refers to an entity XML does not define"))
}

/// The `rdf:RDF` element: `root`, or a child of it (inside `x:xmpmeta`).
fn find_rdf(root: Node) -> Option<Node> {
    if root.name.is(RDF, "RDF") {
        return Some(root);
    }
    root.children
        .into_iter()
        .find(|child| child.name.is(RDF, "RDF"))
}

/// The reading of a packet's RDF into properties, counting what it leaves out.
#[derive(Default)]
struct Reading {
    left_out: usize,
}

impl Reading {
    /// The properties of the `rdf:Description` `node`, at `depth`: its property
    /// attributes and its property elements.
    fn description(&mut self, node: Node, depth: usize) -> Vec<Property> {
        let mut properties = text_fields(node.attributes);
        for child in node.children {
            let name = child.name.clone();
            match self.value(child, depth + 1) {
                Some(value) if name.ns != RDF || name.local == "value" => {
                    properties.push(Property { name, value });
                }
                _ => self.left_out += 1,
            }
        }
        properties
    }

    /// The value of the property element (or `rdf:li`) `node`, at `depth`, or
    /// `None` for a shape not modelled.
    fn value(&mut self, mut node: Node, depth: usize) -> Option<Value> {
        if depth > MAX_XML_DEPTH {
            return None;
        }
        if let Some(resource) = node.take_attribute(RDF, "resource") {
            return Some(Value::Text(resource));
        }
        if node.attribute(RDF, "parseType") == Some("Resource") {
            let fields = self.description(node, depth);
            return Some(Value::Struct(self.unique(fields)));
        }
        if node.children.is_empty() {
            let fields = text_fields(node.attributes);
            return Some(if fields.is_empty() {
                Value::Text(node.text)
            } else {
                Value::Struct(self.unique(fields))
            });
        }
        let [child] = <[Node; 1]>::try_from(node.children).ok()?;
        if child.name.ns != RDF {
            return None;
        }
        let kind = match child.name.local.as_str() {
            "Seq" => Array::Seq,
            "Bag" => Array::Bag,
            "Alt" => Array::Alt,
            "Description" => {
                let fields = self.description(child, depth);
                return Some(Value::Struct(self.unique(fields)));
            }
            _ => return None,
        };
        let mut items = Vec::new();
        for mut item in child.children {
            let lang = item.take_attribute(XML, "lang");
            let value = item
                .name
                .is(RDF, "li")
                .then(|| self.value(item, depth + 1))
                .flatten();
            match value {
                Some(value) => items.push(Item { lang, value }),
                None => self.left_out += 1,
            }
        }
        Some(Value::Array(kind, items))
    }

    /// `properties` with each name only once: a name given again is left out.
    fn unique(&mut self, mut properties: Vec<Property>) -> Vec<Property> {
        let first: Vec<bool> = {
            let mut seen = HashSet::with_capacity(properties.len());
            properties
                .iter()
                .map(|property| seen.insert(&property.name))
                .collect()
        };
        self.left_out += first.iter().filter(|first| !**first).count();
        let mut first = first.into_iter();
        properties.retain(|_| first.next().unwrap_or_default());
        properties
    }
}

/// The text properties of `attributes`: those outside RDF's and XML's
/// namespaces.
fn text_fields(attributes: Vec<(Name, String)>) -> Vec<Property> {
    attributes
        .into_iter()
        .filter(|(name, _)| is_property(name))
        .map(|(name, value)| Property {
            name,
            value: Value::Text(value),
        })
        .collect()
}

/// Whether the attribute `name` is a property: outside RDF's and XML's
/// namespaces.
fn is_property(name: &Name) -> bool {
    name.ns != RDF && name.ns != XML && !name.ns.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:d="http://purl.org/dc/elements/1.1/"
      xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
      xmlns:stEvt="http://ns.adobe.com/xap/1.0/sType/ResourceEvent#"
      xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/"
      xmp:CreatorTool="Writer &amp; Co" pdfaid:part="2">
   <d:creator><rdf:Seq><rdf:li>Jane Roe</rdf:li><rdf:li>John Doe</rdf:li></rdf:Seq></d:creator>
   <d:title><rdf:Alt><rdf:li xml:lang="x-default">Q&#51; report</rdf:li></rdf:Alt></d:title>
   <xmpMM:History><rdf:Seq>
    <rdf:li rdf:parseType="Resource"><stEvt:action>created</stEvt:action><stEvt:when>2024-01-02</stEvt:when></rdf:li>
    <rdf:li><rdf:Description stEvt:action="saved"/></rdf:li>
   </rdf:Seq></xmpMM:History>
   <d:odd><rdf:Seq/><rdf:Bag/></d:odd>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    /// Each leaf's path and value, in document order.
    fn paths(packet: &Packet) -> Vec<(String, String)> {
        let mut leaves = Vec::new();
        packet.clone().retain(|leaf, value| {
            leaves.push((leaf.path.to_owned(), value.clone()));
            true
        });
        leaves
    }

    /// Every leaf is read whatever RDF shorthand holds it, named under its
    /// namespace's usual prefix; a shape not modelled is left out and counted.
    #[test]
    fn leaves_are_read_by_path() {
        let (packet, left_out) = Packet::parse(PACKET.as_bytes()).unwrap();
        assert_eq!(left_out, 1);
        assert_eq!(
            paths(&packet),
            [
                ("xmp:CreatorTool", "Writer & Co"),
                ("pdfaid:part", "2"),
                ("dc:creator[1]", "Jane Roe"),
                ("dc:creator[2]", "John Doe"),
                ("dc:title[1]", "Q3 report"),
                ("xmpMM:History[1]/stEvt:action", "created"),
                ("xmpMM:History[1]/stEvt:when", "2024-01-02"),
                ("xmpMM:History[2]/stEvt:action", "saved"),
            ]
            .map(|(path, value)| (path.to_owned(), value.to_owned()))
        );
    }

    /// A packet written and read again is the same packet, and writes alike.
    #[test]
    fn a_written_packet_reads_back_the_same() {
        let (packet, _) = Packet::parse(PACKET.as_bytes()).unwrap();
        let written = packet.write().unwrap();
        let (again, left_out) = Packet::parse(&written).unwrap();
        assert_eq!(left_out, 0);
        assert_eq!(again, packet);
        assert_eq!(again.write().unwrap(), written);
        assert!(String::from_utf8(written).unwrap().contains("pdfaid:part"));
    }

    /// A leaf dropped goes, and so does the array or structure it leaves
    /// empty; a rewritten one is written as rewritten.
    #[test]
    fn retain_drops_and_rewrites_leaves() {
        let (mut packet, _) = Packet::parse(PACKET.as_bytes()).unwrap();
        packet.retain(|leaf, value| {
            if leaf.path == "dc:title[1]" {
                *value = "[TITLE]".to_owned();
            }
            !leaf.path.starts_with("xmpMM:History") && leaf.path != "dc:creator[1]"
        });
        assert_eq!(
            paths(&packet),
            [
                ("xmp:CreatorTool", "Writer & Co"),
                ("pdfaid:part", "2"),
                ("dc:creator[1]", "John Doe"),
                ("dc:title[1]", "[TITLE]"),
            ]
            .map(|(path, value)| (path.to_owned(), value.to_owned()))
        );
        let written = String::from_utf8(packet.write().unwrap()).unwrap();
        assert!(!written.contains("History"), "{written}");
        assert!(!written.contains("xmlns:stEvt"), "{written}");
    }

    /// A packet `structs` structures deep, the innermost an empty element
    /// holding a field as an attribute, inside `x:xmpmeta` when `wrapped`.
    fn nested(structs: usize, wrapped: bool) -> String {
        let mut rdf = String::from(
            r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:d="http://purl.org/dc/elements/1.1/">"#,
        );
        for _ in 0..structs {
            rdf.push_str(r#"<d:s rdf:parseType="Resource">"#);
        }
        rdf.push_str(r#"<d:leaf d:field="v"/>"#);
        rdf.push_str(&"</d:s>".repeat(structs));
        rdf.push_str("</rdf:Description></rdf:RDF>");
        if wrapped {
            format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">{rdf}</x:xmpmeta>"#)
        } else {
            rdf
        }
    }

    /// The depth read is the depth written: an empty element counts, and so
    /// does the level its attributes are written at, and the wrapper a packet
    /// without one is written with. What is read reads back once written, and
    /// one level more is refused.
    #[test]
    fn a_packet_read_at_the_depth_bound_reads_back() {
        for wrapped in [true, false] {
            // x:xmpmeta, rdf:RDF, rdf:Description, then the structures, the
            // empty element, and the field written under it.
            let deepest = MAX_XML_DEPTH - 4;
            let (packet, _) = Packet::parse(nested(deepest, wrapped).as_bytes()).unwrap();
            let written = packet.write().unwrap();
            let (again, _) = Packet::parse(&written).unwrap();
            assert_eq!(again.write().unwrap(), written);
            assert_eq!(paths(&again), paths(&packet));
            assert_eq!(paths(&packet).len(), 1);
            assert!(Packet::parse(nested(deepest + 1, wrapped).as_bytes()).is_err());
        }
    }

    /// Each leaf names the top-level item it is in: the item of a top-level
    /// array, else the property.
    #[test]
    fn a_leaf_names_its_top_level_item() {
        let (mut packet, _) = Packet::parse(PACKET.as_bytes()).unwrap();
        let mut items = Vec::new();
        packet.retain(|leaf, _| {
            items.push((leaf.path.to_owned(), leaf.item.to_owned()));
            true
        });
        assert_eq!(
            items,
            [
                ("xmp:CreatorTool", "xmp:CreatorTool"),
                ("pdfaid:part", "pdfaid:part"),
                ("dc:creator[1]", "dc:creator[1]"),
                ("dc:creator[2]", "dc:creator[2]"),
                ("dc:title[1]", "dc:title[1]"),
                ("xmpMM:History[1]/stEvt:action", "xmpMM:History[1]"),
                ("xmpMM:History[1]/stEvt:when", "xmpMM:History[1]"),
                ("xmpMM:History[2]/stEvt:action", "xmpMM:History[2]"),
            ]
            .map(|(path, item)| (path.to_owned(), item.to_owned()))
        );
    }

    /// What is not an XMP packet is refused.
    #[test]
    fn a_packet_with_no_rdf_is_refused() {
        assert!(Packet::parse(b"<a><b/></a>").is_err());
        assert!(Packet::parse(b"<a>").is_err());
        assert!(Packet::parse(&[0xFF, 0xFE]).is_err());
    }
}
