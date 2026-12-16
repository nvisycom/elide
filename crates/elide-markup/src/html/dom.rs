//! [`Dom`]: the tree a browser builds from an HTML document, as html5ever does.
//!
//! Each text and attribute value is placed where it was read from.
//! The text is fed to the tokenizer in chunks split where tokens start and
//! end, so each token is placed from the end of the chunk the token before it
//! came out of to the end of its own. That place is only a candidate: the
//! writer maps a value back onto the source only where the source there
//! decodes to it.

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::ops::{Index, IndexMut, Range};

use elide_core::{Error, Result};
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use html5ever::tree_builder::{
    ElemName, ElementFlags, NodeOrText, QuirksMode, TreeBuilder, TreeBuilderOpts, TreeSink,
};
use html5ever::{Attribute, LocalName, Namespace, QualName, local_name, ns};

use super::scan::{Located, locate};

/// How deep a tree may nest: browsers stop nesting elements here, so a deeper
/// tree is one they build otherwise.
pub(super) const MAX_DEPTH: usize = 512;

/// The longest chunk the text is fed in, so a long run of text is placed
/// closely too.
const CHUNK: usize = 4096;

/// A node's index in its [`Dom`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct NodeId(usize);

/// The document node.
pub(super) const DOCUMENT: NodeId = NodeId(0);

/// The tree, its nodes linked to their parent and siblings.
#[derive(Debug)]
pub(super) struct Dom {
    nodes: Vec<Node>,
}

/// A node and its links.
#[derive(Debug)]
struct Node {
    parent: Option<NodeId>,
    prev: Option<NodeId>,
    next: Option<NodeId>,
    first: Option<NodeId>,
    last: Option<NodeId>,
    data: Data,
}

/// What a node is.
#[derive(Debug)]
pub(super) enum Data {
    Document,
    /// A template's contents.
    Fragment,
    Doctype(Doctype),
    Element(Element),
    Text(Text),
    Comment(String),
}

/// A document type declaration.
#[derive(Debug)]
pub(super) struct Doctype {
    pub(super) name: String,
    pub(super) public_id: String,
    pub(super) system_id: String,
}

/// An element.
#[derive(Debug)]
pub(super) struct Element {
    pub(super) name: QualName,
    /// Its attributes, each written once, in order.
    pub(super) attributes: Vec<Attr>,
    /// A template's contents.
    pub(super) contents: Option<NodeId>,
    /// Whether its tag wrote an attribute twice, the copy a browser ignores
    /// left out.
    pub(super) repeats: bool,
    /// Where its start tag's name was read from.
    pub(super) source: Option<Range<usize>>,
}

/// An attribute, and where its name and value were read from.
#[derive(Debug)]
pub(super) struct Attr {
    pub(super) name: QualName,
    /// Its name as HTML writes it (its prefix, if any, and its local name),
    /// lowercased, as the allowlist reads it.
    pub(super) key: String,
    pub(super) value: String,
    /// Where its name and value were read in the source, when it has a value
    /// there.
    pub(super) source: Option<AttributeSource>,
}

/// Where an attribute's name and value were read in the source.
#[derive(Debug)]
pub(super) struct AttributeSource {
    /// Its name.
    pub(super) name: Range<usize>,
    /// Its value.
    pub(super) value: Range<usize>,
}

/// A text node, and where each stretch appended to it was read from.
#[derive(Debug, Default)]
pub(super) struct Text {
    pub(super) text: String,
    /// Each stretch's end in `text`, and the source its token was read from.
    pub(super) pieces: Vec<(usize, Range<usize>)>,
}

impl Index<NodeId> for Vec<Node> {
    type Output = Node;

    fn index(&self, id: NodeId) -> &Node {
        &self[id.0]
    }
}

impl IndexMut<NodeId> for Vec<Node> {
    fn index_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self[id.0]
    }
}

impl Dom {
    fn new() -> Self {
        Self {
            nodes: vec![Node::new(Data::Document)],
        }
    }

    /// What `id` is.
    pub(super) fn data(&self, id: NodeId) -> &Data {
        &self.nodes[id].data
    }

    /// The element `id`.
    pub(super) fn element(&self, id: NodeId) -> Option<&Element> {
        match &self.nodes[id].data {
            Data::Element(element) => Some(element),
            _ => None,
        }
    }

    /// The first child of `id`.
    pub(super) fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].first
    }

    /// The sibling after `id`.
    pub(super) fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].next
    }

    /// The parent of `id`.
    pub(super) fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id].parent
    }

    /// `first` and the siblings after it, in order.
    pub(super) fn siblings(&self, first: Option<NodeId>) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(first, |&id| self.next_sibling(id))
    }

    /// Everything inside `id`, in document order.
    pub(super) fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.first_child(id), move |&node| {
            self.first_child(node).or_else(|| {
                std::iter::successors(Some(node), |&up| self.parent(up))
                    .take_while(|&up| up != id)
                    .find_map(|up| self.next_sibling(up))
            })
        })
    }

    fn push(&mut self, data: Data) -> NodeId {
        self.nodes.push(Node::new(data));
        NodeId(self.nodes.len() - 1)
    }

    /// Whether `id` lies deeper than [`MAX_DEPTH`] in the tree it is in.
    fn too_deep(&self, id: NodeId) -> bool {
        std::iter::successors(self.parent(id), |&up| self.parent(up))
            .nth(MAX_DEPTH)
            .is_some()
    }

    /// Take `id` out of its parent.
    fn detach(&mut self, id: NodeId) {
        let Node {
            parent, prev, next, ..
        } = self.nodes[id];
        if let Some(prev) = prev {
            self.nodes[prev].next = next;
        } else if let Some(parent) = parent {
            self.nodes[parent].first = next;
        }
        if let Some(next) = next {
            self.nodes[next].prev = prev;
        } else if let Some(parent) = parent {
            self.nodes[parent].last = prev;
        }
        let node = &mut self.nodes[id];
        (node.parent, node.prev, node.next) = (None, None, None);
    }

    /// Put `id` last in `parent`.
    fn append(&mut self, parent: NodeId, id: NodeId) {
        self.detach(id);
        let last = self.nodes[parent].last;
        if let Some(last) = last {
            self.nodes[last].next = Some(id);
        } else {
            self.nodes[parent].first = Some(id);
        }
        let node = &mut self.nodes[id];
        (node.parent, node.prev) = (Some(parent), last);
        self.nodes[parent].last = Some(id);
    }

    /// Put `id` right before `sibling`.
    fn insert_before(&mut self, sibling: NodeId, id: NodeId) {
        self.detach(id);
        let Some(parent) = self.nodes[sibling].parent else {
            return;
        };
        let prev = self.nodes[sibling].prev;
        if let Some(prev) = prev {
            self.nodes[prev].next = Some(id);
        } else {
            self.nodes[parent].first = Some(id);
        }
        let node = &mut self.nodes[id];
        (node.parent, node.prev, node.next) = (Some(parent), prev, Some(sibling));
        self.nodes[sibling].prev = Some(id);
    }

    /// The text node `id`, if one.
    fn text_mut(&mut self, id: Option<NodeId>) -> Option<&mut Text> {
        match &mut self.nodes[id?].data {
            Data::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl Node {
    fn new(data: Data) -> Self {
        Self {
            parent: None,
            prev: None,
            next: None,
            first: None,
            last: None,
            data,
        }
    }
}

/// An HTML document parsed: its source, its tree, and which of its `html`,
/// `head`, and `body` start tags it wrote.
pub(super) struct Parsed<'s> {
    pub(super) source: &'s str,
    pub(super) dom: Dom,
    pub(super) written: Written,
}

/// The elements that frame a document: its `html`, `head`, and `body`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Structure {
    Html,
    Head,
    Body,
}

impl Structure {
    /// The framing element named `local`, if it is one.
    pub(super) fn from_local(local: &LocalName) -> Option<Self> {
        match *local {
            local_name!("html") => Some(Self::Html),
            local_name!("head") => Some(Self::Head),
            local_name!("body") => Some(Self::Body),
            _ => None,
        }
    }
}

/// Which of the document's `html`, `head`, and `body` start tags its source
/// wrote, rather than the parser implied.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Written([bool; 3]);

impl Written {
    /// Whether the start tag of `structure` was written.
    pub(super) fn has(self, structure: Structure) -> bool {
        self.0[structure as usize]
    }

    /// Note that the start tag of `structure` was written.
    fn mark(&mut self, structure: Structure) {
        self.0[structure as usize] = true;
    }
}

/// Parse `source` as a browser does, with script on.
///
/// # Errors
///
/// [`ErrorKind::ResourceLimit`] for a document too long to read, or a tree
/// nested deeper than [`MAX_DEPTH`] as it is built, which is refused at once
/// rather than built in time quadratic in its depth.
///
/// [`ErrorKind::ResourceLimit`]: elide_core::ErrorKind::ResourceLimit
pub(super) fn parse(source: &str) -> Result<Parsed<'_>> {
    u32::try_from(source.len()).map_err(|_| Error::resource_limit("HTML too long"))?;
    let builder = Builder {
        dom: RefCell::new(Dom::new()),
        source,
        token: RefCell::new(0..0),
        located: RefCell::new(None),
        too_deep: Cell::new(false),
    };
    let tree = TreeBuilder::new(builder, TreeBuilderOpts::default());
    let placed = Placed {
        tree,
        mark: Cell::new(0),
        fed: Cell::new(0),
        emitted: Cell::new(false),
        written: Cell::new(Written::default()),
    };
    let tokenizer = Tokenizer::new(placed, TokenizerOpts::default());
    let input = BufferQueue::default();
    let whole = StrTendril::from_slice(source);
    for chunk in chunks(source) {
        // Each fits: the whole source does.
        input.push_back(whole.subtendril(chunk.start as u32, chunk.len() as u32));
        let placed = &tokenizer.sink;
        placed.fed.set(chunk.end);
        while !matches!(tokenizer.feed(&input), html5ever::TokenizerResult::Done) {}
        if placed.emitted.take() {
            placed.mark.set(chunk.end);
        }
        if placed.tree.sink.too_deep.get() {
            return Err(too_deep());
        }
    }
    tokenizer.end();
    let Placed { tree, written, .. } = tokenizer.sink;
    if tree.sink.too_deep.get() {
        return Err(too_deep());
    }
    Ok(Parsed {
        source,
        dom: tree.sink.dom.into_inner(),
        written: written.get(),
    })
}

/// The refusal of a tree nested deeper than browsers nest.
pub(super) fn too_deep() -> Error {
    Error::resource_limit(format!(
        "HTML nested deeper than {MAX_DEPTH} elements, which browsers build otherwise"
    ))
}

/// The chunks `source` is fed in: a new one before each `<` and `&` and after
/// each `>`, where tokens start and end, none longer than [`CHUNK`] but to
/// reach a character's end.
fn chunks(source: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        let rest = &source[start..];
        let first = rest.chars().next()?;
        let len = if first == '>' {
            1
        } else {
            let from = first.len_utf8();
            rest[from..].find(['<', '&', '>']).map_or(rest.len(), |at| {
                let at = from + at;
                at + usize::from(rest.as_bytes()[at] == b'>')
            })
        };
        let end = source.ceil_char_boundary(start + len.min(CHUNK));
        let chunk = start..end;
        start = end;
        Some(chunk)
    })
}

/// The tree builder, told where each token it reads was read from.
struct Placed<'s> {
    tree: TreeBuilder<NodeId, Builder<'s>>,
    /// Where the chunk fed after the last one a token came out of starts.
    mark: Cell<usize>,
    /// Where the chunk being fed ends.
    fed: Cell<usize>,
    /// Whether a token came out of the chunk being fed.
    emitted: Cell<bool>,
    written: Cell<Written>,
}

impl TokenSink for Placed<'_> {
    type Handle = NodeId;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<NodeId> {
        let sink = &self.tree.sink;
        // A parse error is reported inside a token.
        if !matches!(token, Token::ParseError(_)) {
            self.emitted.set(true);
            *sink.token.borrow_mut() = self.mark.get()..self.fed.get();
        }
        let start = match &token {
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => Some(&tag.name),
            _ => None,
        };
        *sink.located.borrow_mut() =
            start.and_then(|name| locate(sink.source, sink.token.borrow().clone(), name));
        if let Some(structure) = start.and_then(Structure::from_local) {
            let mut written = self.written.get();
            written.mark(structure);
            self.written.set(written);
        }
        self.tree.process_token(token, line_number)
    }

    fn end(&self) {
        self.tree.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.tree
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// The [`TreeSink`] building a [`Dom`].
struct Builder<'s> {
    dom: RefCell<Dom>,
    source: &'s str,
    /// Where the token being read was read from, as near as is known.
    token: RefCell<Range<usize>>,
    /// The start tag being read, found in the source, if it is.
    located: RefCell<Option<Located>>,
    /// Whether a node was placed deeper than [`MAX_DEPTH`].
    too_deep: Cell<bool>,
}

impl Builder<'_> {
    /// The start tag being read, if it is the tag of the element `name`.
    fn located(&self, name: &LocalName) -> Option<Ref<'_, Located>> {
        Ref::filter_map(self.located.borrow(), |located| {
            located
                .as_ref()
                .filter(|located| self.source[located.name.clone()].eq_ignore_ascii_case(name))
        })
        .ok()
    }

    /// Note where `id` was placed: one placed too deep stops the parse, so a
    /// deep document is refused before the tree builder reads its end tags in
    /// time quadratic in its depth. What is written is bounded exactly as it
    /// is written; a template's contents, which start a tree of their own, are
    /// bounded only there.
    fn placed(&self, id: NodeId) {
        if self.dom.borrow().too_deep(id) {
            self.too_deep.set(true);
        }
    }

    /// Append `text` to the text node `last`, if one, else to a new one put by
    /// `put`.
    fn append_text(&self, last: Option<NodeId>, text: &str, put: impl FnOnce(&mut Dom, NodeId)) {
        let source = self.token.borrow().clone();
        let mut dom = self.dom.borrow_mut();
        let node = match dom.text_mut(last) {
            Some(node) => node,
            None => {
                let id = dom.push(Data::Text(Text::default()));
                put(&mut dom, id);
                dom.text_mut(Some(id)).expect("a text node")
            }
        };
        node.text.push_str(text);
        node.pieces.push((node.text.len(), source));
    }
}

/// An element's name, owned, as the tree builder reads it.
#[derive(Debug)]
struct Name(QualName);

impl ElemName for Name {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

impl<'s> TreeSink for Builder<'s> {
    type ElemName<'a>
        = Name
    where
        Self: 'a;
    type Handle = NodeId;
    type Output = Self;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> NodeId {
        DOCUMENT
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> Name {
        match &self.dom.borrow().nodes[*target].data {
            Data::Element(element) => Name(element.name.clone()),
            _ => Name(QualName::new(None, ns!(), local_name!(""))),
        }
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> NodeId {
        let located = self.located(&name.local);
        let attributes = placed_in(self.source, attrs, located.as_deref());
        let source = located.map(|located| located.name.clone());
        let mut dom = self.dom.borrow_mut();
        let contents = flags.template.then(|| dom.push(Data::Fragment));
        dom.push(Data::Element(Element {
            name,
            attributes,
            contents,
            repeats: flags.had_duplicate_attributes,
            source,
        }))
    }

    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.dom.borrow_mut().push(Data::Comment(text.to_string()))
    }

    fn create_pi(&self, target: StrTendril, data: StrTendril) -> NodeId {
        // HTML has none: a browser reads one as a comment.
        self.dom
            .borrow_mut()
            .push(Data::Comment(format!("?{target} {data}")))
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        match child {
            NodeOrText::AppendNode(id) => {
                self.dom.borrow_mut().append(*parent, id);
                self.placed(id);
            }
            NodeOrText::AppendText(text) => {
                let last = self.dom.borrow().nodes[*parent].last;
                let parent = *parent;
                self.append_text(last, &text, |dom, id| dom.append(parent, id));
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        if self.dom.borrow().nodes[*element].parent.is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        let mut dom = self.dom.borrow_mut();
        let id = dom.push(Data::Doctype(Doctype {
            name: name.to_string(),
            public_id: public_id.to_string(),
            system_id: system_id.to_string(),
        }));
        dom.append(DOCUMENT, id);
    }

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        let mut dom = self.dom.borrow_mut();
        // The tree builder asks only of a template.
        let contents = dom.element(*target).and_then(|element| element.contents);
        contents.unwrap_or_else(|| dom.push(Data::Fragment))
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &NodeId, new_node: NodeOrText<NodeId>) {
        match new_node {
            NodeOrText::AppendNode(id) => {
                self.dom.borrow_mut().insert_before(*sibling, id);
                self.placed(id);
            }
            NodeOrText::AppendText(text) => {
                let prev = self.dom.borrow().nodes[*sibling].prev;
                let sibling = *sibling;
                self.append_text(prev, &text, |dom, id| dom.insert_before(sibling, id));
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut dom = self.dom.borrow_mut();
        let Data::Element(element) = &mut dom.nodes[*target].data else {
            return;
        };
        let located = self.located(&element.name.local);
        for attr in placed_in(self.source, attrs, located.as_deref()) {
            if !element.attributes.iter().any(|had| had.name == attr.name) {
                element.attributes.push(attr);
            }
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        self.dom.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        let mut dom = self.dom.borrow_mut();
        while let Some(child) = dom.nodes[*node].first {
            dom.append(*new_parent, child);
        }
    }
}

/// `attributes` with where each was read from in `located`, of `source`: the
/// first attribute of its name there, as a browser reads it.
fn placed_in(source: &str, attributes: Vec<Attribute>, located: Option<&Located>) -> Vec<Attr> {
    let read = located.map_or(&[][..], |located| &located.attributes);
    attributes
        .into_iter()
        .map(|attr| {
            let mut key = match &attr.name.prefix {
                Some(prefix) => format!("{prefix}:{}", attr.name.local),
                None => attr.name.local.to_string(),
            };
            key.make_ascii_lowercase();
            let placed = read
                .iter()
                .find(|attribute| source[attribute.name.clone()].eq_ignore_ascii_case(&key))
                .and_then(|attribute| {
                    Some(AttributeSource {
                        name: attribute.name.clone(),
                        value: attribute.value.clone()?,
                    })
                });
            Attr {
                name: attr.name,
                key,
                value: attr.value.to_string(),
                source: placed,
            }
        })
        .collect()
}
