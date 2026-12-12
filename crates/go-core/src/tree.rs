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

    /// 后续在清单 #8 中补全的具体操作签名：
    /// - `pub fn play_or_select(&mut self, color: Color, mv: Move) -> NodeId`
    /// - `pub fn step_back(&mut self) -> Option<NodeId>`
    /// - `pub fn step_forward(&mut self, branch_index: usize) -> Option<NodeId>`
    /// - `pub fn switch_sibling(&mut self, delta: isize) -> Option<NodeId>`
    /// - `pub fn delete_subtree(&mut self, id: NodeId) -> Vec<NodeId>`
    /// - `pub fn path_to_root(&self, id: NodeId) -> Vec<NodeId>`
    pub fn bump_revision(&mut self) -> u64 {
        let rev = self.next_revision;
        self.next_revision += 1;
        rev
    }
}
