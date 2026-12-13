use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const CJK_FONT_KEY: &str = "system-cjk-fallback";
const BOLD_FONT_KEY: &str = "system-bold-ui";
const BOLD_FONT_FAMILY: &str = "bold-ui";
const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;

static HAS_BOLD_FONT: AtomicBool = AtomicBool::new(false);

/// 尝试加载本地 CJK 回退字体与无衬线粗体字体，保留内置字体作为基础回退。
///
/// 可分别通过 `KATRAIN_FONT_PATH` 与 `KATRAIN_BOLD_FONT_PATH` 指定优先字体文件路径。
pub(crate) fn install_system_cjk_fallback(ctx: &egui::Context) {
    let cjk_font = load_first_font(&candidate_font_paths(
        "KATRAIN_FONT_PATH",
        platform_font_paths(),
    ));
    let bold_font = load_first_font(&candidate_font_paths(
        "KATRAIN_BOLD_FONT_PATH",
        platform_bold_font_paths(),
    ));

    let mut fonts = egui::FontDefinitions::default();
    let mut cjk_loaded = false;
    let mut bold_loaded = false;

    if let Some((path, bytes)) = cjk_font {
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
        cjk_loaded = true;
        tracing::info!(path = %path.display(), "已加载系统 CJK 字体回退");
    } else {
        tracing::warn!("未在默认目录找到系统 CJK 字体，若中文显示为方块请设置 KATRAIN_FONT_PATH");
    }

    if let Some((path, bytes)) = bold_font {
        fonts.font_data.insert(
            BOLD_FONT_KEY.to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        let mut chain = vec![BOLD_FONT_KEY.to_owned()];
        if let Some(base) = fonts.families.get(&egui::FontFamily::Proportional) {
            chain.extend(base.iter().cloned());
        }
        fonts
            .families
            .insert(egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY)), chain);
        bold_loaded = true;
        tracing::info!(path = %path.display(), "已加载系统粗体字体");
    } else {
        tracing::warn!(
            "未在默认目录找到系统粗体字体，候选点数字将使用轻量伪粗体回退，可设置 KATRAIN_BOLD_FONT_PATH 指定"
        );
    }

    if cjk_loaded || bold_loaded {
        ctx.set_fonts(fonts);
    }
    HAS_BOLD_FONT.store(bold_loaded, Ordering::Relaxed);
}

/// 返回是否已成功注册系统粗体字体族。
pub(crate) fn has_bold_font() -> bool {
    HAS_BOLD_FONT.load(Ordering::Relaxed)
}

/// 返回粗体字体族；未加载到系统粗体时安全退回 `Proportional`。
pub(crate) fn bold_font_family() -> egui::FontFamily {
    if has_bold_font() {
        egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY))
    } else {
        egui::FontFamily::Proportional
    }
}

fn candidate_font_paths(env_key: &str, defaults: &[&str]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(custom) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
        paths.push(PathBuf::from(custom));
    }
    paths.extend(defaults.iter().map(PathBuf::from));
    paths
}

fn load_first_font(paths: &[PathBuf]) -> Option<(PathBuf, Vec<u8>)> {
    paths
        .iter()
        .find_map(|path| try_read_font(path).map(|bytes| (path.clone(), bytes)))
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

#[cfg(target_os = "linux")]
const fn platform_bold_font_paths() -> &'static [&'static str] {
    &[
        "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-Bold.ttf",
        "/usr/share/fonts/truetype/liberation2/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/freefont/FreeSansBold.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Bold.otf",
    ]
}

#[cfg(target_os = "macos")]
const fn platform_bold_font_paths() -> &'static [&'static str] {
    &[
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/Library/Fonts/Arial Bold.ttf",
        "/System/Library/Fonts/Supplemental/Verdana Bold.ttf",
        "/System/Library/Fonts/STHeiti Medium.ttc",
    ]
}

#[cfg(target_os = "windows")]
const fn platform_bold_font_paths() -> &'static [&'static str] {
    &[
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\arialbd.ttf",
        r"C:\Windows\Fonts\msyhbd.ttc",
    ]
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const fn platform_bold_font_paths() -> &'static [&'static str] {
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
