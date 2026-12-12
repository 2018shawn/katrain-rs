use crate::types::{Color, GameInfo, Move, Point};
use serde::{Deserialize, Serialize};

/// Arena 节点索引。删除子树时采用墓碑标记（`deleted = true`），
/// 不做数组紧缩，确保外部异步回调持有的 `NodeId` 永不漂移。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NodeId(pub usize);

/// 棋谱树中的单个节点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    /// 第 0 个元素默认代表主线或优先延续分支。
    pub children: Vec<NodeId>,
    /// 根节点通常为 `None`；普通落子节点为 `Some((color, mv))`。
    pub play: Option<(Color, Move)>,
    /// 摆子属性（SGF 中的 `AB` / `AW`）。
    pub setup_black: Vec<Point>,
    pub setup_white: Vec<Point>,
    /// 节点注释（SGF 中的 `C`）。
    pub comment: String,
    /// 距根节点的深度（根节点为 0），方便 UI 直接显示手数。
    pub depth: u32,
    /// 节点逻辑删除标记。
    pub deleted: bool,
    /// 节点被修改（如删除/重建）后递增，供上层判定分析缓存是否失效。
    pub revision: u64,
    /// 显式指定的下一手行棋方（SGF 中的 `PL`）。
    pub next_player: Option<Color>,
}

/// 基于 `Vec<GameNode>` 的 Arena 棋谱树。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GameTree {
    pub info: GameInfo,
    nodes: Vec<GameNode>,
    root: NodeId,
    current: NodeId,
    next_revision: u64,
}

impl GameTree {
    /// 创建仅包含空根节点的新棋谱树。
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

    /// 分配下一个单调递增的修订号。
    pub fn bump_revision(&mut self) -> u64 {
        let rev = self.next_revision;
        self.next_revision += 1;
        rev
    }

    /// 在 `parent` 下直接追加新子节点并返回其 `NodeId`（不去重、不移动 `current`）。
    /// 若 `parent` 不存在或已被逻辑删除，返回 `None`。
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

    /// 在当前节点下查找匹配的纯落子分支（不含额外 `AB`/`AW` 摆子）；
    /// 若已存在则直接切换过去，否则追加新子节点并移动 `current`。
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

    /// 向父节点回退一步；已在根节点或父节点无效时返回 `None`。
    pub fn step_back(&mut self) -> Option<NodeId> {
        let parent_id = self.get(self.current)?.parent?;
        self.set_current(parent_id).then_some(parent_id)
    }

    /// 将当前游标直接重置到根节点并返回根节点索引。
    pub fn go_to_root(&mut self) -> NodeId {
        self.current = self.root;
        self.root
    }

    /// 沿指定下标的子分支前进一步（`0` 为主线/优先延续分支）；越界或目标已删除返回 `None`。
    pub fn step_forward(&mut self, branch_index: usize) -> Option<NodeId> {
        let child_id = self
            .get(self.current)?
            .children
            .get(branch_index)
            .copied()?;
        self.set_current(child_id).then_some(child_id)
    }

    /// 在同级分支间按偏移量切换（如 `-1` 切上一分支、`1` 切下一分支）。
    /// 不循环回绕；处于根节点、`delta == 0` 或目标下标越界时返回 `None` 且不移动游标。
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

    /// 使用迭代 DFS 逻辑删除 `id` 及其全部后代节点（设置墓碑标记并递增各自 `revision`），
    /// 同时将其从父节点 `children` 列表中摘除（保持其余兄弟顺序），按前序返回被删节点列表。
    ///
    /// - 根节点不可删除；传入根节点、越界或已删除节点时返回空 `Vec`。
    /// - 若当前游标 `current` 位于被删子树内，自动回退至 `id` 的父节点。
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

    /// 迭代递增 `id` 及其所有存活后代节点的 `revision`，按前序返回受影响节点列表，
    /// 供上层在修改节点摆子等会影响后续局面的属性后使分析缓存失效。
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

    /// 返回从 `id` 向上回溯至根节点的路径（顺序为 `[id, parent, ..., root]`）。
    /// 若 `id` 不存在、已被删除或无法连通至根节点，返回空 `Vec`。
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

    /// 返回从根节点向下至 `id` 的路径（顺序为 `[root, ..., parent, id]`），便于按手顺重放局面。
    /// 若 `id` 不存在、已被删除或无法连通至根节点，返回空 `Vec`。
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

        // 不同落点与不同棋色均建立新分支
        tree.go_to_root();
        let b2 = tree.play_or_select(Color::Black, pt(15, 3));
        tree.go_to_root();
        let w1 = tree.play_or_select(Color::White, pt(3, 3));
        tree.go_to_root();
        let pass = tree.play_or_select(Color::Black, Move::Pass);
        tree.go_to_root();
        assert_eq!(tree.play_or_select(Color::Black, Move::Pass), pass);

        // 含额外摆子的同着法节点不被普通落子复用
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

        // 游标在兄弟分支 v2a 上，删除 v1 不应改变游标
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

        // 重复删除已墓碑节点无副作用
        assert!(tree.delete_subtree(v1).is_empty());
        assert_eq!(tree.append_child(v1, None), None);

        // 游标在被删子树内部时，自动回退到被删子树的父节点 m1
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
