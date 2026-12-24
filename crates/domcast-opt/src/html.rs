//! HTML text to recorded nodes, with the HTML standard's fragment parser (html5ever).

use domcast_format::{DomNode, Namespace};
use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, LocalName, QualName, ns, parse_fragment as parser};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Parses `html` as `innerHTML` of an element `tag` in namespace `ns` does. The nodes get the ids
/// after `last_id`, in document order.
pub(crate) fn parse_fragment(html: &str, tag: &str, ns: Option<Namespace>, last_id: &mut u32) -> Vec<DomNode> {
    let ns = match ns {
        None => ns!(html),
        Some(Namespace::Svg) => ns!(svg),
        Some(Namespace::Math) => ns!(mathml),
    };
    let context = QualName::new(None, ns, LocalName::from(tag));
    let document = parser(Sink(Node::new(Kind::Document)), Default::default(), context, vec![], true).one(html);
    // The parser puts the fragment in a root <html> element.
    let root = document.children.borrow()[0].clone();
    root.export_children(last_id)
}

enum Kind {
    Document,
    Element(QualName, RefCell<Vec<Attribute>>),
    Text(RefCell<String>),
    Comment(String),
}

/// A node while it is being parsed (the parser moves nodes around).
struct Node {
    kind: Kind,
    parent: RefCell<Weak<Node>>,
    children: RefCell<Vec<Handle>>,
}

type Handle = Rc<Node>;

impl Node {
    fn new(kind: Kind) -> Handle {
        Rc::new(Node { kind, parent: Default::default(), children: Default::default() })
    }

    fn name(&self) -> &QualName {
        match &self.kind {
            Kind::Element(name, _) => name,
            _ => unreachable!("the parser only asks elements"),
        }
    }

    fn export_children(&self, last_id: &mut u32) -> Vec<DomNode> {
        self.children.borrow().iter().map(|c| c.export(last_id)).collect()
    }

    fn export(&self, last_id: &mut u32) -> DomNode {
        *last_id += 1;
        let id = *last_id;
        match &self.kind {
            Kind::Text(text) => DomNode::text(id, text.borrow().as_str()),
            Kind::Comment(text) => DomNode::Comment { id, text: text.clone() },
            Kind::Element(name, attrs) => DomNode::Element {
                id,
                tag: name.local.to_string(),
                attrs: attrs.borrow().iter().map(|a| (attr_name(&a.name), a.value.to_string())).collect(),
                children: self.export_children(last_id),
                ns: match name.ns {
                    ns!(svg) => Some(Namespace::Svg),
                    ns!(mathml) => Some(Namespace::Math),
                    _ => None,
                },
            },
            Kind::Document => unreachable!("a document is never a child"),
        }
    }
}

fn attr_name(name: &QualName) -> String {
    match &name.prefix {
        Some(prefix) => format!("{prefix}:{}", name.local),
        None => name.local.to_string(),
    }
}

/// Puts `child` into `parent` at `at`; text joins the text before it.
fn insert(parent: &Handle, at: usize, child: NodeOrText<Handle>) {
    let mut children = parent.children.borrow_mut();
    let node = match child {
        NodeOrText::AppendNode(node) => node,
        NodeOrText::AppendText(text) => {
            if let Some(Kind::Text(before)) = at.checked_sub(1).map(|i| &children[i].kind) {
                before.borrow_mut().push_str(&text);
                return;
            }
            Node::new(Kind::Text(RefCell::new(text.to_string())))
        }
    };
    *node.parent.borrow_mut() = Rc::downgrade(parent);
    children.insert(at, node);
}

fn index_in(parent: &Handle, child: &Handle) -> usize {
    parent.children.borrow().iter().position(|c| Rc::ptr_eq(c, child)).expect("a child is in its parent")
}

struct Sink(Handle);

impl TreeSink for Sink {
    type Handle = Handle;
    type Output = Handle;
    type ElemName<'a> = &'a QualName;

    fn finish(self) -> Handle {
        self.0
    }
    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn set_quirks_mode(&self, _mode: QuirksMode) {}
    fn get_document(&self) -> Handle {
        self.0.clone()
    }
    fn elem_name<'a>(&'a self, target: &'a Handle) -> &'a QualName {
        target.name()
    }
    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        Rc::ptr_eq(x, y)
    }
    /// A `<template>`'s contents are kept as its children, as in a recording.
    fn get_template_contents(&self, target: &Handle) -> Handle {
        target.clone()
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _flags: ElementFlags) -> Handle {
        Node::new(Kind::Element(name, RefCell::new(attrs)))
    }
    fn create_comment(&self, text: StrTendril) -> Handle {
        Node::new(Kind::Comment(text.to_string()))
    }
    /// HTML has no processing instructions: `<?x?>` is a comment.
    fn create_pi(&self, target: StrTendril, data: StrTendril) -> Handle {
        Node::new(Kind::Comment(format!("?{target} {data}")))
    }
    fn append(&self, parent: &Handle, child: NodeOrText<Handle>) {
        let end = parent.children.borrow().len();
        insert(parent, end, child);
    }
    fn append_before_sibling(&self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        if let NodeOrText::AppendNode(node) = &new_node {
            self.remove_from_parent(node);
        }
        let parent = sibling.parent.borrow().upgrade().expect("a sibling has a parent");
        insert(&parent, index_in(&parent, sibling), new_node);
    }
    fn append_based_on_parent_node(&self, element: &Handle, prev_element: &Handle, child: NodeOrText<Handle>) {
        if element.parent.borrow().upgrade().is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }
    /// A fragment has no doctype.
    fn append_doctype_to_document(&self, _name: StrTendril, _public_id: StrTendril, _system_id: StrTendril) {}
    fn add_attrs_if_missing(&self, target: &Handle, attrs: Vec<Attribute>) {
        if let Kind::Element(_, have) = &target.kind {
            let mut have = have.borrow_mut();
            for a in attrs {
                if !have.iter().any(|h| h.name == a.name) {
                    have.push(a);
                }
            }
        }
    }
    fn remove_from_parent(&self, target: &Handle) {
        if let Some(parent) = target.parent.take().upgrade() {
            let at = index_in(&parent, target);
            parent.children.borrow_mut().remove(at);
        }
    }
    fn reparent_children(&self, node: &Handle, new_parent: &Handle) {
        for child in node.children.take() {
            self.append(new_parent, NodeOrText::AppendNode(child));
        }
    }
}
