use crate::i18n::Language;
use go_core::{GameInfo, GameTree, export_sgf, parse_sgf_collection};
use rfd::FileDialog;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_SGF_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PLAYER_SEGMENT_CHARS: usize = 32;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// First game parsed from a file or text, with summary statistics.
pub struct LoadedSgf {
    pub tree: GameTree,
    pub game_count: usize,
    pub node_count: usize,
}

/// File-operation notice displayed in the status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNotice {
    pub text: String,
    pub is_error: bool,
}

impl FileNotice {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

/// Global file-operation shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileShortcut {
    Open,
    Save,
    SaveAs,
}

/// Open the native "Open SGF" file dialog.
pub(crate) fn pick_open_path(initial_dir: Option<&Path>, lang: Language) -> Option<PathBuf> {
    let s = lang.strings();
    let mut dialog = FileDialog::new()
        .set_title(s.dialog_open_sgf_title)
        .add_filter(s.dialog_sgf_filter, &["sgf", "SGF"]);
    if let Some(dir) = initial_dir {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_file()
}

/// Open the native "Save SGF" file dialog.
pub(crate) fn pick_save_path(
    initial_dir: Option<&Path>,
    default_name: &str,
    lang: Language,
) -> Option<PathBuf> {
    let s = lang.strings();
    let mut dialog = FileDialog::new()
        .set_title(s.dialog_save_sgf_title)
        .add_filter(s.dialog_sgf_filter, &["sgf", "SGF"])
        .set_file_name(default_name);
    if let Some(dir) = initial_dir {
        dialog = dialog.set_directory(dir);
    }
    dialog.save_file()
}

/// Read and parse a UTF-8 SGF file (including regular-file and size-limit checks).
pub(crate) fn read_sgf_file(path: &Path, lang: Language) -> Result<LoadedSgf, String> {
    let metadata =
        fs::metadata(path).map_err(|err| lang.sgf_read_failed(path, &err.to_string()))?;
    if !metadata.is_file() {
        return Err(lang.sgf_not_regular_file(path));
    }
    if metadata.len() > MAX_SGF_BYTES {
        return Err(lang.sgf_too_large(path, MAX_SGF_BYTES / (1024 * 1024)));
    }
    let bytes = fs::read(path).map_err(|err| lang.sgf_read_failed(path, &err.to_string()))?;
    let content = String::from_utf8(bytes)
        .map_err(|err| lang.sgf_invalid_utf8(path, err.utf8_error().valid_up_to()))?;
    parse_sgf_str(&content, lang).map_err(|err| lang.sgf_parse_failed(path, &err))
}

/// Parse an SGF collection and return the first game.
pub(crate) fn parse_sgf_str(content: &str, lang: Language) -> Result<LoadedSgf, String> {
    let trees = parse_sgf_collection(content).map_err(|err| err.to_string())?;
    let game_count = trees.len();
    let Some(tree) = trees.into_iter().next() else {
        return Err(lang.sgf_no_games().to_string());
    };
    let node_count = count_live_nodes(&tree);
    Ok(LoadedSgf {
        tree,
        game_count,
        node_count,
    })
}

/// Serialize first, then atomically replace the target using a short-named temporary file in the same directory.
/// This prevents partial failures from corrupting the original game or exceeding filename limits.
pub(crate) fn write_sgf_file(path: &Path, tree: &GameTree, lang: Language) -> Result<(), String> {
    let content = export_sgf(tree).map_err(|err| lang.sgf_serialize_failed(&err.to_string()))?;
    let parent = non_empty_parent(path).unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".katrain-rs-save-{pid}-{seq}.tmp"));

    let write_res = (|| -> io::Result<()> {
        let mut file = File::create_new(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(lang.sgf_write_temp_failed(&tmp_path, &err.to_string()));
    }

    if let Err(err) = replace_file(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(lang.sgf_save_failed(path, &err.to_string()));
    }
    Ok(())
}

/// Return a non-empty parent directory (avoid storing `""` as the last directory for a relative filename).
pub fn non_empty_parent(path: &Path) -> Option<&Path> {
    path.parent().filter(|dir| !dir.as_os_str().is_empty())
}

/// Prefer the current file's directory; otherwise use the directory from the most recent open or save.
pub fn initial_dialog_dir(current_path: Option<&Path>, last_dir: Option<&Path>) -> Option<PathBuf> {
    let from_current = current_path
        .and_then(non_empty_parent)
        .filter(|dir| dir.is_dir());
    from_current
        .or_else(|| last_dir.filter(|dir| dir.is_dir()))
        .map(Path::to_path_buf)
}

/// Append `.sgf` if the save path has no extension.
pub fn ensure_sgf_extension(path: PathBuf) -> PathBuf {
    if path.extension().is_none() && path.file_name().is_some() {
        let mut os = path.into_os_string();
        os.push(".sgf");
        PathBuf::from(os)
    } else {
        path
    }
}

/// Generate the default save-dialog filename: reuse the current filename, or sanitize and join the Black and White player names.
pub fn default_save_filename(info: &GameInfo, current_path: Option<&Path>) -> String {
    if let Some(name) = current_path
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        && !name.is_empty()
    {
        return name.to_string();
    }
    let black = info
        .player_black
        .as_deref()
        .map(sanitize_filename_segment)
        .filter(|s| !s.is_empty());
    let white = info
        .player_white
        .as_deref()
        .map(sanitize_filename_segment)
        .filter(|s| !s.is_empty());
    match (black, white) {
        (Some(b), Some(w)) => format!("{b}_vs_{w}.sgf"),
        (Some(b), None) => format!("{b}.sgf"),
        (None, Some(w)) => format!("{w}.sgf"),
        (None, None) => format!("game_{}x{}.sgf", info.board_x, info.board_y),
    }
}

/// Extract the filename for the title bar and status bar.
pub fn display_file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Generate the main-window title, including `*` when there are unsaved changes.
/// Generate the main-window title, including `*` when there are unsaved changes.
pub(crate) fn format_window_title(
    app_title: &str,
    current_path: Option<&Path>,
    is_dirty: bool,
    lang: Language,
) -> String {
    let untitled = lang.strings().window_title_untitled;
    match (current_path, is_dirty) {
        (None, false) => app_title.to_string(),
        (None, true) => format!("*{untitled} - {app_title}"),
        (Some(path), false) => format!("{} - {app_title}", display_file_name(path)),
        (Some(path), true) => format!("*{} - {app_title}", display_file_name(path)),
    }
}

/// Extract and consume the first file shortcut (`Ctrl/Cmd + O / S / Shift+S`) from this frame's `egui` input queue.
pub fn take_file_shortcut(input: &mut egui::InputState) -> Option<FileShortcut> {
    let idx = input
        .events
        .iter()
        .position(|event| classify_file_event(event).is_some())?;
    let event = input.events.remove(idx);
    classify_file_event(&event)
}

fn classify_file_event(event: &egui::Event) -> Option<FileShortcut> {
    let egui::Event::Key {
        key,
        pressed: true,
        repeat: false,
        modifiers,
        ..
    } = event
    else {
        return None;
    };
    if !modifiers.command || modifiers.alt {
        return None;
    }
    match (*key, modifiers.shift) {
        (egui::Key::O, false) => Some(FileShortcut::Open),
        (egui::Key::S, false) => Some(FileShortcut::Save),
        (egui::Key::S, true) => Some(FileShortcut::SaveAs),
        _ => None,
    }
}

fn count_live_nodes(tree: &GameTree) -> usize {
    let mut visited = HashSet::new();
    let mut stack = vec![tree.root()];
    while let Some(node_id) = stack.pop() {
        let Some(node) = tree.get(node_id) else {
            continue;
        };
        if visited.insert(node_id) {
            stack.extend(node.children.iter().copied());
        }
    }
    visited.len()
}

fn sanitize_filename_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars().take(MAX_PLAYER_SEGMENT_CHARS) {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    out.trim_matches(['_', '.', ' ']).to_string()
}

#[cfg(not(windows))]
fn replace_file(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(windows)]
fn replace_file(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if dst.exists() => {
            fs::remove_file(dst)?;
            fs::rename(src, dst).or(Err(err))
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, InputState, Key, Modifiers};
    use go_core::{Color, Move, Point};

    fn key_event(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        }
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("katrain-rs-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ensure_sgf_extension_appends_only_when_missing() {
        assert_eq!(
            ensure_sgf_extension(PathBuf::from("/tmp/review")),
            PathBuf::from("/tmp/review.sgf")
        );
        assert_eq!(
            ensure_sgf_extension(PathBuf::from("/tmp/review.sgf")),
            PathBuf::from("/tmp/review.sgf")
        );
        assert_eq!(
            ensure_sgf_extension(PathBuf::from("/tmp/review.SGF")),
            PathBuf::from("/tmp/review.SGF")
        );
    }

    #[test]
    fn default_save_filename_prefers_current_or_sanitizes_players() {
        let info = GameInfo {
            board_x: 19,
            board_y: 19,
            player_black: Some("黑/棋:A".to_string()),
            player_white: Some("白*棋?".to_string()),
            ..GameInfo::default()
        };
        assert_eq!(
            default_save_filename(&info, Some(Path::new("/games/existing.sgf"))),
            "existing.sgf"
        );
        assert_eq!(default_save_filename(&info, None), "黑_棋_A_vs_白_棋.sgf");

        let empty = GameInfo {
            board_x: 13,
            board_y: 13,
            ..GameInfo::default()
        };
        assert_eq!(default_save_filename(&empty, None), "game_13x13.sgf");
    }

    #[test]
    fn format_window_title_tracks_path_and_dirty_flag() {
        assert_eq!(
            format_window_title("KaTrain-rs", None, false, Language::En),
            "KaTrain-rs"
        );
        assert_eq!(
            format_window_title("KaTrain-rs", None, true, Language::En),
            "*Untitled - KaTrain-rs"
        );
        assert_eq!(
            format_window_title("KaTrain-rs", None, true, Language::ZhCn),
            "*未命名 - KaTrain-rs"
        );
        assert_eq!(
            format_window_title("KaTrain-rs", None, true, Language::Ja),
            "*無題 - KaTrain-rs"
        );
        assert_eq!(
            format_window_title("KaTrain-rs", None, true, Language::Ko),
            "*제목 없음 - KaTrain-rs"
        );
        assert_eq!(
            format_window_title(
                "KaTrain-rs",
                Some(Path::new("/a/b/demo.sgf")),
                false,
                Language::En
            ),
            "demo.sgf - KaTrain-rs"
        );
        assert_eq!(
            format_window_title(
                "KaTrain-rs",
                Some(Path::new("/a/b/demo.sgf")),
                true,
                Language::En
            ),
            "*demo.sgf - KaTrain-rs"
        );
    }

    #[test]
    fn write_and_read_sgf_roundtrip_and_error_cases() {
        let dir = unique_temp_dir("sgf-io");
        let target = dir.join("match.sgf");

        let mut tree = GameTree::new(GameInfo::default());
        let m1 = tree.play_or_select(Color::Black, Move::Play(Point { x: 15, y: 3 }));
        tree.get_mut(m1).unwrap().comment = "Opening on a star point".to_string();
        write_sgf_file(&target, &tree, Language::En).unwrap();

        // Verify overwrite behavior and ensure no temporary files remain.
        tree.play_or_select(Color::White, Move::Play(Point { x: 3, y: 15 }));
        write_sgf_file(&target, &tree, Language::En).unwrap();

        let entries: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(entries, vec![target.clone()]);

        let loaded = read_sgf_file(&target, Language::En).unwrap();
        assert_eq!(loaded.game_count, 1);
        assert_eq!(loaded.node_count, 3);
        let first = loaded.tree.get(loaded.tree.root()).unwrap().children[0];
        assert_eq!(
            loaded.tree.get(first).unwrap().comment,
            "Opening on a star point"
        );

        let multi = dir.join("collection.sgf");
        fs::write(&multi, "(;SZ[9];B[ee])(;SZ[9];B[cc])").unwrap();
        let multi_loaded = read_sgf_file(&multi, Language::En).unwrap();
        assert_eq!(multi_loaded.game_count, 2);
        assert_eq!(multi_loaded.node_count, 2);

        let bad_utf8 = dir.join("gbk.sgf");
        fs::write(&bad_utf8, [b'(', b';', 0xFF, b')']).unwrap();
        let err = read_sgf_file(&bad_utf8, Language::En).err().unwrap();
        assert!(err.contains("UTF-8"));
        assert!(err.contains('2'));
        let err_zh = read_sgf_file(&bad_utf8, Language::ZhCn).err().unwrap();
        assert!(err_zh.contains("UTF-8"));
        assert!(err_zh.contains('2'));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn take_file_shortcut_consumes_only_non_repeat_command_keys() {
        let cmd = Modifiers {
            command: true,
            ..Modifiers::NONE
        };
        let cmd_shift = Modifiers {
            command: true,
            shift: true,
            ..Modifiers::NONE
        };
        let cmd_alt = Modifiers {
            command: true,
            alt: true,
            ..Modifiers::NONE
        };

        let mut input = InputState::default();
        input.events = vec![
            key_event(Key::O, true, false, Modifiers::NONE),
            key_event(Key::O, true, true, cmd),
            key_event(Key::S, true, false, cmd_alt),
            key_event(Key::O, false, false, cmd),
            key_event(Key::O, true, false, cmd),
            key_event(Key::S, true, false, cmd),
            key_event(Key::S, true, false, cmd_shift),
        ];

        assert_eq!(take_file_shortcut(&mut input), Some(FileShortcut::Open));
        assert_eq!(take_file_shortcut(&mut input), Some(FileShortcut::Save));
        assert_eq!(take_file_shortcut(&mut input), Some(FileShortcut::SaveAs));
        assert_eq!(take_file_shortcut(&mut input), None);
        assert_eq!(input.events.len(), 4);
    }
}
