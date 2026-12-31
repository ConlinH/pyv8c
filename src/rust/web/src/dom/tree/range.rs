//! Live DOM `Range`, `Selection`, and `NodeIterator` tree-owned state and
//! boundary-point algorithms (WHATWG DOM §5 & §6). All updates run inside
//! `Tree` mutation hooks with zero JS/V8 handles stored here.
use super::{LiveNode, MutationKind, NodeId, Tree, html, style};
use crate::primitives::exception::DomException;
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Boundary {
    pub node: NodeId,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveRange {
    pub start: Boundary,
    pub end: Boundary,
}

impl LiveRange {
    pub fn collapsed(self) -> bool {
        self.start == self.end
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionDirection {
    #[default]
    None,
    Forward,
    Backward,
}

impl SelectionDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Forward => "forward",
            Self::Backward => "backward",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SelectionState {
    pub range: Option<u64>,
    pub direction: SelectionDirection,
}

#[derive(Clone, Copy, Debug)]
pub struct LiveIterator {
    pub root: NodeId,
    pub reference: NodeId,
    pub pointer_before: bool,
}

fn dom_err(name: &str, message: impl Into<String>) -> DomException {
    DomException::new(message.into(), name.into())
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

fn byte_index_at_utf16(s: &str, utf16_offset: u32) -> usize {
    let mut units = 0u32;
    for (byte_idx, ch) in s.char_indices() {
        if units >= utf16_offset {
            return byte_idx;
        }
        units += ch.len_utf16() as u32;
    }
    s.len()
}

fn slice_utf16(s: &str, start: u32, end: u32) -> String {
    let s_byte = byte_index_at_utf16(s, start);
    let e_byte = byte_index_at_utf16(s, end);
    s[s_byte..e_byte].to_owned()
}

impl Tree {
    pub fn node_type(&self, id: NodeId) -> u16 {
        self[id].kind
    }

    pub fn node_length(&self, id: NodeId) -> u32 {
        let node = &self[id];
        match node.kind {
            3 | 7 | 8 => utf16_len(&node.text),
            10 => 0,
            _ => node.children.len() as u32,
        }
    }

    pub fn is_inclusive_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = self[c].parent;
        }
        false
    }

    pub fn common_ancestor(&self, a: NodeId, b: NodeId) -> NodeId {
        let mut cur = Some(a);
        while let Some(c) = cur {
            if self.is_inclusive_ancestor(c, b) {
                return c;
            }
            cur = self[c].parent;
        }
        self.root(a)
    }

    pub fn compare_boundary_points_raw(&self, a: Boundary, b: Boundary) -> Option<Ordering> {
        if self.root(a.node) != self.root(b.node) {
            return None;
        }
        if a.node == b.node {
            return Some(a.offset.cmp(&b.offset));
        }
        if self.is_inclusive_ancestor(a.node, b.node) {
            // Walk up from b until parent is a.
            let mut cur = b.node;
            while let Some(p) = self[cur].parent {
                if p == a.node {
                    let pos = self[cur].position as u32;
                    return Some(if a.offset <= pos {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    });
                }
                cur = p;
            }
        }
        if self.is_inclusive_ancestor(b.node, a.node) {
            let mut cur = a.node;
            while let Some(p) = self[cur].parent {
                if p == b.node {
                    let pos = self[cur].position as u32;
                    return Some(if pos < b.offset {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    });
                }
                cur = p;
            }
        }
        // Find lowest common ancestor and compare child indices along each branch.
        let mut ancestors_a = Vec::new();
        let mut cur = Some(a.node);
        while let Some(c) = cur {
            ancestors_a.push(c);
            cur = self[c].parent;
        }
        let mut cur_b = b.node;
        loop {
            let pb = self[cur_b].parent?;
            if let Some(idx) = ancestors_a.iter().position(|&x| x == pb) {
                let child_a = ancestors_a[idx - 1];
                return Some(self[child_a].position.cmp(&self[cur_b].position));
            }
            cur_b = pb;
        }
    }

    fn validate_boundary(&self, node: NodeId, offset: u32, op: &str) -> Result<(), DomException> {
        if self[node].kind == 10 {
            return Err(dom_err(
                "InvalidNodeTypeError",
                format!("Failed to execute '{op}' on 'Range': the node is a DocumentType."),
            ));
        }
        if self[node].kind == 2 {
            return Err(dom_err(
                "InvalidNodeTypeError",
                format!("Failed to execute '{op}' on 'Range': the node is an Attr."),
            ));
        }
        let len = self.node_length(node);
        if offset > len {
            return Err(dom_err(
                "IndexSizeError",
                format!(
                    "Failed to execute '{op}' on 'Range': The offset {offset} is larger than the node's length ({len})."
                ),
            ));
        }
        Ok(())
    }

    pub fn validate_static_range_node(&self, node: NodeId) -> Result<(), DomException> {
        if matches!(self[node].kind, 2 | 10) {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to construct 'StaticRange': The node is a DocumentType or Attr.",
            ));
        }
        Ok(())
    }

    pub fn range_create(&mut self, handle: u64, doc: NodeId) {
        self.ranges.insert(
            handle,
            LiveRange {
                start: Boundary {
                    node: doc,
                    offset: 0,
                },
                end: Boundary {
                    node: doc,
                    offset: 0,
                },
            },
        );
    }

    pub fn range_remove(&mut self, handle: u64) {
        self.ranges.remove(&handle);
        for sel in self.selections.values_mut() {
            if sel.range == Some(handle) {
                sel.range = None;
                sel.direction = SelectionDirection::None;
            }
        }
    }

    pub fn range_get(&self, handle: u64) -> Option<LiveRange> {
        let r = *self.ranges.get(&handle)?;
        if !self.contains_id(r.start.node) || !self.contains_id(r.end.node) {
            return None;
        }
        Some(r)
    }

    pub fn range_set_start(
        &mut self,
        handle: u64,
        node: NodeId,
        offset: u32,
    ) -> Result<(), DomException> {
        self.validate_boundary(node, offset, "setStart")?;
        let bp = Boundary { node, offset };
        let Some(cur) = self.range_get(handle) else {
            return Ok(());
        };
        let end = match self.compare_boundary_points_raw(bp, cur.end) {
            Some(Ordering::Less | Ordering::Equal) => cur.end,
            _ => bp,
        };
        self.ranges.insert(handle, LiveRange { start: bp, end });
        Ok(())
    }

    pub fn range_set_end(
        &mut self,
        handle: u64,
        node: NodeId,
        offset: u32,
    ) -> Result<(), DomException> {
        self.validate_boundary(node, offset, "setEnd")?;
        let bp = Boundary { node, offset };
        let Some(cur) = self.range_get(handle) else {
            return Ok(());
        };
        let start = match self.compare_boundary_points_raw(cur.start, bp) {
            Some(Ordering::Less | Ordering::Equal) => cur.start,
            _ => bp,
        };
        self.ranges.insert(handle, LiveRange { start, end: bp });
        Ok(())
    }

    pub fn range_set_start_before(
        &mut self,
        handle: u64,
        node: NodeId,
    ) -> Result<(), DomException> {
        let Some(parent) = self[node].parent else {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'setStartBefore' on 'Range': the given Node has no parent.",
            ));
        };
        self.range_set_start(handle, parent, self[node].position as u32)
    }

    pub fn range_set_start_after(&mut self, handle: u64, node: NodeId) -> Result<(), DomException> {
        let Some(parent) = self[node].parent else {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'setStartAfter' on 'Range': the given Node has no parent.",
            ));
        };
        self.range_set_start(handle, parent, self[node].position as u32 + 1)
    }

    pub fn range_set_end_before(&mut self, handle: u64, node: NodeId) -> Result<(), DomException> {
        let Some(parent) = self[node].parent else {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'setEndBefore' on 'Range': the given Node has no parent.",
            ));
        };
        self.range_set_end(handle, parent, self[node].position as u32)
    }

    pub fn range_set_end_after(&mut self, handle: u64, node: NodeId) -> Result<(), DomException> {
        let Some(parent) = self[node].parent else {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'setEndAfter' on 'Range': the given Node has no parent.",
            ));
        };
        self.range_set_end(handle, parent, self[node].position as u32 + 1)
    }

    pub fn range_collapse(&mut self, handle: u64, to_start: bool) {
        if let Some(r) = self.ranges.get_mut(&handle) {
            if to_start {
                r.end = r.start;
            } else {
                r.start = r.end;
            }
        }
    }

    pub fn range_select_node(&mut self, handle: u64, node: NodeId) -> Result<(), DomException> {
        let Some(parent) = self[node].parent else {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'selectNode' on 'Range': the given Node has no parent.",
            ));
        };
        let pos = self[node].position as u32;
        self.ranges.insert(
            handle,
            LiveRange {
                start: Boundary {
                    node: parent,
                    offset: pos,
                },
                end: Boundary {
                    node: parent,
                    offset: pos + 1,
                },
            },
        );
        Ok(())
    }

    pub fn range_select_node_contents(
        &mut self,
        handle: u64,
        node: NodeId,
    ) -> Result<(), DomException> {
        if matches!(self[node].kind, 2 | 10) {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'selectNodeContents' on 'Range': The node is a DocumentType.",
            ));
        }
        let len = self.node_length(node);
        self.ranges.insert(
            handle,
            LiveRange {
                start: Boundary { node, offset: 0 },
                end: Boundary { node, offset: len },
            },
        );
        Ok(())
    }

    pub fn range_compare_boundary_points(
        &self,
        handle: u64,
        how: u16,
        source_handle: u64,
    ) -> Result<i16, DomException> {
        if how > 3 {
            return Err(dom_err(
                "NotSupportedError",
                "Failed to execute 'compareBoundaryPoints' on 'Range': The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.",
            ));
        }
        let Some(this_r) = self.range_get(handle) else {
            return Ok(0);
        };
        let Some(src_r) = self.range_get(source_handle) else {
            return Ok(0);
        };
        let (this_bp, src_bp) = match how {
            0 => (this_r.start, src_r.start), // START_TO_START
            1 => (this_r.end, src_r.start),   // START_TO_END
            2 => (this_r.end, src_r.end),     // END_TO_END
            _ => (this_r.start, src_r.end),   // END_TO_START
        };
        let Some(ord) = self.compare_boundary_points_raw(this_bp, src_bp) else {
            return Err(dom_err(
                "WrongDocumentError",
                "Failed to execute 'compareBoundaryPoints' on 'Range': The two ranges are not in the same tree.",
            ));
        };
        Ok(match ord {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        })
    }

    pub fn range_compare_point(
        &self,
        handle: u64,
        node: NodeId,
        offset: u32,
    ) -> Result<i16, DomException> {
        let Some(r) = self.range_get(handle) else {
            return Ok(0);
        };
        if self.root(node) != self.root(r.start.node) {
            return Err(dom_err(
                "WrongDocumentError",
                "Failed to execute 'comparePoint' on 'Range': The node is not in the same tree as the range.",
            ));
        }
        self.validate_boundary(node, offset, "comparePoint")?;
        let bp = Boundary { node, offset };
        if self.compare_boundary_points_raw(bp, r.start) == Some(Ordering::Less) {
            return Ok(-1);
        }
        if self.compare_boundary_points_raw(bp, r.end) == Some(Ordering::Greater) {
            return Ok(1);
        }
        Ok(0)
    }

    pub fn range_is_point_in_range(
        &self,
        handle: u64,
        node: NodeId,
        offset: u32,
    ) -> Result<bool, DomException> {
        let Some(r) = self.range_get(handle) else {
            return Ok(false);
        };
        if self.root(node) != self.root(r.start.node) {
            return Ok(false);
        }
        self.validate_boundary(node, offset, "isPointInRange")?;
        let bp = Boundary { node, offset };
        Ok(
            self.compare_boundary_points_raw(bp, r.start) != Some(Ordering::Less)
                && self.compare_boundary_points_raw(bp, r.end) != Some(Ordering::Greater),
        )
    }

    pub fn range_intersects_node(&self, handle: u64, node: NodeId) -> bool {
        let Some(r) = self.range_get(handle) else {
            return false;
        };
        if self.root(node) != self.root(r.start.node) {
            return false;
        }
        let Some(parent) = self[node].parent else {
            return true;
        };
        let pos = self[node].position as u32;
        self.compare_boundary_points_raw(
            Boundary {
                node: parent,
                offset: pos + 1,
            },
            r.start,
        ) == Some(Ordering::Greater)
            && self.compare_boundary_points_raw(
                Boundary {
                    node: parent,
                    offset: pos,
                },
                r.end,
            ) == Some(Ordering::Less)
    }

    fn is_node_contained(&self, r: LiveRange, node: NodeId) -> bool {
        if self.root(node) != self.root(r.start.node) {
            return false;
        }
        let len = self.node_length(node);
        self.compare_boundary_points_raw(Boundary { node, offset: 0 }, r.start)
            == Some(Ordering::Greater)
            && self.compare_boundary_points_raw(Boundary { node, offset: len }, r.end)
                == Some(Ordering::Less)
    }

    fn is_node_partially_contained(&self, r: LiveRange, node: NodeId) -> bool {
        let s = self.is_inclusive_ancestor(node, r.start.node);
        let e = self.is_inclusive_ancestor(node, r.end.node);
        s != e
    }

    pub fn range_to_string(&self, handle: u64) -> String {
        let Some(r) = self.range_get(handle) else {
            return String::new();
        };
        if r.collapsed() {
            return String::new();
        }
        if r.start.node == r.end.node && self[r.start.node].kind == 3 {
            return slice_utf16(&self[r.start.node].text, r.start.offset, r.end.offset);
        }
        let mut out = String::new();
        if self[r.start.node].kind == 3 {
            let len = utf16_len(&self[r.start.node].text);
            out.push_str(&slice_utf16(&self[r.start.node].text, r.start.offset, len));
        }
        let common = self.common_ancestor(r.start.node, r.end.node);
        for node in self.subtree(common) {
            if self[node].kind == 3
                && node != r.start.node
                && node != r.end.node
                && self.is_node_contained(r, node)
            {
                out.push_str(&self[node].text);
            }
        }
        if self[r.end.node].kind == 3 {
            out.push_str(&slice_utf16(&self[r.end.node].text, 0, r.end.offset));
        }
        out
    }

    pub fn range_clone(&mut self, handle: u64, new_handle: u64) {
        if let Some(r) = self.range_get(handle) {
            self.ranges.insert(new_handle, r);
        }
    }

    fn first_non_contained_ancestor_after_start(&self, r: LiveRange) -> Boundary {
        let mut new_node = r.start.node;
        let mut new_offset = r.start.offset;
        if !self.is_inclusive_ancestor(r.start.node, r.end.node) {
            let mut ref_node = r.start.node;
            while let Some(parent) = self[ref_node].parent {
                if self.is_inclusive_ancestor(parent, r.end.node) {
                    new_node = parent;
                    new_offset = self[ref_node].position as u32 + 1;
                    break;
                }
                ref_node = parent;
            }
        }
        Boundary {
            node: new_node,
            offset: new_offset,
        }
    }

    fn contained_children_to_remove(&self, r: LiveRange) -> Vec<NodeId> {
        let common = self.common_ancestor(r.start.node, r.end.node);
        let mut out = Vec::new();
        for node in self.subtree(common) {
            if self.is_node_contained(r, node)
                && !self[node]
                    .parent
                    .is_some_and(|p| self.is_node_contained(r, p))
            {
                out.push(node);
            }
        }
        out
    }

    pub fn range_delete_contents(&mut self, handle: u64) {
        let Some(r) = self.range_get(handle) else {
            return;
        };
        if r.collapsed() {
            return;
        }
        let orig_start = r.start;
        let orig_end = r.end;
        if orig_start.node == orig_end.node && matches!(self[orig_start.node].kind, 3 | 7 | 8) {
            let _ = self.replace_data(
                orig_start.node,
                orig_start.offset,
                orig_end.offset - orig_start.offset,
                "",
            );
            return;
        }
        let to_remove = self.contained_children_to_remove(r);
        let collapse_to = self.first_non_contained_ancestor_after_start(r);

        if matches!(self[orig_start.node].kind, 3 | 7 | 8)
            && !self.is_inclusive_ancestor(orig_start.node, orig_end.node)
        {
            let len = self.node_length(orig_start.node);
            let _ = self.replace_data(
                orig_start.node,
                orig_start.offset,
                len - orig_start.offset,
                "",
            );
        }
        for node in to_remove {
            if self.contains_id(node)
                && let Some(parent) = self[node].parent
            {
                let pos = self[node].position;
                self.splice_children(parent, pos, 1, &[]);
            }
        }
        if matches!(self[orig_end.node].kind, 3 | 7 | 8)
            && !self.is_inclusive_ancestor(orig_end.node, orig_start.node)
        {
            let _ = self.replace_data(orig_end.node, 0, orig_end.offset, "");
        }
        if self.contains_id(collapse_to.node) {
            let max = self.node_length(collapse_to.node);
            let bp = Boundary {
                node: collapse_to.node,
                offset: collapse_to.offset.min(max),
            };
            self.ranges.insert(handle, LiveRange { start: bp, end: bp });
        }
    }

    fn copy_or_extract(&mut self, handle: u64, extract: bool) -> Result<NodeId, DomException> {
        let Some(r) = self.range_get(handle) else {
            return Err(dom_err("InvalidStateError", "Range is detached."));
        };
        let doc = self[r.start.node].document;
        let frag = self.allocate(LiveNode::new(doc, 11, "#document-fragment", ""));
        if r.collapsed() {
            return Ok(frag);
        }
        let orig_start = r.start;
        let orig_end = r.end;
        if orig_start.node == orig_end.node && matches!(self[orig_start.node].kind, 3 | 7 | 8) {
            let clone = self.clone_shallow(orig_start.node, doc);
            let sliced = slice_utf16(
                &self[orig_start.node].text,
                orig_start.offset,
                orig_end.offset,
            );
            self[clone].text = sliced;
            self.splice_children(frag, 0, 0, &[clone]);
            if extract {
                self.replace_data(
                    orig_start.node,
                    orig_start.offset,
                    orig_end.offset - orig_start.offset,
                    "",
                )?;
            }
            return Ok(frag);
        }

        let common = self.common_ancestor(orig_start.node, orig_end.node);
        let first_partial = if self.is_inclusive_ancestor(orig_start.node, orig_end.node) {
            None
        } else {
            self[common]
                .children
                .iter()
                .copied()
                .find(|&c| self.is_node_partially_contained(r, c))
        };
        let last_partial = if self.is_inclusive_ancestor(orig_end.node, orig_start.node) {
            None
        } else {
            self[common]
                .children
                .iter()
                .rev()
                .copied()
                .find(|&c| self.is_node_partially_contained(r, c))
        };
        let mut contained_children: Vec<NodeId> = self[common]
            .children
            .iter()
            .copied()
            .filter(|&c| self.is_node_contained(r, c))
            .collect();
        if extract && let Some(bad) = contained_children.iter().find(|&&c| self[c].kind == 10) {
            let _ = bad;
            return Err(dom_err(
                "HierarchyRequestError",
                "Cannot extract a DocumentType node.",
            ));
        }
        let collapse_to = if extract {
            Some(self.first_non_contained_ancestor_after_start(r))
        } else {
            None
        };

        if let Some(fp) = first_partial {
            if matches!(self[fp].kind, 3 | 7 | 8) {
                let clone = self.clone_shallow(fp, doc);
                let len = self.node_length(fp);
                self[clone].text = slice_utf16(&self[fp].text, orig_start.offset, len);
                let pos = self[frag].children.len();
                self.splice_children(frag, pos, 0, &[clone]);
                if extract {
                    self.replace_data(fp, orig_start.offset, len - orig_start.offset, "")?;
                }
            } else {
                let clone = self.clone_shallow(fp, doc);
                let pos = self[frag].children.len();
                self.splice_children(frag, pos, 0, &[clone]);
                let sub_len = self.node_length(fp);
                let sub_handle = u64::MAX;
                self.ranges.insert(
                    sub_handle,
                    LiveRange {
                        start: orig_start,
                        end: Boundary {
                            node: fp,
                            offset: sub_len,
                        },
                    },
                );
                let sub_frag = self.copy_or_extract(sub_handle, extract);
                self.ranges.remove(&sub_handle);
                let sub_frag = sub_frag?;
                let sub_children = self[sub_frag].children.clone();
                self.splice_children(sub_frag, 0, sub_children.len(), &[]);
                self.splice_children(clone, 0, 0, &sub_children);
            }
        }

        if extract {
            for child in contained_children.drain(..) {
                if let Some(parent) = self[child].parent {
                    let p = self[child].position;
                    self.splice_children(parent, p, 1, &[]);
                }
                let pos = self[frag].children.len();
                self.splice_children(frag, pos, 0, &[child]);
            }
        } else {
            for child in contained_children {
                let dup = self.clone_subtree(child, doc);
                let pos = self[frag].children.len();
                self.splice_children(frag, pos, 0, &[dup]);
            }
        }

        if let Some(lp) = last_partial {
            if matches!(self[lp].kind, 3 | 7 | 8) {
                let clone = self.clone_shallow(lp, doc);
                self[clone].text = slice_utf16(&self[lp].text, 0, orig_end.offset);
                let pos = self[frag].children.len();
                self.splice_children(frag, pos, 0, &[clone]);
                if extract {
                    self.replace_data(lp, 0, orig_end.offset, "")?;
                }
            } else {
                let clone = self.clone_shallow(lp, doc);
                let pos = self[frag].children.len();
                self.splice_children(frag, pos, 0, &[clone]);
                let sub_handle = u64::MAX;
                self.ranges.insert(
                    sub_handle,
                    LiveRange {
                        start: Boundary {
                            node: lp,
                            offset: 0,
                        },
                        end: orig_end,
                    },
                );
                let sub_frag = self.copy_or_extract(sub_handle, extract);
                self.ranges.remove(&sub_handle);
                let sub_frag = sub_frag?;
                let sub_children = self[sub_frag].children.clone();
                self.splice_children(sub_frag, 0, sub_children.len(), &[]);
                self.splice_children(clone, 0, 0, &sub_children);
            }
        }

        if let Some(bp) = collapse_to
            && self.contains_id(bp.node)
        {
            let max = self.node_length(bp.node);
            let clamped = Boundary {
                node: bp.node,
                offset: bp.offset.min(max),
            };
            self.ranges.insert(
                handle,
                LiveRange {
                    start: clamped,
                    end: clamped,
                },
            );
        }
        Ok(frag)
    }

    pub fn clone_subtree(&mut self, root: NodeId, document: NodeId) -> NodeId {
        let copy_root = self.clone_shallow(root, document);
        let owner = self[copy_root].document;
        let mut pending = vec![(root, copy_root)];
        while let Some((src, dst)) = pending.pop() {
            for pos in 0..self[src].children.len() {
                let child = self[src].children[pos];
                let copy = self.clone_shallow(child, owner);
                self[copy].parent = Some(dst);
                self[copy].position = pos;
                self[dst].children.push(copy);
                if !self[child].children.is_empty() {
                    pending.push((child, copy));
                }
            }
        }
        copy_root
    }

    pub fn range_extract_contents(&mut self, handle: u64) -> Result<NodeId, DomException> {
        self.copy_or_extract(handle, true)
    }

    pub fn range_clone_contents(&mut self, handle: u64) -> Result<NodeId, DomException> {
        self.copy_or_extract(handle, false)
    }

    pub fn range_insert_node(&mut self, handle: u64, node: NodeId) -> Result<(), DomException> {
        let Some(r) = self.range_get(handle) else {
            return Err(dom_err("InvalidStateError", "Range is detached."));
        };
        let start_node = r.start.node;
        let start_offset = r.start.offset;
        let skind = self[start_node].kind;
        if matches!(skind, 7 | 8) || (skind == 3 && self[start_node].parent.is_none()) {
            return Err(dom_err(
                "HierarchyRequestError",
                "Failed to execute 'insertNode' on 'Range': the start container cannot accept child nodes.",
            ));
        }
        let mut reference_node = if skind == 3 {
            Some(start_node)
        } else {
            self[start_node]
                .children
                .get(start_offset as usize)
                .copied()
        };
        let parent = match reference_node {
            None => start_node,
            Some(rn) => self[rn].parent.unwrap_or(start_node),
        };
        if node == parent || self.is_inclusive_ancestor(node, parent) {
            return Err(dom_err(
                "HierarchyRequestError",
                "Failed to execute 'insertNode' on 'Range': the new node contains the parent.",
            ));
        }
        if skind == 3 {
            let split = self.split_text(start_node, start_offset)?;
            reference_node = Some(split);
        }
        if reference_node == Some(node) {
            reference_node = self[node]
                .parent
                .and_then(|p| self[p].children.get(self[node].position + 1).copied());
        }
        let insert_pos = match reference_node {
            Some(rn) if self[rn].parent == Some(parent) => self[rn].position,
            _ => self[parent].children.len(),
        };
        let was_collapsed = r.collapsed();
        let inserted = if self[node].kind == 11 && !self.is_shadow_root(node) {
            let children = self[node].children.clone();
            self.splice_children(node, 0, children.len(), &[]);
            children
        } else {
            if let Some(old_p) = self[node].parent {
                let old_pos = self[node].position;
                self.splice_children(old_p, old_pos, 1, &[]);
            }
            vec![node]
        };
        if !inserted.is_empty() {
            let adj_pos = match reference_node {
                Some(rn) if self[rn].parent == Some(parent) => self[rn].position,
                _ => insert_pos.min(self[parent].children.len()),
            };
            let count = inserted.len() as u32;
            self.splice_children(parent, adj_pos, 0, &inserted);
            if was_collapsed {
                self.ranges.insert(
                    handle,
                    LiveRange {
                        start: Boundary {
                            node: parent,
                            offset: adj_pos as u32,
                        },
                        end: Boundary {
                            node: parent,
                            offset: adj_pos as u32 + count,
                        },
                    },
                );
            }
        }
        Ok(())
    }

    pub fn range_surround_contents(
        &mut self,
        handle: u64,
        new_parent: NodeId,
    ) -> Result<(), DomException> {
        let Some(r) = self.range_get(handle) else {
            return Err(dom_err("InvalidStateError", "Range is detached."));
        };
        let common = self.common_ancestor(r.start.node, r.end.node);
        for node in self.subtree(common) {
            if self[node].kind != 3 && self.is_node_partially_contained(r, node) {
                return Err(dom_err(
                    "InvalidStateError",
                    "Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.",
                ));
            }
        }
        if matches!(self[new_parent].kind, 9..=11) {
            return Err(dom_err(
                "InvalidNodeTypeError",
                "Failed to execute 'surroundContents' on 'Range': the new parent node type is invalid.",
            ));
        }
        let fragment = self.range_extract_contents(handle)?;
        let existing_len = self[new_parent].children.len();
        if existing_len > 0 {
            self.splice_children(new_parent, 0, existing_len, &[]);
        }
        self.range_insert_node(handle, new_parent)?;
        let frag_children = self[fragment].children.clone();
        if !frag_children.is_empty() {
            self.splice_children(fragment, 0, frag_children.len(), &[]);
            self.splice_children(new_parent, 0, 0, &frag_children);
        }
        self.range_select_node(handle, new_parent)?;
        Ok(())
    }

    pub fn range_create_contextual_fragment(
        &mut self,
        handle: u64,
        source: &str,
    ) -> Result<NodeId, DomException> {
        let Some(r) = self.range_get(handle) else {
            return Err(dom_err("InvalidStateError", "Range is detached."));
        };
        let doc = self[r.start.node].document;
        let ctx = match self[r.start.node].kind {
            1 => Some(r.start.node),
            9 | 11 => self.section(doc, false).or_else(|| self.element(doc)),
            _ => self[r.start.node].parent.filter(|&p| self[p].kind == 1),
        };
        let nodes = html::parse_html_fragment(self, doc, ctx, source);
        // DOM Parsing spec: scripts created by createContextualFragment are executable.
        for &root in &nodes {
            for id in self.subtree(root).collect::<Vec<_>>() {
                if self[id].kind == 1 && self[id].name == "script" {
                    self[id].started = false;
                }
            }
        }
        let frag = self.allocate(LiveNode::new(doc, 11, "#document-fragment", ""));
        if !nodes.is_empty() {
            self.splice_children(frag, 0, 0, &nodes);
        }
        Ok(frag)
    }

    pub fn range_client_rects(
        &mut self,
        handle: u64,
        viewport: Option<style::Viewport>,
    ) -> Vec<style::Geometry> {
        let Some(r) = self.range_get(handle) else {
            return Vec::new();
        };
        if r.collapsed() {
            return Vec::new();
        }
        let mut rects = Vec::new();
        if r.start.node == r.end.node && self[r.start.node].kind == 3 {
            let target = self[r.start.node].parent.unwrap_or(r.start.node);
            if let Some(g) = self.geometry(target, viewport) {
                rects.push(g);
            }
            return rects;
        }
        let common = self.common_ancestor(r.start.node, r.end.node);
        let nodes: Vec<NodeId> = self.subtree(common).collect();
        for node in nodes {
            if self[node].kind == 1 && self.is_node_contained(r, node) {
                if let Some(g) = self.geometry(node, viewport) {
                    rects.push(g);
                }
            } else if self[node].kind == 3
                && (node == r.start.node || node == r.end.node || self.is_node_contained(r, node))
                && let Some(p) = self[node].parent
                && let Some(g) = self.geometry(p, viewport)
                && !rects.iter().any(|existing: &style::Geometry| {
                    existing.x == g.x
                        && existing.y == g.y
                        && existing.width == g.width
                        && existing.height == g.height
                })
            {
                rects.push(g);
            }
        }
        rects
    }

    pub fn range_bounding_rect(
        &mut self,
        handle: u64,
        viewport: Option<style::Viewport>,
    ) -> style::Geometry {
        let rects = self.range_client_rects(handle, viewport);
        let Some(first) = rects.first().copied() else {
            return style::Geometry::default();
        };
        let mut min_x = first.x;
        let mut min_y = first.y;
        let mut max_x = first.x + first.width;
        let mut max_y = first.y + first.height;
        for g in rects.into_iter().skip(1) {
            min_x = min_x.min(g.x);
            min_y = min_y.min(g.y);
            max_x = max_x.max(g.x + g.width);
            max_y = max_y.max(g.y + g.height);
        }
        style::Geometry {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
            ..Default::default()
        }
    }

    // --- Live mutation hooks ---

    pub(super) fn ranges_on_replace_data(
        &mut self,
        node: NodeId,
        offset: u32,
        count: u32,
        data_len: u32,
    ) {
        if self.ranges.is_empty() {
            return;
        }
        let end = offset + count;
        let delta_pos = data_len;
        for r in self.ranges.values_mut() {
            for bp in [&mut r.start, &mut r.end] {
                if bp.node != node {
                    continue;
                }
                if bp.offset > offset && bp.offset <= end {
                    bp.offset = offset;
                } else if bp.offset > end {
                    bp.offset = bp.offset + delta_pos - count;
                }
            }
        }
    }

    pub(super) fn ranges_on_split_text(
        &mut self,
        orig: NodeId,
        offset: u32,
        new_node: NodeId,
        parent: Option<NodeId>,
        orig_pos: usize,
    ) {
        if self.ranges.is_empty() {
            return;
        }
        for r in self.ranges.values_mut() {
            for bp in [&mut r.start, &mut r.end] {
                if bp.node == orig && bp.offset > offset {
                    bp.node = new_node;
                    bp.offset -= offset;
                } else if let Some(p) = parent
                    && bp.node == p
                    && bp.offset == orig_pos as u32 + 1
                {
                    bp.offset += 1;
                }
            }
        }
    }

    pub(super) fn ranges_and_iterators_pre_remove(
        &mut self,
        parent: NodeId,
        start: usize,
        removed: &[NodeId],
    ) {
        if self.ranges.is_empty() && self.node_iterators.is_empty() {
            return;
        }
        for (idx, &rem) in removed.iter().enumerate() {
            let rem_pos = (start + idx) as u32;
            // Live ranges (WHATWG DOM §5.5 removing steps).
            let range_keys: Vec<u64> = self.ranges.keys().copied().collect();
            for rk in range_keys {
                let r = self.ranges[&rk];
                let mut start = r.start;
                let mut end = r.end;
                for bp in [&mut start, &mut end] {
                    if self.is_inclusive_ancestor(rem, bp.node) {
                        bp.node = parent;
                        bp.offset = rem_pos;
                    } else if bp.node == parent && bp.offset > rem_pos {
                        bp.offset -= 1;
                    }
                }
                self.ranges.insert(rk, LiveRange { start, end });
            }
            // Live NodeIterators (WHATWG DOM §6.2 pre-removing steps).
            if !self.node_iterators.is_empty() {
                let iters: Vec<u64> = self.node_iterators.keys().copied().collect();
                for id in iters {
                    let it = self.node_iterators[&id];
                    if !self.is_inclusive_ancestor(rem, it.reference)
                        || rem == it.root
                        || !self.is_inclusive_ancestor(it.root, rem)
                    {
                        continue;
                    }
                    if it.pointer_before {
                        let next = self.next_node_following_subtree(it.root, rem);
                        if let Some(n) = next {
                            let entry = self.node_iterators.get_mut(&id).unwrap();
                            entry.reference = n;
                            continue;
                        }
                        if let Some(entry) = self.node_iterators.get_mut(&id) {
                            entry.pointer_before = false;
                        }
                    }
                    let new_ref = if let Some(prev) = self.previous_sibling_of(rem) {
                        self.last_inclusive_descendant(prev)
                    } else {
                        parent
                    };
                    if let Some(entry) = self.node_iterators.get_mut(&id) {
                        entry.reference = new_ref;
                    }
                }
            }
        }
    }

    pub(super) fn ranges_on_insert(&mut self, parent: NodeId, start: usize, count: usize) {
        if self.ranges.is_empty() || count == 0 {
            return;
        }
        let start_u32 = start as u32;
        let count_u32 = count as u32;
        for r in self.ranges.values_mut() {
            for bp in [&mut r.start, &mut r.end] {
                if bp.node == parent && bp.offset > start_u32 {
                    bp.offset += count_u32;
                }
            }
        }
    }

    // --- CharacterData & Text methods ---

    pub(super) fn substring_data(
        &self,
        id: NodeId,
        offset: u32,
        count: u32,
    ) -> Result<String, DomException> {
        let len = utf16_len(&self[id].text);
        if offset > len {
            return Err(dom_err(
                "IndexSizeError",
                format!(
                    "Failed to execute 'substringData' on 'CharacterData': The offset {offset} is greater than the node's length ({len})."
                ),
            ));
        }
        let end = offset.saturating_add(count).min(len);
        Ok(slice_utf16(&self[id].text, offset, end))
    }

    pub(super) fn replace_data(
        &mut self,
        id: NodeId,
        offset: u32,
        count: u32,
        data: &str,
    ) -> Result<(), DomException> {
        let len = utf16_len(&self[id].text);
        if offset > len {
            return Err(dom_err(
                "IndexSizeError",
                format!(
                    "Failed to execute 'replaceData' on 'CharacterData': The offset {offset} is greater than the node's length ({len})."
                ),
            ));
        }
        let eff_count = count.min(len - offset);
        let s_byte = byte_index_at_utf16(&self[id].text, offset);
        let e_byte = byte_index_at_utf16(&self[id].text, offset + eff_count);
        let old_value = self[id].text.clone();
        let mut next = String::with_capacity(old_value.len() - (e_byte - s_byte) + data.len());
        next.push_str(&old_value[..s_byte]);
        next.push_str(data);
        next.push_str(&old_value[e_byte..]);
        self[id].text = next;
        self.invalidate_sheet(id);
        if self.collecting {
            self.record(id, MutationKind::CharacterData { old_value });
        }
        self.ranges_on_replace_data(id, offset, eff_count, utf16_len(data));
        Ok(())
    }

    pub(super) fn split_text(&mut self, id: NodeId, offset: u32) -> Result<NodeId, DomException> {
        let len = utf16_len(&self[id].text);
        if offset > len {
            return Err(dom_err(
                "IndexSizeError",
                format!(
                    "Failed to execute 'splitText' on 'Text': The offset {offset} is larger than the Text node's length ({len})."
                ),
            ));
        }
        let remainder = slice_utf16(&self[id].text, offset, len);
        let doc = self[id].document;
        let new_node = self.alloc_text(doc, &remainder);
        let parent = self[id].parent;
        let orig_pos = self[id].position;
        if let Some(p) = parent {
            self.splice_children(p, orig_pos + 1, 0, &[new_node]);
        }
        self.ranges_on_split_text(id, offset, new_node, parent, orig_pos);
        self.replace_data(id, offset, len - offset, "")?;
        Ok(new_node)
    }

    pub(super) fn whole_text(&self, id: NodeId) -> String {
        let Some(parent) = self[id].parent else {
            return self[id].text.clone();
        };
        let siblings = &self[parent].children;
        let mut start = self[id].position;
        while start > 0 && self[siblings[start - 1]].kind == 3 {
            start -= 1;
        }
        let mut end = self[id].position + 1;
        while end < siblings.len() && self[siblings[end]].kind == 3 {
            end += 1;
        }
        let mut out = String::new();
        for &sib in &siblings[start..end] {
            out.push_str(&self[sib].text);
        }
        out
    }

    // --- Selection helpers ---

    pub fn selection_state(&self, scope: NodeId) -> SelectionState {
        let doc = self[scope].document;
        self.selections.get(&doc).copied().unwrap_or_default()
    }

    pub fn selection_set(
        &mut self,
        scope: NodeId,
        range: Option<u64>,
        direction: SelectionDirection,
    ) {
        let doc = self[scope].document;
        self.selections
            .insert(doc, SelectionState { range, direction });
    }

    pub fn selection_endpoints(
        &self,
        scope: NodeId,
    ) -> Option<(NodeId, u32, NodeId, u32, SelectionDirection)> {
        let st = self.selection_state(scope);
        let r = self.range_get(st.range?)?;
        if st.direction == SelectionDirection::Backward {
            Some((
                r.end.node,
                r.end.offset,
                r.start.node,
                r.start.offset,
                st.direction,
            ))
        } else {
            Some((
                r.start.node,
                r.start.offset,
                r.end.node,
                r.end.offset,
                st.direction,
            ))
        }
    }

    pub fn selection_contains_node(
        &self,
        scope: NodeId,
        node: NodeId,
        allow_partial: bool,
    ) -> bool {
        let st = self.selection_state(scope);
        let Some(r_id) = st.range else {
            return false;
        };
        let Some(r) = self.range_get(r_id) else {
            return false;
        };
        if self.root(node) != self.root(r.start.node) {
            return false;
        }
        if allow_partial {
            return self.range_intersects_node(r_id, node);
        }
        self.is_node_contained(r, node)
            || (self[node].parent.is_some_and(|p| {
                let pos = self[node].position as u32;
                self.compare_boundary_points_raw(
                    Boundary {
                        node: p,
                        offset: pos,
                    },
                    r.start,
                ) != Some(Ordering::Less)
                    && self.compare_boundary_points_raw(
                        Boundary {
                            node: p,
                            offset: pos + 1,
                        },
                        r.end,
                    ) != Some(Ordering::Greater)
            }))
    }

    // --- Live NodeIterator helpers ---

    pub fn iterator_create(&mut self, handle: u64, root: NodeId) {
        self.node_iterators.insert(
            handle,
            LiveIterator {
                root,
                reference: root,
                pointer_before: true,
            },
        );
    }

    pub fn iterator_remove(&mut self, handle: u64) {
        self.node_iterators.remove(&handle);
    }

    pub fn iterator_get(&self, handle: u64) -> Option<LiveIterator> {
        let it = *self.node_iterators.get(&handle)?;
        if !self.contains_id(it.root) || !self.contains_id(it.reference) {
            return None;
        }
        Some(it)
    }

    pub fn iterator_set(&mut self, handle: u64, reference: NodeId, pointer_before: bool) {
        if let Some(it) = self.node_iterators.get_mut(&handle) {
            it.reference = reference;
            it.pointer_before = pointer_before;
        }
    }

    pub fn first_child_of(&self, id: NodeId) -> Option<NodeId> {
        self[id].children.first().copied()
    }

    pub fn last_child_of(&self, id: NodeId) -> Option<NodeId> {
        self[id].children.last().copied()
    }

    pub fn previous_sibling_of(&self, id: NodeId) -> Option<NodeId> {
        let p = self[id].parent?;
        let pos = self[id].position;
        pos.checked_sub(1).map(|i| self[p].children[i])
    }

    pub fn next_sibling_of(&self, id: NodeId) -> Option<NodeId> {
        let p = self[id].parent?;
        self[p].children.get(self[id].position + 1).copied()
    }

    pub fn last_inclusive_descendant(&self, mut id: NodeId) -> NodeId {
        while let Some(&last) = self[id].children.last() {
            id = last;
        }
        id
    }

    pub fn next_node_following_subtree(&self, root: NodeId, mut id: NodeId) -> Option<NodeId> {
        while id != root {
            if let Some(sib) = self.next_sibling_of(id) {
                return Some(sib);
            }
            id = self[id].parent?;
        }
        None
    }

    pub fn tree_next_in_order(&self, root: NodeId, id: NodeId) -> Option<NodeId> {
        if let Some(first) = self.first_child_of(id) {
            return Some(first);
        }
        self.next_node_following_subtree(root, id)
    }

    pub fn tree_prev_in_order(&self, root: NodeId, id: NodeId) -> Option<NodeId> {
        if id == root {
            return None;
        }
        if let Some(prev) = self.previous_sibling_of(id) {
            return Some(self.last_inclusive_descendant(prev));
        }
        self[id].parent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::service::Argument;

    #[test]
    fn live_ranges_and_node_iterator_track_tree_mutations() {
        let mut tree = Tree::default();
        let doc = tree.create_html_document(None);
        let body = tree.section(doc, false).unwrap();
        let t = tree.alloc_text(doc, "abcdef");
        tree.mutate(body, "appendChild", &[Argument::Node(t)])
            .unwrap();

        tree.range_create(1, doc);
        tree.range_set_start(1, t, 2).unwrap();
        tree.range_set_end(1, t, 5).unwrap();
        assert_eq!(tree.range_to_string(1), "cde");

        tree.replace_text(t, "xy");
        let r = tree.range_get(1).unwrap();
        assert_eq!((r.start.offset, r.end.offset, r.collapsed()), (0, 0, true));

        // NodeIterator pre-remove adjustment.
        let s1 = tree.create_element_raw(doc, "span").unwrap();
        let s2 = tree.create_element_raw(doc, "span").unwrap();
        let s3 = tree.create_element_raw(doc, "span").unwrap();
        tree.mutate(body, "appendChild", &[Argument::Node(s1)])
            .unwrap();
        tree.mutate(body, "appendChild", &[Argument::Node(s2)])
            .unwrap();
        tree.mutate(body, "appendChild", &[Argument::Node(s3)])
            .unwrap();
        tree.iterator_create(10, body);
        tree.iterator_set(10, s2, false);
        tree.mutate(body, "removeChild", &[Argument::Node(s2)])
            .unwrap();
        let it = tree.iterator_get(10).unwrap();
        assert_eq!(it.reference, s1);
        assert!(!it.pointer_before);

        // compareBoundaryPoints ordering.
        let t2 = tree.alloc_text(doc, "hello ");
        tree.mutate(body, "appendChild", &[Argument::Node(t2)])
            .unwrap();
        tree.range_create(2, doc);
        tree.range_create(3, doc);
        tree.range_set_start(2, t2, 1).unwrap();
        tree.range_set_end(2, t2, 4).unwrap();
        tree.range_set_start(3, t2, 2).unwrap();
        tree.range_set_end(3, t2, 5).unwrap();
        assert_eq!(tree.range_compare_boundary_points(2, 0, 3).unwrap(), -1);
        assert_eq!(tree.range_compare_boundary_points(2, 1, 3).unwrap(), 1);
        assert_eq!(tree.range_compare_boundary_points(2, 2, 3).unwrap(), -1);
        assert_eq!(tree.range_compare_boundary_points(2, 3, 3).unwrap(), -1);
    }
}
