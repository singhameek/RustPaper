//! Tolerant HTML parser and DOM arena for the built-in web engine.
//!
//! The parser accepts real-world wallpaper pages: missing `<html>`, `<head>`
//! or `<body>`, unclosed tags, implicit `<p>`/`<li>` closing, raw text in
//! `<script>`/`<style>` and basic character references. It never panics on
//! bad input.

use std::collections::BTreeMap;

use crate::css::{matches_selector, parse_selector, Selector};

pub type NodeId = usize;

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Document,
    Element { tag: String, attrs: Vec<(String, String)> },
    Text(String),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: NodeId,
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

impl Node {
    pub fn is_element(&self) -> bool {
        matches!(self.kind, NodeKind::Element { .. })
    }

    pub fn tag(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }
}

/// A parsed document. Node ids are stable arena indices.
#[derive(Debug, Clone)]
pub struct Dom {
    pub nodes: Vec<Node>,
    pub root: NodeId,
    pub html: NodeId,
    pub head: NodeId,
    pub body: NodeId,
    pub title: String,
}

const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

const HEAD_ONLY: &[&str] = &[
    "base", "link", "meta", "title", "style", "script", "noscript", "template",
];

const RAW_TEXT: &[&str] = &["script", "style", "textarea", "title"];

const BLOCK_CLOSES_P: &[&str] = &[
    "address", "article", "aside", "blockquote", "details", "div", "dl", "fieldset", "figcaption",
    "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr", "main",
    "menu", "nav", "ol", "p", "pre", "section", "table", "ul",
];

/// Decode the common HTML character references. Unknown references are kept
/// as written.
pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = input[i..].find(';').map(|p| i + p).filter(|&p| p - i <= 10) {
                let entity = &input[i + 1..semi];
                let decoded = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    "nbsp" => Some('\u{a0}'),
                    "copy" => Some('©'),
                    "ndash" => Some('–'),
                    "mdash" => Some('—'),
                    "hellip" => Some('…'),
                    "times" => Some('×'),
                    "middot" => Some('·'),
                    "bull" => Some('•'),
                    "laquo" => Some('«'),
                    "raquo" => Some('»'),
                    "deg" => Some('°'),
                    "larr" => Some('←'),
                    "rarr" => Some('→'),
                    "uarr" => Some('↑'),
                    "darr" => Some('↓'),
                    other => {
                        if let Some(hex) = other.strip_prefix("#x").or_else(|| other.strip_prefix("#X")) {
                            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                        } else if let Some(dec) = other.strip_prefix('#') {
                            dec.parse::<u32>().ok().and_then(char::from_u32)
                        } else {
                            None
                        }
                    }
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i = semi + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')
}

impl Dom {
    /// Parses `html` into a document with synthetic `html`, `head` and `body`
    /// nodes even when the markup omits them.
    pub fn parse(html: &str) -> Dom {
        let mut nodes = Vec::new();
        let mut dom = Dom {
            root: 0,
            html: 1,
            head: 2,
            body: 3,
            title: String::new(),
            nodes: Vec::new(),
        };
        nodes.push(Node { id: 0, kind: NodeKind::Document, parent: None, children: Vec::new() });
        nodes.push(Node {
            id: 1,
            kind: NodeKind::Element { tag: "html".into(), attrs: Vec::new() },
            parent: Some(0),
            children: Vec::new(),
        });
        nodes.push(Node {
            id: 2,
            kind: NodeKind::Element { tag: "head".into(), attrs: Vec::new() },
            parent: Some(1),
            children: Vec::new(),
        });
        nodes.push(Node {
            id: 3,
            kind: NodeKind::Element { tag: "body".into(), attrs: Vec::new() },
            parent: Some(1),
            children: Vec::new(),
        });
        nodes[0].children.push(1);
        nodes[1].children.extend([2, 3]);
        dom.nodes = nodes;

        let mut stack: Vec<NodeId> = vec![0, 1, 2];
        let mut in_body = false;
        let bytes = html.as_bytes();
        let mut i = 0usize;

        while i < bytes.len() {
            if bytes[i] == b'<' {
                // Comment
                if html[i..].starts_with("<!--") {
                    if let Some(end) = html[i + 4..].find("-->") {
                        i = i + 4 + end + 3;
                    } else {
                        break;
                    }
                    continue;
                }
                // Doctype or other declaration
                if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
                    if let Some(end) = html[i..].find('>') {
                        i = i + end + 1;
                    } else {
                        break;
                    }
                    continue;
                }
                // Closing tag
                if html[i..].starts_with("</") {
                    let mut j = i + 2;
                    while j < bytes.len() && bytes[j] != b'>' {
                        j += 1;
                    }
                    let name = html[i + 2..j].trim().to_ascii_lowercase();
                    let name = name.split_whitespace().next().unwrap_or("").to_string();
                    i = (j + 1).min(bytes.len());
                    match name.as_str() {
                        "html" => {
                            stack.truncate(2);
                        }
                        "head" => {
                            stack.truncate(2);
                        }
                        "body" => {
                            stack.truncate(2);
                            in_body = false;
                        }
                        _ => {
                            if let Some(pos) = stack
                                .iter()
                                .rposition(|&id| dom.nodes[id].tag() == Some(name.as_str()))
                            {
                                // Positions 0..=2 are the document, <html> and
                                // <head>/<body>, which are never popped here.
                                if pos >= 3 {
                                    stack.truncate(pos);
                                }
                            }
                        }
                    }
                    continue;
                }
                // Opening tag
                let mut j = i + 1;
                let name_start = j;
                while j < bytes.len() && is_name_char(html[j..].chars().next().unwrap_or(' ')) {
                    j += html[j..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                }
                let tag = html[name_start..j].to_ascii_lowercase();
                if tag.is_empty() {
                    // A bare '<' is text.
                    let ch = '<';
                    let body_id = dom.body;
                    push_text(&mut dom, current_parent(&stack, body_id), &ch.to_string());
                    i += 1;
                    continue;
                }
                // Attributes
                let mut attrs: Vec<(String, String)> = Vec::new();
                let mut self_closing = false;
                loop {
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j >= bytes.len() {
                        break;
                    }
                    if bytes[j] == b'>' {
                        j += 1;
                        break;
                    }
                    if bytes[j] == b'/' && j + 1 < bytes.len() && bytes[j + 1] == b'>' {
                        self_closing = true;
                        j += 2;
                        break;
                    }
                    if bytes[j] == b'/' {
                        j += 1;
                        continue;
                    }
                    let attr_start = j;
                    while j < bytes.len() {
                        let c = html[j..].chars().next().unwrap_or(' ');
                        if c.is_whitespace() || c == '=' || c == '>' || c == '/' {
                            break;
                        }
                        j += c.len_utf8();
                    }
                    let attr_name = html[attr_start..j].to_ascii_lowercase();
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let mut value = String::new();
                    if j < bytes.len() && bytes[j] == b'=' {
                        j += 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                            let quote = bytes[j];
                            j += 1;
                            let val_start = j;
                            while j < bytes.len() && bytes[j] != quote {
                                j += 1;
                            }
                            value = decode_entities(&html[val_start..j]);
                            if j < bytes.len() {
                                j += 1;
                            }
                        } else {
                            let val_start = j;
                            while j < bytes.len() && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                                j += 1;
                            }
                            value = decode_entities(&html[val_start..j]);
                        }
                    }
                    if !attr_name.is_empty() && !attrs.iter().any(|(n, _)| *n == attr_name) {
                        attrs.push((attr_name, value));
                    }
                }
                i = j;

                match tag.as_str() {
                    "html" => {
                        for (name, value) in attrs {
                            dom.set_attr(dom.html, &name, &value);
                        }
                        stack.truncate(2);
                        continue;
                    }
                    "head" => {
                        for (name, value) in attrs {
                            dom.set_attr(dom.head, &name, &value);
                        }
                        stack.truncate(2);
                        stack.push(dom.head);
                        continue;
                    }
                    "body" => {
                        for (name, value) in attrs {
                            dom.set_attr(dom.body, &name, &value);
                        }
                        stack.truncate(2);
                        stack.push(dom.body);
                        in_body = true;
                        continue;
                    }
                    _ => {}
                }

                // Implicitly leave <head> for body content.
                if stack.last() == Some(&dom.head) && !HEAD_ONLY.contains(&tag.as_str()) {
                    stack.truncate(2);
                    stack.push(dom.body);
                    in_body = true;
                }
                if !in_body && stack.len() == 2 && !HEAD_ONLY.contains(&tag.as_str()) {
                    stack.push(dom.body);
                    in_body = true;
                }
                if in_body {
                    // Implicit closing for paragraphs and list items.
                    if BLOCK_CLOSES_P.contains(&tag.as_str()) && stack.last().map(|&id| dom.nodes[id].tag()) == Some(Some("p")) {
                        stack.pop();
                    }
                    if tag == "li" && stack.last().map(|&id| dom.nodes[id].tag()) == Some(Some("li")) {
                        stack.pop();
                    }
                }

                let parent = current_parent(&stack, dom.body);
                let id = dom.nodes.len();
                dom.nodes.push(Node {
                    id,
                    kind: NodeKind::Element { tag: tag.clone(), attrs },
                    parent: Some(parent),
                    children: Vec::new(),
                });
                dom.nodes[parent].children.push(id);

                if RAW_TEXT.contains(&tag.as_str()) && !self_closing {
                    // Raw text runs until the matching closing tag.
                    let close_pat = format!("</{tag}");
                    let lower_rest = html[i..].to_ascii_lowercase();
                    let (text, next) = match lower_rest.find(&close_pat) {
                        Some(pos) => {
                            let text = &html[i..i + pos];
                            let after = i + pos + close_pat.len();
                            let end = html[after..].find('>').map(|p| after + p + 1).unwrap_or(bytes.len());
                            (text.to_string(), end)
                        }
                        None => (html[i..].to_string(), bytes.len()),
                    };
                    if tag == "title" {
                        dom.title = decode_entities(text.trim());
                    }
                    if !text.is_empty() {
                        let text_id = dom.nodes.len();
                        dom.nodes.push(Node {
                            id: text_id,
                            kind: NodeKind::Text(if tag == "title" || tag == "textarea" {
                                decode_entities(&text)
                            } else {
                                text
                            }),
                            parent: Some(id),
                            children: Vec::new(),
                        });
                        dom.nodes[id].children.push(text_id);
                    }
                    i = next;
                    continue;
                }

                if !VOID_ELEMENTS.contains(&tag.as_str()) && !self_closing {
                    stack.push(id);
                }
                continue;
            }

            // Text until the next '<'
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'<' {
                i += 1;
            }
            let raw = &html[start..i];
            let parent = current_parent(&stack, dom.body);
            if stack.last() == Some(&dom.head) && raw.trim().is_empty() {
                continue;
            }
            if let Some(&p) = stack.last() {
                if dom.nodes[p].tag() == Some("head") {
                    continue;
                }
            }
            let text = decode_entities(raw);
            push_text(&mut dom, parent, &text);
        }
        dom.title = dom.title.trim().to_string();
        dom
    }

    pub fn tag(&self, id: NodeId) -> Option<&str> {
        self.nodes.get(id).and_then(|n| n.tag())
    }

    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { attrs, .. } => attrs
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        if let Some(Node { kind: NodeKind::Element { attrs, .. }, .. }) = self.nodes.get_mut(id) {
            if let Some(slot) = attrs.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                slot.1 = value.to_string();
            } else {
                attrs.push((name.to_ascii_lowercase(), value.to_string()));
            }
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        if let Some(Node { kind: NodeKind::Element { attrs, .. }, .. }) = self.nodes.get_mut(id) {
            attrs.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        }
    }

    pub fn element_children(&self, id: NodeId) -> Vec<NodeId> {
        self.nodes
            .get(id)
            .map(|n| n.children.iter().copied().filter(|&c| self.nodes[c].is_element()).collect())
            .unwrap_or_default()
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        // Asking a raw-text element for its own text returns the code/style
        // text; script and style children are only skipped when walking
        // other elements.
        if let Some(tag) = self.tag(id) {
            if matches!(tag, "script" | "style" | "textarea" | "title") {
                for &c in &self.nodes[id].children {
                    if let Some(NodeKind::Text(t)) = self.nodes.get(c).map(|n| &n.kind) {
                        out.push_str(t);
                    }
                }
                return out;
            }
        }
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        match self.nodes.get(id).map(|n| &n.kind) {
            Some(NodeKind::Text(t)) => out.push_str(t),
            Some(NodeKind::Element { tag, .. }) if tag == "script" || tag == "style" => {}
            Some(_) => {
                for &child in &self.nodes[id].children {
                    self.collect_text(child, out);
                }
            }
            None => {}
        }
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Node {
            id,
            kind: NodeKind::Element { tag: tag.to_ascii_lowercase(), attrs: Vec::new() },
            parent: None,
            children: Vec::new(),
        });
        id
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(Node {
            id,
            kind: NodeKind::Text(text.to_string()),
            parent: None,
            children: Vec::new(),
        });
        id
    }

    /// Removes `id` from its current parent, if any.
    pub fn detach(&mut self, id: NodeId) {
        if let Some(parent) = self.nodes.get(id).and_then(|n| n.parent) {
            if let Some(p) = self.nodes.get_mut(parent) {
                p.children.retain(|&c| c != id);
            }
            if let Some(n) = self.nodes.get_mut(id) {
                n.parent = None;
            }
        }
    }

    /// Appends `child` under `parent`, detaching it first. Returns false when
    /// the ids are invalid or the move would create a cycle.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        if parent >= self.nodes.len() || child >= self.nodes.len() || parent == child {
            return false;
        }
        if self.is_ancestor(child, parent) {
            return false;
        }
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
        true
    }

    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) -> bool {
        if parent >= self.nodes.len() || child >= self.nodes.len() || parent == child {
            return false;
        }
        let Some(reference) = reference else {
            return self.append_child(parent, child);
        };
        if self.is_ancestor(child, parent) {
            return false;
        }
        let Some(pos) = self.nodes[parent].children.iter().position(|&c| c == reference) else {
            return false;
        };
        self.detach(child);
        let pos = self.nodes[parent]
            .children
            .iter()
            .position(|&c| c == reference)
            .unwrap_or(pos.min(self.nodes[parent].children.len()));
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.insert(pos, child);
        true
    }

    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) -> bool {
        let removed = self
            .nodes
            .get_mut(parent)
            .map(|p| {
                let before = p.children.len();
                p.children.retain(|&c| c != child);
                before != p.children.len()
            })
            .unwrap_or(false);
        if removed {
            if let Some(n) = self.nodes.get_mut(child) {
                n.parent = None;
            }
        }
        removed
    }

    fn is_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(id) = cur {
            if id == ancestor {
                return true;
            }
            cur = self.nodes.get(id).and_then(|n| n.parent);
        }
        false
    }

    /// Replaces the children of `parent` with the parsed fragment `html`.
    pub fn set_inner_html(&mut self, parent: NodeId, html: &str) {
        let old: Vec<NodeId> = self.nodes.get(parent).map(|n| n.children.clone()).unwrap_or_default();
        for child in old {
            self.detach(child);
        }
        let fragment = Dom::parse_fragment(html);
        self.splice_fragment(parent, fragment);
    }

    /// Parses `html` as a body fragment and returns the detached root nodes.
    pub fn parse_fragment(html: &str) -> Vec<Node> {
        let wrapped = format!("<body>{html}");
        let doc = Dom::parse(&wrapped);
        let mut out = Vec::new();
        fn copy(dom: &Dom, id: NodeId, out: &mut Vec<Node>, new_parent: Option<NodeId>) -> NodeId {
            let new_id = out.len();
            let node = &dom.nodes[id];
            out.push(Node { id: new_id, kind: node.kind.clone(), parent: new_parent, children: Vec::new() });
            let children: Vec<NodeId> = node.children.clone();
            for child in children {
                let cid = copy(dom, child, out, Some(new_id));
                out[new_id].children.push(cid);
            }
            new_id
        }
        for &child in &doc.nodes[doc.body].children {
            copy(&doc, child, &mut out, None);
        }
        out
    }

    /// Copies nodes from a fragment (with its own 0-based ids) under `parent`.
    /// Returns the new root ids in this document.
    pub fn splice_fragment(&mut self, parent: NodeId, fragment: Vec<Node>) -> Vec<NodeId> {
        let offset = self.nodes.len();
        let mut roots = Vec::new();
        for mut node in fragment {
            node.id += offset;
            node.parent = node.parent.map(|p| p + offset);
            node.children = node.children.into_iter().map(|c| c + offset).collect();
            if node.parent.is_none() {
                roots.push(node.id);
            }
            self.nodes.push(node);
        }
        for &root in &roots {
            self.nodes[root].parent = Some(parent);
            self.nodes[parent].children.push(root);
        }
        roots
    }

    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .find(|n| n.is_element() && self.attr(n.id, "id") == Some(id))
            .map(|n| n.id)
    }

    pub fn query_selector(&self, root: NodeId, selector: &str) -> Option<NodeId> {
        self.query_selector_all(root, selector).into_iter().next()
    }

    pub fn query_selector_all(&self, root: NodeId, selector: &str) -> Vec<NodeId> {
        let selectors: Vec<Selector> = selector
            .split(',')
            .filter_map(|part| parse_selector(part.trim()))
            .collect();
        if selectors.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        self.walk_elements(root, &mut |id| {
            if selectors.iter().any(|s| matches_selector(self, id, s)) {
                out.push(id);
            }
        });
        out
    }

    pub fn get_elements_by_class_name(&self, class: &str) -> Vec<NodeId> {
        self.query_selector_all(self.root, &format!(".{}", class.trim()))
    }

    pub fn get_elements_by_tag_name(&self, tag: &str) -> Vec<NodeId> {
        self.query_selector_all(self.root, tag)
    }

    pub fn walk_elements(&self, root: NodeId, f: &mut dyn FnMut(NodeId)) {
        if self.nodes.get(root).map(|n| n.is_element()).unwrap_or(false) {
            f(root);
        }
        if let Some(node) = self.nodes.get(root) {
            for &child in &node.children {
                self.walk_elements(child, f);
            }
        }
    }

    /// Returns the previous element sibling of `id`.
    pub fn prev_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let siblings = &self.nodes[parent].children;
        let pos = siblings.iter().position(|&c| c == id)?;
        siblings[..pos].iter().rev().copied().find(|&c| self.nodes[c].is_element())
    }

    pub fn next_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.nodes.get(id)?.parent?;
        let siblings = &self.nodes[parent].children;
        let pos = siblings.iter().position(|&c| c == id)?;
        siblings[pos + 1..].iter().copied().find(|&c| self.nodes[c].is_element())
    }

    /// Tree used to seed the JavaScript DOM façade.
    pub fn serialize_tree(&self, id: NodeId) -> serde_json::Value {
        let node = &self.nodes[id];
        let mut obj = serde_json::Map::new();
        obj.insert("id".into(), serde_json::json!(id));
        match &node.kind {
            NodeKind::Document => {
                obj.insert("type".into(), serde_json::json!("document"));
            }
            NodeKind::Text(text) => {
                obj.insert("type".into(), serde_json::json!("text"));
                obj.insert("text".into(), serde_json::json!(text));
            }
            NodeKind::Element { tag, attrs } => {
                obj.insert("type".into(), serde_json::json!("element"));
                obj.insert("tag".into(), serde_json::json!(tag));
                let mut map = serde_json::Map::new();
                for (name, value) in attrs {
                    map.insert(name.clone(), serde_json::json!(value));
                }
                obj.insert("attrs".into(), serde_json::Value::Object(map));
            }
        }
        let children: Vec<serde_json::Value> = node.children.iter().map(|&c| self.serialize_tree(c)).collect();
        obj.insert("children".into(), serde_json::Value::Array(children));
        serde_json::Value::Object(obj)
    }

    /// Collects scripts in document order: `(is_inline, text_or_src, attributes)`.
    pub fn collect_scripts(&self) -> Vec<(bool, String)> {
        let mut out = Vec::new();
        self.walk_elements(self.root, &mut |id| {
            if self.tag(id) == Some("script") {
                if let Some(src) = self.attr(id, "src") {
                    if !src.trim().is_empty() {
                        out.push((false, src.trim().to_string()));
                        return;
                    }
                }
                out.push((true, self.text_content(id)));
            }
        });
        out
    }

    /// Collects inline `<style>` contents in document order.
    pub fn collect_styles(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.walk_elements(self.root, &mut |id| {
            if self.tag(id) == Some("style") {
                out.push(self.text_content(id));
            }
        });
        out
    }
}

fn current_parent(stack: &[NodeId], body: NodeId) -> NodeId {
    stack.last().copied().unwrap_or(body)
}

fn push_text(dom: &mut Dom, parent: NodeId, text: &str) {
    if text.is_empty() {
        return;
    }
    // Merge with a preceding text node to keep the tree small.
    if let Some(&last) = dom.nodes[parent].children.last() {
        if let NodeKind::Text(existing) = &mut dom.nodes[last].kind {
            existing.push_str(text);
            return;
        }
    }
    let id = dom.nodes.len();
    dom.nodes.push(Node { id, kind: NodeKind::Text(text.to_string()), parent: Some(parent), children: Vec::new() });
    dom.nodes[parent].children.push(id);
}

/// Serializes a node's attributes to a map (used by tests and debugging).
pub fn attrs_map(dom: &Dom, id: NodeId) -> BTreeMap<String, String> {
    match &dom.nodes[id].kind {
        NodeKind::Element { attrs, .. } => attrs.iter().cloned().collect(),
        _ => BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_document_and_sections() {
        let dom = Dom::parse(
            r#"<!DOCTYPE html><html><head><title>Hello &amp; bye</title><style>body{color:red}</style></head>
            <body class="dark"><div id="a">Hi <b>there</b></div><script>var x = 1 < 2;</script></body></html>"#,
        );
        assert_eq!(dom.title, "Hello & bye");
        assert_eq!(dom.attr(dom.body, "class"), Some("dark"));
        let a = dom.get_element_by_id("a").unwrap();
        assert_eq!(dom.text_content(a).trim(), "Hi there");
        let style = dom.query_selector(dom.root, "style").unwrap();
        assert_eq!(dom.text_content(style), "body{color:red}");
        let scripts = dom.collect_scripts();
        assert_eq!(scripts.len(), 1);
        assert!(scripts[0].1.contains("1 < 2"));
        let b = dom.query_selector(dom.root, "#a > b").unwrap();
        assert_eq!(dom.tag(b), Some("b"));
    }

    #[test]
    fn infers_missing_structure_and_closes_implicitly() {
        let dom = Dom::parse("<h1>Title</h1><p>One<p>Two<div id='x'>Box</div><ul><li>A<li>B</ul>");
        let h1 = dom.query_selector(dom.root, "h1").unwrap();
        assert_eq!(dom.text_content(h1), "Title");
        let ps = dom.query_selector_all(dom.root, "p");
        assert_eq!(ps.len(), 2);
        assert_eq!(dom.text_content(ps[0]), "One");
        assert_eq!(dom.text_content(ps[1]), "Two");
        let items = dom.query_selector_all(dom.root, "ul > li");
        assert_eq!(items.len(), 2);
        assert_eq!(dom.text_content(items[1]), "B");
        // Body content ends up under body, not head.
        assert_eq!(dom.nodes[h1].parent, Some(dom.body));
    }

    #[test]
    fn raw_text_script_and_style_keep_markup() {
        let dom = Dom::parse("<body><script>if (a < b && c > d) { s = '<div>'; }</script><style>.a > .b { width: 10px }</style></body>");
        let script = dom.query_selector(dom.root, "script").unwrap();
        assert!(dom.text_content(script).contains("a < b && c > d"));
        let style = dom.query_selector(dom.root, "style").unwrap();
        assert!(dom.text_content(style).contains(".a > .b"));
        assert!(dom.query_selector(dom.root, "div").is_none());
    }

    #[test]
    fn mutations_keep_parent_links_consistent() {
        let mut dom = Dom::parse("<body><div id='a'><span id='b'>x</span></div><div id='c'></div></body>");
        let a = dom.get_element_by_id("a").unwrap();
        let c = dom.get_element_by_id("c").unwrap();
        let b = dom.get_element_by_id("b").unwrap();
        assert!(dom.append_child(c, b));
        assert_eq!(dom.nodes[b].parent, Some(c));
        assert!(dom.nodes[a].children.is_empty());
        // Moving a node into its own descendant must fail.
        assert!(!dom.append_child(b, c));
        dom.set_inner_html(c, "<em id='e'>hey</em>tail");
        let e = dom.get_element_by_id("e").unwrap();
        assert_eq!(dom.text_content(c), "heytail");
        assert_eq!(dom.nodes[e].parent, Some(c));
        let text = dom.create_text("!");
        assert!(dom.append_child(c, text));
        assert_eq!(dom.text_content(c), "heytail!");
        assert!(dom.remove_child(c, text));
        assert_eq!(dom.text_content(c), "heytail");
    }

    #[test]
    fn entities_and_fragment_parsing() {
        assert_eq!(decode_entities("a &lt; b &amp;&amp; &#65;&#x42; &unknown;"), "a < b && AB &unknown;");
        let mut dom = Dom::parse("<body><div id='root'></div></body>");
        let root = dom.get_element_by_id("root").unwrap();
        dom.set_inner_html(root, "<p class='x'>One &quot;two&quot;</p><img src='a.png'>");
        let p = dom.query_selector(root, "p.x").unwrap();
        assert_eq!(dom.text_content(p), "One \"two\"");
        let img = dom.query_selector(root, "img").unwrap();
        assert_eq!(dom.attr(img, "src"), Some("a.png"));
    }

    #[test]
    fn serializes_tree_for_js() {
        let dom = Dom::parse("<body><div id='a' class='k'>t</div></body>");
        let json = dom.serialize_tree(dom.body);
        assert_eq!(json["type"], "element");
        assert_eq!(json["tag"], "body");
        let div = &json["children"][0];
        assert_eq!(div["id"], dom.get_element_by_id("a").unwrap());
        assert_eq!(div["attrs"]["class"], "k");
        assert_eq!(div["children"][0]["type"], "text");
    }
}
