use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const CJK_FONT_KEY: &str = "system-cjk-fallback";
const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 尝试加载一款本地 CJK 字体并追加为 `egui` 字体回退，保留内置字体用于数字与拉丁字符。
///
/// 可通过环境变量 `KATRAIN_FONT_PATH` 指定优先字体文件路径；未找到可用字体时仅记录告警。
pub(crate) fn install_system_cjk_fallback(ctx: &egui::Context) {
    for path in candidate_font_paths() {
        let Some(bytes) = try_read_font(&path) else {
            continue;
        };

        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            CJK_FONT_KEY.to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push(CJK_FONT_KEY.to_owned());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push(CJK_FONT_KEY.to_owned());
        ctx.set_fonts(fonts);

        tracing::info!(path = %path.display(), "已加载系统 CJK 字体回退");
        return;
    }

    tracing::warn!("未在默认目录找到系统 CJK 字体，若中文显示为方块请设置 KATRAIN_FONT_PATH");
}

fn candidate_font_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(custom) = std::env::var_os("KATRAIN_FONT_PATH").filter(|v| !v.is_empty()) {
        paths.push(PathBuf::from(custom));
    }
    paths.extend(platform_font_paths().iter().map(PathBuf::from));
    paths
}

#[cfg(target_os = "linux")]
const fn platform_font_paths() -> &'static [&'static str] {
    &[
        "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSansSC-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ]
}

#[cfg(target_os = "macos")]
const fn platform_font_paths() -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
    ]
}

#[cfg(target_os = "windows")]
const fn platform_font_paths() -> &'static [&'static str] {
    &[r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simhei.ttf"]
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const fn platform_font_paths() -> &'static [&'static str] {
    &[]
}

fn try_read_font(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() < 4 || meta.len() > MAX_FONT_FILE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    has_supported_font_magic(&bytes).then_some(bytes)
}

fn has_supported_font_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"ttcf")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_font_headers_and_rejects_others() {
        assert!(has_supported_font_magic(b"\x00\x01\x00\x00rest"));
        assert!(has_supported_font_magic(b"OTTOrest"));
        assert!(has_supported_font_magic(b"truerest"));
        assert!(has_supported_font_magic(b"ttcfrest"));
        assert!(!has_supported_font_magic(b"wOF2rest"));
        assert!(!has_supported_font_magic(b"abc"));
        assert!(!has_supported_font_magic(b""));
    }
}
