use egui::{Event, InputState, Key, Modifiers, MouseWheelUnit, Vec2};
use go_core::GameTree;

/// 快进/快退（`Shift + ←/→`、`PageUp/PageDown`、`Shift + 滚轮`）单次步进手数。
pub const FAST_JUMP_STEPS: usize = 10;

/// 平滑触控板滚动触发 1 步翻谱所需的逻辑像素阈值。
const POINT_STEP_THRESHOLD: f32 = 36.0_f32;
/// 自由滚轮小数行增量触发 1 步翻谱的阈值。
const LINE_STEP_THRESHOLD: f32 = 1.0_f32;
/// 单次异常超大滚动事件允许折叠的最大步数。
const MAX_STEPS_PER_EVENT: f32 = 64.0_f32;

/// 棋谱树游标导航指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavAction {
    GoToRoot,
    StepBack(usize),
    StepForward(usize),
    GoToEnd,
    SwitchSibling(isize),
}

/// 顶层全局键盘快捷键语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    Nav(NavAction),
    Pass,
    ToggleCoords,
    ToggleAnalysis,
}

/// 当前节点的翻谱可用性与分支摘要，供导航控制卡渲染使用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavState {
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// 当前节点存在至少 2 个同级分支时为 `Some((当前序号_从1起, 同级总数))`。
    pub sibling_branch: Option<(usize, usize)>,
    /// 当前节点的存活直接子分支数。
    pub child_count: usize,
}

impl NavState {
    pub fn from_tree(tree: &GameTree) -> Self {
        let current_id = tree.current();
        let Some(node) = tree.get(current_id) else {
            return Self {
                can_go_back: false,
                can_go_forward: false,
                sibling_branch: None,
                child_count: 0,
            };
        };

        let parent_node = node.parent.and_then(|parent_id| tree.get(parent_id));
        let sibling_branch = parent_node.and_then(|parent| {
            let total = parent.children.len();
            if total <= 1 {
                return None;
            }
            let index = parent.children.iter().position(|&id| id == current_id)?;
            Some((index + 1, total))
        });

        let can_go_forward = node
            .children
            .first()
            .is_some_and(|&child_id| tree.get(child_id).is_some());

        Self {
            can_go_back: parent_node.is_some(),
            can_go_forward,
            sibling_branch,
            child_count: node.children.len(),
        }
    }
}

/// 聚合滚轮与触控板增量，保证离散滚轮每格稳步跳 1 手、平滑触控板不抖动连跳。
#[derive(Debug, Default, Clone, Copy)]
pub struct WheelNavigator {
    line_accum: f32,
    point_accum: f32,
}

impl WheelNavigator {
    pub fn reset(&mut self) {
        self.line_accum = 0.0_f32;
        self.point_accum = 0.0_f32;
    }

    pub fn push(&mut self, unit: MouseWheelUnit, delta: Vec2, fast: bool) -> Option<NavAction> {
        let raw = select_wheel_axis(delta, fast);
        if !raw.is_finite() || raw == 0.0_f32 {
            return None;
        }

        let steps = match unit {
            MouseWheelUnit::Page => {
                self.reset();
                if raw > 0.0_f32 { 1_i32 } else { -1_i32 }
            }
            MouseWheelUnit::Line => {
                self.point_accum = 0.0_f32;
                if raw.abs() >= LINE_STEP_THRESHOLD {
                    // 离散滚轮每格稳定步进 1 次，避免不同平台上报 1.0 或 3.0 行导致跳手不一致。
                    self.line_accum = 0.0_f32;
                    if raw > 0.0_f32 { 1_i32 } else { -1_i32 }
                } else {
                    consume_threshold(&mut self.line_accum, raw, LINE_STEP_THRESHOLD)
                }
            }
            MouseWheelUnit::Point => {
                self.line_accum = 0.0_f32;
                consume_threshold(&mut self.point_accum, raw, POINT_STEP_THRESHOLD)
            }
        };

        steps_to_nav_action(steps, fast)
    }
}

/// 将导航动作应用到 `GameTree`，仅当当前节点发生实际变化时返回 `true`。
pub fn apply_nav_action(tree: &mut GameTree, action: NavAction) -> bool {
    match action {
        NavAction::GoToRoot => {
            let before = tree.current();
            tree.go_to_root() != before
        }
        NavAction::StepBack(steps) => repeat_step(steps, || tree.step_back().is_some()),
        NavAction::StepForward(steps) => repeat_step(steps, || tree.step_forward(0).is_some()),
        NavAction::GoToEnd => {
            let mut moved = false;
            while tree.step_forward(0).is_some() {
                moved = true;
            }
            moved
        }
        NavAction::SwitchSibling(delta) => tree.switch_sibling(delta).is_some(),
    }
}

/// 按时间顺序从 `InputState` 中提取并消费本帧命中的快捷键按下事件。
/// 保留按键抬起事件与未绑定组合键，确保 `egui` 按键状态与默认行为完整。
pub fn take_keyboard_actions(input: &mut InputState) -> Vec<ShortcutAction> {
    let mut actions = Vec::new();
    input.events.retain(|event| {
        let Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        let Some((action, allow_repeat)) = classify_key(*key, *modifiers) else {
            return true;
        };
        if allow_repeat || !*repeat {
            actions.push(action);
        }
        false
    });
    actions
}

/// 从 `InputState` 中提取并消费棋盘区域上的滚轮翻谱事件（放行带 `Ctrl`/`Alt`/`Cmd` 的缩放滚轮）。
pub fn take_wheel_actions(input: &mut InputState, wheel: &mut WheelNavigator) -> Vec<NavAction> {
    let mut actions = Vec::new();
    input.events.retain(|event| {
        let Event::MouseWheel {
            unit,
            delta,
            modifiers,
            ..
        } = event
        else {
            return true;
        };
        if has_non_shift_modifier(*modifiers) {
            return true;
        }
        if let Some(action) = wheel.push(*unit, *delta, modifiers.shift) {
            actions.push(action);
        }
        false
    });
    actions
}

fn classify_key(key: Key, modifiers: Modifiers) -> Option<(ShortcutAction, bool)> {
    if has_non_shift_modifier(modifiers) {
        return None;
    }

    if modifiers.shift {
        return match key {
            Key::ArrowLeft => Some((
                ShortcutAction::Nav(NavAction::StepBack(FAST_JUMP_STEPS)),
                true,
            )),
            Key::ArrowRight => Some((
                ShortcutAction::Nav(NavAction::StepForward(FAST_JUMP_STEPS)),
                true,
            )),
            _ => None,
        };
    }

    match key {
        Key::ArrowLeft => Some((ShortcutAction::Nav(NavAction::StepBack(1)), true)),
        Key::ArrowRight => Some((ShortcutAction::Nav(NavAction::StepForward(1)), true)),
        Key::PageUp => Some((
            ShortcutAction::Nav(NavAction::StepBack(FAST_JUMP_STEPS)),
            true,
        )),
        Key::PageDown => Some((
            ShortcutAction::Nav(NavAction::StepForward(FAST_JUMP_STEPS)),
            true,
        )),
        Key::Home => Some((ShortcutAction::Nav(NavAction::GoToRoot), false)),
        Key::End => Some((ShortcutAction::Nav(NavAction::GoToEnd), false)),
        Key::ArrowUp => Some((ShortcutAction::Nav(NavAction::SwitchSibling(-1)), true)),
        Key::ArrowDown => Some((ShortcutAction::Nav(NavAction::SwitchSibling(1)), true)),
        Key::P => Some((ShortcutAction::Pass, false)),
        Key::C => Some((ShortcutAction::ToggleCoords, false)),
        Key::Space => Some((ShortcutAction::ToggleAnalysis, false)),
        _ => None,
    }
}

fn has_non_shift_modifier(modifiers: Modifiers) -> bool {
    modifiers.alt || modifiers.ctrl || modifiers.mac_cmd || modifiers.command
}

fn select_wheel_axis(delta: Vec2, allow_horizontal: bool) -> f32 {
    if delta.y.abs() >= delta.x.abs() {
        delta.y
    } else if allow_horizontal {
        delta.x
    } else {
        0.0_f32
    }
}

fn consume_threshold(accum: &mut f32, delta: f32, threshold: f32) -> i32 {
    if *accum * delta < 0.0_f32 {
        *accum = 0.0_f32;
    }
    *accum += delta;
    let raw_count = (*accum / threshold).trunc();
    if raw_count.abs() > MAX_STEPS_PER_EVENT {
        *accum = 0.0_f32;
        return raw_count.clamp(-MAX_STEPS_PER_EVENT, MAX_STEPS_PER_EVENT) as i32;
    }
    let count = raw_count as i32;
    if count != 0 {
        *accum -= (count as f32) * threshold;
    }
    count
}

fn steps_to_nav_action(steps: i32, fast: bool) -> Option<NavAction> {
    if steps == 0 {
        return None;
    }
    let stride = if fast { FAST_JUMP_STEPS } else { 1 };
    let count = usize::try_from(steps.unsigned_abs())
        .unwrap_or(usize::MAX)
        .saturating_mul(stride);
    if steps > 0 {
        Some(NavAction::StepBack(count))
    } else {
        Some(NavAction::StepForward(count))
    }
}

fn repeat_step(limit: usize, mut step: impl FnMut() -> bool) -> bool {
    let mut moved = false;
    for _ in 0..limit {
        if step() {
            moved = true;
        } else {
            break;
        }
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;
    use go_core::{Color, GameInfo, Move, Point};

    fn mv(x: u8, y: u8) -> Move {
        Move::Play(Point { x, y })
    }

    fn key_event(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        }
    }

    fn wheel_event(unit: MouseWheelUnit, delta: Vec2, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit,
            delta,
            modifiers,
        }
    }

    #[test]
    fn apply_nav_action_handles_steps_jumps_endpoints_and_boundaries() {
        let mut tree = GameTree::new(GameInfo::default());
        let mut nodes = vec![tree.root()];
        for step in 0..15_u8 {
            let color = if step % 2 == 0 {
                Color::Black
            } else {
                Color::White
            };
            nodes.push(tree.play_or_select(color, mv(step, 0)));
        }

        assert_eq!(tree.current(), nodes[15]);
        assert!(!apply_nav_action(&mut tree, NavAction::StepForward(1)));
        assert!(!apply_nav_action(&mut tree, NavAction::GoToEnd));

        assert!(apply_nav_action(&mut tree, NavAction::StepBack(1)));
        assert_eq!(tree.current(), nodes[14]);
        assert!(apply_nav_action(
            &mut tree,
            NavAction::StepBack(FAST_JUMP_STEPS)
        ));
        assert_eq!(tree.current(), nodes[4]);
        assert!(apply_nav_action(
            &mut tree,
            NavAction::StepBack(FAST_JUMP_STEPS)
        ));
        assert_eq!(tree.current(), nodes[0]);
        assert!(!apply_nav_action(&mut tree, NavAction::GoToRoot));
        assert!(!apply_nav_action(&mut tree, NavAction::StepBack(1)));

        assert!(apply_nav_action(&mut tree, NavAction::StepForward(1)));
        assert_eq!(tree.current(), nodes[1]);
        assert!(apply_nav_action(
            &mut tree,
            NavAction::StepForward(FAST_JUMP_STEPS)
        ));
        assert_eq!(tree.current(), nodes[11]);
        assert!(apply_nav_action(&mut tree, NavAction::GoToEnd));
        assert_eq!(tree.current(), nodes[15]);
        assert!(apply_nav_action(&mut tree, NavAction::GoToRoot));
        assert_eq!(tree.current(), nodes[0]);
    }

    #[test]
    fn apply_nav_action_switches_siblings_and_reports_nav_state() {
        let mut tree = GameTree::new(GameInfo::default());
        assert_eq!(
            NavState::from_tree(&tree),
            NavState {
                can_go_back: false,
                can_go_forward: false,
                sibling_branch: None,
                child_count: 0,
            }
        );

        let m1 = tree.play_or_select(Color::Black, mv(3, 3));
        let b0 = tree.play_or_select(Color::White, mv(15, 3));
        assert!(tree.set_current(m1));
        let b1 = tree.play_or_select(Color::White, mv(3, 15));
        assert!(tree.set_current(m1));
        let b2 = tree.play_or_select(Color::White, mv(15, 15));

        assert!(tree.set_current(m1));
        assert_eq!(
            NavState::from_tree(&tree),
            NavState {
                can_go_back: true,
                can_go_forward: true,
                sibling_branch: None,
                child_count: 3,
            }
        );

        assert!(apply_nav_action(&mut tree, NavAction::StepForward(1)));
        assert_eq!(tree.current(), b0);
        assert_eq!(NavState::from_tree(&tree).sibling_branch, Some((1, 3)));
        assert!(!apply_nav_action(&mut tree, NavAction::SwitchSibling(-1)));

        assert!(apply_nav_action(&mut tree, NavAction::SwitchSibling(1)));
        assert_eq!(tree.current(), b1);
        assert_eq!(NavState::from_tree(&tree).sibling_branch, Some((2, 3)));

        assert!(apply_nav_action(&mut tree, NavAction::SwitchSibling(1)));
        assert_eq!(tree.current(), b2);
        assert_eq!(NavState::from_tree(&tree).sibling_branch, Some((3, 3)));
        assert!(!apply_nav_action(&mut tree, NavAction::SwitchSibling(1)));
    }

    #[test]
    fn take_keyboard_actions_consumes_bound_keys_and_filters_repeats_and_modifiers() {
        let mut input = InputState::default();
        input.events = vec![
            key_event(Key::ArrowLeft, true, false, Modifiers::NONE),
            key_event(Key::ArrowLeft, true, true, Modifiers::NONE),
            key_event(Key::ArrowRight, true, false, Modifiers::SHIFT),
            key_event(Key::PageUp, true, false, Modifiers::NONE),
            key_event(Key::PageDown, true, false, Modifiers::NONE),
            key_event(Key::Home, true, false, Modifiers::NONE),
            key_event(Key::Home, true, true, Modifiers::NONE),
            key_event(Key::End, true, false, Modifiers::NONE),
            key_event(Key::ArrowUp, true, false, Modifiers::NONE),
            key_event(Key::ArrowDown, true, false, Modifiers::NONE),
            key_event(Key::P, true, false, Modifiers::NONE),
            key_event(Key::P, true, true, Modifiers::NONE),
            key_event(Key::C, true, false, Modifiers::NONE),
            key_event(Key::C, true, true, Modifiers::NONE),
            key_event(Key::Space, true, true, Modifiers::NONE),
            key_event(Key::X, true, false, Modifiers::NONE),
            // 以下事件均应原样保留，不触发翻谱或落子。
            key_event(Key::P, true, false, Modifiers::CTRL),
            key_event(Key::ArrowLeft, true, false, Modifiers::ALT),
            key_event(Key::P, false, false, Modifiers::NONE),
            key_event(Key::Space, true, false, Modifiers::NONE),
        ];

        let actions = take_keyboard_actions(&mut input);
        assert_eq!(
            actions,
            vec![
                ShortcutAction::Nav(NavAction::StepBack(1)),
                ShortcutAction::Nav(NavAction::StepBack(1)),
                ShortcutAction::Nav(NavAction::StepForward(FAST_JUMP_STEPS)),
                ShortcutAction::Nav(NavAction::StepBack(FAST_JUMP_STEPS)),
                ShortcutAction::Nav(NavAction::StepForward(FAST_JUMP_STEPS)),
                ShortcutAction::Nav(NavAction::GoToRoot),
                ShortcutAction::Nav(NavAction::GoToEnd),
                ShortcutAction::Nav(NavAction::SwitchSibling(-1)),
                ShortcutAction::Nav(NavAction::SwitchSibling(1)),
                ShortcutAction::Pass,
                ShortcutAction::ToggleCoords,
                ShortcutAction::ToggleAnalysis
            ]
        );
        assert_eq!(input.events.len(), 4);
    }

    #[test]
    fn wheel_navigator_handles_lines_points_reversal_and_modifiers() {
        let mut wheel = WheelNavigator::default();

        // 离散滚轮每格稳定步进 1 手（即使单格 delta 为 3.0 行）。
        assert_eq!(
            wheel.push(MouseWheelUnit::Line, Vec2::new(0.0_f32, 1.0_f32), false),
            Some(NavAction::StepBack(1))
        );
        assert_eq!(
            wheel.push(MouseWheelUnit::Line, Vec2::new(0.0_f32, -3.0_f32), false),
            Some(NavAction::StepForward(1))
        );

        // 小数行增量累积过阈值后触发。
        assert_eq!(
            wheel.push(MouseWheelUnit::Line, Vec2::new(0.0_f32, -0.6_f32), false),
            None
        );
        assert_eq!(
            wheel.push(MouseWheelUnit::Line, Vec2::new(0.0_f32, -0.6_f32), false),
            Some(NavAction::StepForward(1))
        );

        // 触控板像素增量跨阈值触发，反向滚动丢弃旧残差。
        assert_eq!(
            wheel.push(MouseWheelUnit::Point, Vec2::new(0.0_f32, -20.0_f32), false),
            None
        );
        assert_eq!(
            wheel.push(MouseWheelUnit::Point, Vec2::new(0.0_f32, -20.0_f32), false),
            Some(NavAction::StepForward(1))
        );
        assert_eq!(
            wheel.push(MouseWheelUnit::Point, Vec2::new(0.0_f32, 36.0_f32), false),
            Some(NavAction::StepBack(1))
        );

        // Shift 下兼容水平轴映射并按快进步长跳转；普通水平滑动忽略。
        assert_eq!(
            wheel.push(MouseWheelUnit::Point, Vec2::new(-50.0_f32, 2.0_f32), false),
            None
        );
        assert_eq!(
            wheel.push(MouseWheelUnit::Line, Vec2::new(-1.0_f32, 0.0_f32), true),
            Some(NavAction::StepForward(FAST_JUMP_STEPS))
        );

        let mut input = InputState::default();
        input.events = vec![
            wheel_event(
                MouseWheelUnit::Line,
                Vec2::new(0.0_f32, -1.0_f32),
                Modifiers::NONE,
            ),
            wheel_event(
                MouseWheelUnit::Line,
                Vec2::new(0.0_f32, 1.0_f32),
                Modifiers::CTRL,
            ),
        ];
        let actions = take_wheel_actions(&mut input, &mut wheel);
        assert_eq!(actions, vec![NavAction::StepForward(1)]);
        assert_eq!(input.events.len(), 1);
    }
}
