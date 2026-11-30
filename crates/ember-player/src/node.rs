//! Owned Rust mirror of `mpv_node`, both directions: copying mpv's nodes out (track-list,
//! video-params) before the next `mpv_wait_event` invalidates them, and building nodes to send
//! (node-array properties and named-argument commands), which avoids mpv's comma-separated
//! string-list syntax for values like Jellyfin's `Authorization` header that contain commas.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use crate::ffi;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    None,
    String(String),
    Flag(bool),
    Int(i64),
    Double(f64),
    Array(Vec<Node>),
    Map(Vec<(String, Node)>),
}

impl Node {
    /// Map lookup; `None` for non-maps and missing keys.
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Node::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Node::Int(i) => Some(i),
            Node::Double(d) => Some(d as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Node::Int(i) => Some(i as f64),
            Node::Double(d) => Some(d),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Node::Flag(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> &[Node] {
        match self {
            Node::Array(a) => a,
            _ => &[],
        }
    }

    /// Deep-copies an mpv-owned node.
    ///
    /// # Safety
    /// `n` must point to a valid `mpv_node` tree (as handed out by libmpv) for the duration of
    /// the call.
    pub(crate) unsafe fn from_raw(n: *const ffi::mpv_node) -> Node {
        let n = &*n;
        match n.format {
            ffi::MPV_FORMAT_STRING | ffi::MPV_FORMAT_OSD_STRING => Node::String(cstr(n.u.string)),
            ffi::MPV_FORMAT_FLAG => Node::Flag(n.u.flag != 0),
            ffi::MPV_FORMAT_INT64 => Node::Int(n.u.int64),
            ffi::MPV_FORMAT_DOUBLE => Node::Double(n.u.double_),
            ffi::MPV_FORMAT_NODE_ARRAY | ffi::MPV_FORMAT_NODE_MAP => {
                let list = &*n.u.list;
                let len = list.num.max(0) as usize;
                let mut items = Vec::with_capacity(len);
                for i in 0..len {
                    items.push(Node::from_raw(list.values.add(i)));
                }
                if n.format == ffi::MPV_FORMAT_NODE_ARRAY {
                    Node::Array(items)
                } else {
                    let keys = (0..len).map(|i| cstr(*list.keys.add(i)));
                    Node::Map(keys.zip(items).collect())
                }
            }
            _ => Node::None,
        }
    }
}

pub(crate) unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// A `Node` laid out as C `mpv_node`s, owning every allocation it points into. Keep it alive
/// for the duration of the libmpv call that reads it (libmpv copies what it keeps).
pub(crate) struct RawNode {
    root: Box<ffi::mpv_node>,
    _strings: Vec<CString>,
    // Boxed: pointers into these lists are handed out while the Vec still grows.
    #[allow(clippy::vec_box)]
    _lists: Vec<Box<ffi::mpv_node_list>>,
    _values: Vec<Vec<ffi::mpv_node>>,
    _keys: Vec<Vec<*mut c_char>>,
}

impl RawNode {
    pub fn new(node: &Node) -> RawNode {
        let mut raw = RawNode {
            root: Box::new(empty()),
            _strings: Vec::new(),
            _lists: Vec::new(),
            _values: Vec::new(),
            _keys: Vec::new(),
        };
        let root = raw.build(node);
        *raw.root = root;
        raw
    }

    pub fn as_mut_ptr(&mut self) -> *mut ffi::mpv_node {
        &mut *self.root
    }

    fn string(&mut self, s: &str) -> *mut c_char {
        // Interior NULs cannot be represented in C; drop them rather than fail the whole call.
        let c = CString::new(s.replace('\0', "")).expect("NULs removed");
        let p = c.as_ptr() as *mut c_char;
        self._strings.push(c);
        p
    }

    fn build(&mut self, node: &Node) -> ffi::mpv_node {
        let (u, format) = match node {
            Node::None => return empty(),
            Node::String(s) => (
                ffi::mpv_node_u {
                    string: self.string(s),
                },
                ffi::MPV_FORMAT_STRING,
            ),
            Node::Flag(b) => (ffi::mpv_node_u { flag: *b as i32 }, ffi::MPV_FORMAT_FLAG),
            Node::Int(i) => (ffi::mpv_node_u { int64: *i }, ffi::MPV_FORMAT_INT64),
            Node::Double(d) => (ffi::mpv_node_u { double_: *d }, ffi::MPV_FORMAT_DOUBLE),
            Node::Array(items) => {
                let values: Vec<_> = items.iter().map(|n| self.build(n)).collect();
                (
                    ffi::mpv_node_u {
                        list: self.list(values, None),
                    },
                    ffi::MPV_FORMAT_NODE_ARRAY,
                )
            }
            Node::Map(entries) => {
                let values: Vec<_> = entries.iter().map(|(_, n)| self.build(n)).collect();
                let keys: Vec<_> = entries.iter().map(|(k, _)| self.string(k)).collect();
                (
                    ffi::mpv_node_u {
                        list: self.list(values, Some(keys)),
                    },
                    ffi::MPV_FORMAT_NODE_MAP,
                )
            }
        };
        ffi::mpv_node { u, format }
    }

    fn list(
        &mut self,
        mut values: Vec<ffi::mpv_node>,
        keys: Option<Vec<*mut c_char>>,
    ) -> *mut ffi::mpv_node_list {
        let mut list = Box::new(ffi::mpv_node_list {
            num: values.len() as i32,
            values: values.as_mut_ptr(),
            keys: ptr::null_mut(),
        });
        if let Some(mut keys) = keys {
            list.keys = keys.as_mut_ptr();
            self._keys.push(keys);
        }
        // Moving a Vec/Box keeps its heap buffer where it is, so the pointers above stay valid.
        self._values.push(values);
        let p: *mut ffi::mpv_node_list = &mut *list;
        self._lists.push(list);
        p
    }
}

fn empty() -> ffi::mpv_node {
    ffi::mpv_node {
        u: ffi::mpv_node_u { int64: 0 },
        format: ffi::MPV_FORMAT_NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_round_trip() {
        let n = Node::Map(vec![
            ("name".into(), Node::String("loadfile".into())),
            (
                "list".into(),
                Node::Array(vec![Node::Int(3), Node::Flag(true), Node::Double(1.5)]),
            ),
            ("empty".into(), Node::Map(vec![])),
            ("none".into(), Node::None),
        ]);
        let mut raw = RawNode::new(&n);
        let back = unsafe { Node::from_raw(raw.as_mut_ptr()) };
        assert_eq!(back, n);
    }
}
