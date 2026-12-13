use crate::types::{Color, GameInfo, Move, Point};
use serde::{Deserialize, Serialize};

/// Arena node index. Deleted subtrees are marked with tombstones (`deleted = true`)
/// rather than compacting the vector, so `NodeId` values held by asynchronous callbacks never shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NodeId(pub usize);

/// A single node in the game tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    /// The first child represents the main line or preferred continuation by default.
    pub children: Vec<NodeId>,
    /// Usually `None` for the root; regular move nodes contain `Some((color, mv))`.
    pub play: Option<(Color, Move)>,
    /// Setup stones (SGF `AB` / `AW` properties).
    pub setup_black: Vec<Point>,
    pub setup_white: Vec<Point>,
    /// Node comment (SGF `C` property).
    pub comment: String,
    /// Depth from the root (zero for the root), for displaying move numbers in the UI.
    pub depth: u32,
    /// Logical deletion marker.
    pub deleted: bool,
    /// Incremented when a node is modified (for example, deleted or rebuilt), allowing higher layers to invalidate analysis caches.
    pub revision: u64,
    /// Explicitly specified next player (SGF `PL` property).
    pub next_player: Option<Color>,
}

/// Arena game tree backed by `Vec<GameNode>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameTree {
    pub info: GameInfo,
    nodes: Vec<GameNode>,
    root: NodeId,
    current: NodeId,
    next_revision: u64,
}

impl GameTree {
    /// Create a game tree containing only an empty root node.
    pub fn new(info: GameInfo) -> Self {
        let root_id = NodeId(0);
        let root_node = GameNode {
            id: root_id,
            parent: None,
            children: Vec::new(),
            play: None,
            setup_black: Vec::new(),
            setup_white: Vec::new(),
            comment: String::new(),
            depth: 0,
            deleted: false,
            revision: 0,
            next_player: None,
        };
        Self {
            info,
            nodes: vec![root_node],
            root: root_id,
            current: root_id,
            next_revision: 1,
        }
    }

    pub const fn root(&self) -> NodeId {
        self.root
    }

    pub const fn current(&self) -> NodeId {
        self.current
    }

    pub fn get(&self, id: NodeId) -> Option<&GameNode> {
        self.nodes.get(id.0).filter(|n| !n.deleted)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut GameNode> {
        self.nodes.get_mut(id.0).filter(|n| !n.deleted)
    }

    pub fn set_current(&mut self, id: NodeId) -> bool {
        if self.get(id).is_some() {
            self.current = id;
            true
        } else {
            false
        }
    }

    /// Allocate the next monotonically increasing revision.
    pub fn bump_revision(&mut self) -> u64 {
        let rev = self.next_revision;
        self.next_revision += 1;
        rev
    }

    /// Append a new child under `parent` and return its `NodeId` (without deduplication or moving `current`).
    /// Return `None` if `parent` does not exist or has been logically deleted.
    pub fn append_child(&mut self, parent: NodeId, play: Option<(Color, Move)>) -> Option<NodeId> {
        let depth = self.get(parent)?.depth.saturating_add(1);
        let id = NodeId(self.nodes.len());
        let revision = self.bump_revision();
        self.nodes.push(GameNode {
            id,
            parent: Some(parent),
            children: Vec::new(),
            play,
            setup_black: Vec::new(),
            setup_white: Vec::new(),
            comment: String::new(),
            depth,
            deleted: false,
            revision,
            next_player: None,
        });
        if let Some(parent_node) = self.nodes.get_mut(parent.0) {
            parent_node.children.push(id);
        }
        Some(id)
    }

    /// Find a matching regular-move branch under the current node (without additional `AB` / `AW` setup stones).
    /// Switch to it if found; otherwise append a child and move `current`.
    pub fn play_or_select(&mut self, color: Color, mv: Move) -> NodeId {
        let parent_id = self.current;
        let target = Some((color, mv));

        let existing = self.get(parent_id).and_then(|parent| {
            parent.children.iter().copied().find(|&child_id| {
                self.get(child_id).is_some_and(|child| {
                    child.play == target
                        && child.setup_black.is_empty()
                        && child.setup_white.is_empty()
                        && child.next_player.is_none()
                })
            })
        });

        if let Some(child_id) = existing {
            self.current = child_id;
            return child_id;
        }

        let Some(new_id) = self.append_child(parent_id, target) else {
            return self.current;
        };
        self.current = new_id;
        new_id
    }

    /// Move to the parent; return `None` at the root or if the parent is invalid.
    pub fn step_back(&mut self) -> Option<NodeId> {
        let parent_id = self.get(self.current)?.parent?;
        self.set_current(parent_id).then_some(parent_id)
    }

    /// Reset the current cursor to the root and return its node index.
    pub fn go_to_root(&mut self) -> NodeId {
        self.current = self.root;
        self.root
    }

    /// Move forward along the child branch at the specified index (`0` is the main line / preferred continuation); return `None` if out of bounds or deleted.
    pub fn step_forward(&mut self, branch_index: usize) -> Option<NodeId> {
        let child_id = self
            .get(self.current)?
            .children
            .get(branch_index)
            .copied()?;
        self.set_current(child_id).then_some(child_id)
    }

    /// Switch between sibling branches by an offset (for example, `-1` for the previous branch and `1` for the next).
    /// Does not wrap around; return `None` without moving the cursor at the root, when `delta == 0`, or when the target index is out of bounds.
    pub fn switch_sibling(&mut self, delta: isize) -> Option<NodeId> {
        if delta == 0 {
            return None;
        }
        let current = self.current;
        let parent_id = self.get(current)?.parent?;
        let siblings = &self.get(parent_id)?.children;
        let pos = siblings.iter().position(|&id| id == current)?;
        let target_pos = pos.checked_add_signed(delta)?;
        let target_id = siblings.get(target_pos).copied()?;
        if target_id == current {
            return None;
        }
        self.set_current(target_id).then_some(target_id)
    }

    /// Logically delete `id` and all descendants with iterative DFS (set tombstones and increment their revisions),
    /// and remove `id` from its parent's `children` while preserving sibling order. Return the deleted nodes in preorder.
    ///
    /// - The root cannot be deleted; return an empty `Vec` for the root, an out-of-bounds ID, or an already deleted node.
    /// - If `current` is inside the deleted subtree, move it back to the parent of `id`.
    pub fn delete_subtree(&mut self, id: NodeId) -> Vec<NodeId> {
        if id == self.root {
            return Vec::new();
        }
        let Some(parent_id) = self.get(id).and_then(|node| node.parent) else {
            return Vec::new();
        };

        if let Some(parent) = self.nodes.get_mut(parent_id.0) {
            parent.children.retain(|&child| child != id);
        }

        let mut stack = vec![id];
        let mut removed = Vec::new();
        let mut current_removed = false;

        while let Some(node_id) = stack.pop() {
            let is_live = self.nodes.get(node_id.0).is_some_and(|node| !node.deleted);
            if !is_live {
                continue;
            }
            let rev = self.bump_revision();
            if let Some(node) = self.nodes.get_mut(node_id.0) {
                node.deleted = true;
                node.revision = rev;
                let children = std::mem::take(&mut node.children);
                stack.extend(children.into_iter().rev());
            }
            if node_id == self.current {
                current_removed = true;
            }
            removed.push(node_id);
        }

        if current_removed {
            self.current = parent_id;
        }

        removed
    }

    /// Increment the revisions of `id` and all its live descendants iteratively, returning affected nodes in preorder.
    /// Higher layers use this to invalidate analysis caches after changes such as setup-stone edits.
    pub fn invalidate_subtree(&mut self, id: NodeId) -> Vec<NodeId> {
        if self.get(id).is_none() {
            return Vec::new();
        }

        let mut visited = vec![false; self.nodes.len()];
        let mut stack = vec![id];
        let mut updated = Vec::new();

        while let Some(node_id) = stack.pop() {
            let Some(seen) = visited.get_mut(node_id.0) else {
                continue;
            };
            if *seen {
                continue;
            }
            *seen = true;

            let is_live = self.nodes.get(node_id.0).is_some_and(|node| !node.deleted);
            if !is_live {
                continue;
            }
            let rev = self.bump_revision();
            if let Some(node) = self.nodes.get_mut(node_id.0) {
                node.revision = rev;
                stack.extend(node.children.iter().copied().rev());
            }
            updated.push(node_id);
        }

        updated
    }

    /// Return the path from `id` back to the root (`[id, parent, ..., root]`).
    /// Return an empty `Vec` if `id` does not exist, has been deleted, or is disconnected from the root.
    pub fn path_to_root(&self, id: NodeId) -> Vec<NodeId> {
        let mut path = Vec::new();
        let mut cursor = Some(id);
        let mut remaining = self.nodes.len();

        while let Some(node_id) = cursor {
            if remaining == 0 {
                return Vec::new();
            }
            remaining -= 1;

            let Some(node) = self.get(node_id) else {
                return Vec::new();
            };
            path.push(node_id);
            cursor = node.parent;
        }

        if path.last().copied() == Some(self.root) {
            path
        } else {
            Vec::new()
        }
    }

    /// Return the path from the root down to `id` (`[root, ..., parent, id]`) for replaying the position.
    /// Return an empty `Vec` if `id` does not exist, has been deleted, or is disconnected from the root.
    pub fn path_from_root(&self, id: NodeId) -> Vec<NodeId> {
        let mut path = self.path_to_root(id);
        path.reverse();
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: u8, y: u8) -> Move {
        Move::Play(Point { x, y })
    }

    #[test]
    fn mainline_play_navigation_and_go_to_root() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        assert_eq!(tree.current(), root);
        assert_eq!(tree.get(root).unwrap().depth, 0);
        assert_eq!(tree.step_back(), None);
        assert_eq!(tree.step_forward(0), None);
        assert_eq!(tree.switch_sibling(1), None);

        let m1 = tree.play_or_select(Color::Black, pt(15, 3));
        let m2 = tree.play_or_select(Color::White, pt(3, 3));
        let m3 = tree.play_or_select(Color::Black, pt(15, 15));

        assert_eq!(tree.current(), m3);
        assert_eq!(tree.get(m1).unwrap().parent, Some(root));
        assert_eq!(tree.get(m1).unwrap().depth, 1);
        assert_eq!(tree.get(m2).unwrap().depth, 2);
        assert_eq!(tree.get(m3).unwrap().depth, 3);
        assert_eq!(tree.get(m2).unwrap().play, Some((Color::White, pt(3, 3))));

        assert_eq!(tree.step_back(), Some(m2));
        assert_eq!(tree.step_back(), Some(m1));
        assert_eq!(tree.step_back(), Some(root));
        assert_eq!(tree.step_back(), None);
        assert_eq!(tree.current(), root);

        assert_eq!(tree.step_forward(1), None);
        assert_eq!(tree.current(), root);
        assert_eq!(tree.step_forward(0), Some(m1));
        assert_eq!(tree.step_forward(0), Some(m2));
        assert_eq!(tree.step_forward(0), Some(m3));
        assert_eq!(tree.step_forward(0), None);

        assert_eq!(tree.go_to_root(), root);
        assert_eq!(tree.current(), root);
    }

    #[test]
    fn play_or_select_reuses_matching_move_and_branches_otherwise() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let b1 = tree.play_or_select(Color::Black, pt(3, 3));
        let b1_rev = tree.get(b1).unwrap().revision;
        let len_after_first = tree.nodes.len();

        tree.go_to_root();
        assert_eq!(tree.play_or_select(Color::Black, pt(3, 3)), b1);
        assert_eq!(tree.current(), b1);
        assert_eq!(tree.nodes.len(), len_after_first);
        assert_eq!(tree.get(b1).unwrap().revision, b1_rev);

        // Different points and colors each create a new branch.
        tree.go_to_root();
        let b2 = tree.play_or_select(Color::Black, pt(15, 3));
        tree.go_to_root();
        let w1 = tree.play_or_select(Color::White, pt(3, 3));
        tree.go_to_root();
        let pass = tree.play_or_select(Color::Black, Move::Pass);
        tree.go_to_root();
        assert_eq!(tree.play_or_select(Color::Black, Move::Pass), pass);

        // Do not reuse a regular-move branch if the matching node has extra setup stones.
        let setup_branch = tree
            .append_child(root, Some((Color::Black, pt(9, 9))))
            .unwrap();
        tree.get_mut(setup_branch)
            .unwrap()
            .setup_black
            .push(Point { x: 0, y: 0 });
        tree.go_to_root();
        let plain_branch = tree.play_or_select(Color::Black, pt(9, 9));
        assert_ne!(plain_branch, setup_branch);

        assert_eq!(
            tree.get(root).unwrap().children,
            vec![b1, b2, w1, pass, setup_branch, plain_branch]
        );
    }

    #[test]
    fn switch_sibling_moves_without_wraparound() {
        let mut tree = GameTree::new(GameInfo::default());
        let b0 = tree.play_or_select(Color::Black, pt(3, 3));
        let only_child = tree.play_or_select(Color::White, pt(4, 4));
        assert_eq!(tree.switch_sibling(-1), None);
        assert_eq!(tree.switch_sibling(1), None);
        assert_eq!(tree.current(), only_child);

        tree.go_to_root();
        let b1 = tree.play_or_select(Color::Black, pt(15, 3));
        tree.go_to_root();
        let b2 = tree.play_or_select(Color::Black, pt(15, 15));

        assert!(tree.set_current(b0));
        assert_eq!(tree.switch_sibling(0), None);
        assert_eq!(tree.switch_sibling(-1), None);
        assert_eq!(tree.switch_sibling(isize::MIN), None);
        assert_eq!(tree.switch_sibling(isize::MAX), None);
        assert_eq!(tree.switch_sibling(1), Some(b1));
        assert_eq!(tree.switch_sibling(1), Some(b2));
        assert_eq!(tree.switch_sibling(1), None);
        assert_eq!(tree.current(), b2);
        assert_eq!(tree.switch_sibling(-2), Some(b0));
        assert_eq!(tree.switch_sibling(3), None);
        assert_eq!(tree.current(), b0);
    }

    #[test]
    fn delete_subtree_tombstones_nodes_preserves_ids_and_updates_cursor() {
        let mut tree = GameTree::new(GameInfo::default());
        let m1 = tree.play_or_select(Color::Black, pt(15, 3));
        let v1 = tree.play_or_select(Color::White, pt(3, 3));
        let v1a = tree.play_or_select(Color::Black, pt(3, 15));
        let v1a1 = tree.play_or_select(Color::White, pt(15, 15));
        assert!(tree.set_current(v1));
        let v1b = tree.play_or_select(Color::Black, pt(9, 9));

        assert!(tree.set_current(m1));
        let v2 = tree.play_or_select(Color::White, pt(4, 4));
        let v2a = tree.play_or_select(Color::Black, pt(14, 14));

        let arena_len = tree.nodes.len();
        let m1_rev = tree.get(m1).unwrap().revision;
        let v2_rev = tree.get(v2).unwrap().revision;
        let old_revs: Vec<(NodeId, u64)> = [v1, v1a, v1a1, v1b]
            .into_iter()
            .map(|id| (id, tree.get(id).unwrap().revision))
            .collect();

        // The cursor is on sibling branch v2a; deleting v1 must not move it.
        assert_eq!(tree.current(), v2a);
        let removed = tree.delete_subtree(v1);
        assert_eq!(removed, vec![v1, v1a, v1a1, v1b]);
        assert_eq!(tree.nodes.len(), arena_len);
        assert_eq!(tree.current(), v2a);
        assert_eq!(tree.get(m1).unwrap().children, vec![v2]);
        assert_eq!(tree.get(m1).unwrap().revision, m1_rev);
        assert_eq!(tree.get(v2).unwrap().revision, v2_rev);

        for (id, old_rev) in old_revs {
            assert_eq!(tree.get(id), None);
            assert_eq!(tree.get_mut(id), None);
            assert!(!tree.set_current(id));
            assert!(tree.nodes[id.0].deleted);
            assert!(tree.nodes[id.0].children.is_empty());
            assert!(tree.nodes[id.0].revision > old_rev);
        }

        // Deleting an already tombstoned node has no effect.
        assert!(tree.delete_subtree(v1).is_empty());
        assert_eq!(tree.append_child(v1, None), None);

        // If the cursor is inside the deleted subtree, move it back to the subtree's parent m1.
        assert_eq!(tree.delete_subtree(v2), vec![v2, v2a]);
        assert_eq!(tree.current(), m1);
        assert!(tree.get(m1).unwrap().children.is_empty());
        assert_eq!(tree.nodes.len(), arena_len);
    }

    #[test]
    fn delete_subtree_rejects_root_and_out_of_bounds() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let m1 = tree.play_or_select(Color::Black, pt(3, 3));

        assert!(tree.delete_subtree(root).is_empty());
        assert!(tree.delete_subtree(NodeId(999)).is_empty());
        assert!(tree.get(root).is_some());
        assert_eq!(tree.get(root).unwrap().children, vec![m1]);
        assert_eq!(tree.current(), m1);
        assert_eq!(tree.append_child(NodeId(999), None), None);
    }

    #[test]
    fn path_to_and_from_root() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let m1 = tree.play_or_select(Color::Black, pt(15, 3));
        let m2 = tree.play_or_select(Color::White, pt(3, 15));

        assert_eq!(tree.path_to_root(root), vec![root]);
        assert_eq!(tree.path_from_root(root), vec![root]);
        assert_eq!(tree.path_to_root(m2), vec![m2, m1, root]);
        assert_eq!(tree.path_from_root(m2), vec![root, m1, m2]);

        tree.delete_subtree(m1);
        assert!(tree.path_to_root(m2).is_empty());
        assert!(tree.path_from_root(m2).is_empty());
        assert!(tree.path_to_root(NodeId(999)).is_empty());
    }

    #[test]
    fn invalidate_subtree_updates_only_target_and_live_descendants() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let a = tree.play_or_select(Color::Black, pt(3, 3));
        let a1 = tree.play_or_select(Color::White, pt(4, 4));
        tree.go_to_root();
        let b = tree.play_or_select(Color::Black, pt(15, 15));

        let root_rev = tree.get(root).unwrap().revision;
        let a_rev = tree.get(a).unwrap().revision;
        let a1_rev = tree.get(a1).unwrap().revision;
        let b_rev = tree.get(b).unwrap().revision;

        let updated = tree.invalidate_subtree(a);
        assert_eq!(updated, vec![a, a1]);
        assert!(tree.get(a).unwrap().revision > a_rev);
        assert!(tree.get(a1).unwrap().revision > a1_rev);
        assert_eq!(tree.get(root).unwrap().revision, root_rev);
        assert_eq!(tree.get(b).unwrap().revision, b_rev);

        tree.delete_subtree(b);
        assert!(tree.invalidate_subtree(b).is_empty());
        assert!(tree.invalidate_subtree(NodeId(999)).is_empty());
    }

    #[test]
    fn handles_deep_chain_iteratively() {
        let mut tree = GameTree::new(GameInfo::default());
        let root = tree.root();
        let mut first = root;
        let mut last = root;
        for step in 0..1_000_u32 {
            let color = if step % 2 == 0 {
                Color::Black
            } else {
                Color::White
            };
            last = tree.append_child(last, Some((color, Move::Pass))).unwrap();
            if step == 0 {
                first = last;
            }
        }
        assert!(tree.set_current(last));
        assert_eq!(tree.get(last).unwrap().depth, 1_000);
        assert_eq!(tree.path_to_root(last).len(), 1_001);
        assert_eq!(tree.delete_subtree(first).len(), 1_000);
        assert_eq!(tree.current(), root);
    }
}
