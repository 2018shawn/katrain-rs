use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

const CUSTOM_CJK_FONT_KEY: &str = "system-cjk-custom";
const SC_FONT_KEY: &str = "system-cjk-sc";
const JA_FONT_KEY: &str = "system-cjk-ja";
const KO_FONT_KEY: &str = "system-cjk-ko";
const BOLD_FONT_KEY: &str = "system-bold-ui";
const BOLD_FONT_FAMILY: &str = "bold-ui";
const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024;
const ACTIVE_SCRIPT_UNSET: u8 = 0;

const ENV_CUSTOM_CJK_FONT: &str = "KATRAIN_FONT_PATH";
const ENV_BOLD_FONT: &str = "KATRAIN_BOLD_FONT_PATH";

static LOADED_FONTS: OnceLock<LoadedFonts> = OnceLock::new();
static HAS_BOLD_FONT: AtomicBool = AtomicBool::new(false);
static ACTIVE_SCRIPT: AtomicU8 = AtomicU8::new(ACTIVE_SCRIPT_UNSET);

/// Preferred CJK glyph priority for shared Han ideographs and punctuation.
///
/// Kana and Hangul occupy disjoint Unicode ranges and remain readable in any
/// order as long as their respective system font slots were loaded at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CjkScript {
    #[default]
    Sc,
    Ja,
    Ko,
}

impl CjkScript {
    const ALL: [Self; 3] = [Self::Sc, Self::Ja, Self::Ko];

    const fn to_tag(self) -> u8 {
        match self {
            Self::Sc => 1,
            Self::Ja => 2,
            Self::Ko => 3,
        }
    }

    const fn font_key(self) -> &'static str {
        match self {
            Self::Sc => SC_FONT_KEY,
            Self::Ja => JA_FONT_KEY,
            Self::Ko => KO_FONT_KEY,
        }
    }

    const fn env_key(self) -> &'static str {
        match self {
            Self::Sc => "KATRAIN_FONT_SC_PATH",
            Self::Ja => "KATRAIN_FONT_JA_PATH",
            Self::Ko => "KATRAIN_FONT_KO_PATH",
        }
    }

    const fn log_label(self) -> &'static str {
        match self {
            Self::Sc => "zh-CN",
            Self::Ja => "ja",
            Self::Ko => "ko",
        }
    }

    /// Returns the fallback priority order for shared CJK code points.
    ///
    /// - `Sc`: Simplified Chinese -> Japanese -> Korean
    /// - `Ja`: Japanese -> Simplified Chinese -> Korean
    /// - `Ko`: Korean -> Simplified Chinese -> Japanese
    pub(crate) const fn fallback_order(self) -> [Self; 3] {
        match self {
            Self::Sc => [Self::Sc, Self::Ja, Self::Ko],
            Self::Ja => [Self::Ja, Self::Sc, Self::Ko],
            Self::Ko => [Self::Ko, Self::Sc, Self::Ja],
        }
    }
}

#[derive(Clone, Copy)]
struct FontCandidate {
    path: &'static str,
    index: u32,
}

impl FontCandidate {
    const fn first(path: &'static str) -> Self {
        Self { path, index: 0 }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    const fn with_index(path: &'static str, index: u32) -> Self {
        Self { path, index }
    }
}

struct OwnedCandidate {
    path: PathBuf,
    index: u32,
    from_env: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct FontFaceId {
    path: PathBuf,
    index: u32,
}

struct NamedFont {
    key: &'static str,
    data: Arc<egui::FontData>,
}

struct LoadedSlotInfo {
    key: &'static str,
    path: PathBuf,
    index: u32,
    reused: bool,
}

#[derive(Default)]
struct LoadedFonts {
    entries: Vec<NamedFont>,
    custom_cjk: Option<&'static str>,
    sc: Option<&'static str>,
    ja: Option<&'static str>,
    ko: Option<&'static str>,
    bold: Option<&'static str>,
}

impl LoadedFonts {
    fn script_key(&self, script: CjkScript) -> Option<&'static str> {
        match script {
            CjkScript::Sc => self.sc,
            CjkScript::Ja => self.ja,
            CjkScript::Ko => self.ko,
        }
    }

    fn set_script_key(&mut self, script: CjkScript, key: &'static str) {
        match script {
            CjkScript::Sc => self.sc = Some(key),
            CjkScript::Ja => self.ja = Some(key),
            CjkScript::Ko => self.ko = Some(key),
        }
    }

    fn has_any_font(&self) -> bool {
        !self.entries.is_empty()
    }

    fn has_reorderable_scripts(&self) -> bool {
        let mut first = None;
        for key in [self.sc, self.ja, self.ko].into_iter().flatten() {
            match first {
                None => first = Some(key),
                Some(prev) if prev != key => return true,
                Some(_) => {}
            }
        }
        false
    }

    fn ordered_cjk_keys(&self, preferred: CjkScript) -> Vec<&'static str> {
        let mut keys = Vec::with_capacity(4);
        if let Some(custom) = self.custom_cjk {
            keys.push(custom);
        }
        for script in preferred.fallback_order() {
            if let Some(key) = self.script_key(script)
                && !keys.contains(&key)
            {
                keys.push(key);
            }
        }
        keys
    }
}

/// Loads and caches local font faces once, then registers fallback chains prioritized for `preferred`.
///
/// Precedence inside `Proportional` and `Monospace` is:
/// built-in `egui` fonts -> `KATRAIN_FONT_PATH` (if set) -> `preferred.fallback_order()`.
/// Individual scripts can also be overridden with `KATRAIN_FONT_SC_PATH`,
/// `KATRAIN_FONT_JA_PATH`, and `KATRAIN_FONT_KO_PATH`.
/// Bold numeric overlays use `bold-ui` (override via `KATRAIN_BOLD_FONT_PATH`).
pub(crate) fn install_system_fonts(ctx: &egui::Context, preferred: CjkScript) {
    let loaded = LOADED_FONTS.get_or_init(load_system_fonts);
    HAS_BOLD_FONT.store(loaded.bold.is_some(), Ordering::Release);
    ACTIVE_SCRIPT.store(preferred.to_tag(), Ordering::Release);
    if loaded.has_any_font() {
        ctx.set_fonts(build_font_definitions(loaded, preferred));
    }
}

/// Reorders cached CJK fallback families for `preferred` without re-reading font files from disk.
///
/// Initializes system fonts first if called prior to [`install_system_fonts`].
/// Skips rebuilding the `egui` font atlas when the active script is unchanged or
/// fewer than two distinct CJK font faces were loaded.
pub(crate) fn apply_cjk_script_order(ctx: &egui::Context, preferred: CjkScript) {
    let Some(loaded) = LOADED_FONTS.get() else {
        install_system_fonts(ctx, preferred);
        return;
    };
    let next = preferred.to_tag();
    if ACTIVE_SCRIPT.swap(next, Ordering::AcqRel) == next {
        return;
    }
    if loaded.has_reorderable_scripts() {
        ctx.set_fonts(build_font_definitions(loaded, preferred));
    }
}

/// Returns whether a native system bold font family (`bold-ui`) was registered.
pub(crate) fn has_bold_font() -> bool {
    HAS_BOLD_FONT.load(Ordering::Acquire)
}

/// Returns the `bold-ui` family, safely falling back to `Proportional` when unavailable.
pub(crate) fn bold_font_family() -> egui::FontFamily {
    if has_bold_font() {
        egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY))
    } else {
        egui::FontFamily::Proportional
    }
}

fn load_system_fonts() -> LoadedFonts {
    let mut loaded = LoadedFonts::default();
    let mut ttc_cache: HashMap<PathBuf, Vec<u8>> = HashMap::new();
    let mut face_keys: HashMap<FontFaceId, &'static str> = HashMap::new();

    if let Some(info) = load_slot(
        &mut loaded,
        CUSTOM_CJK_FONT_KEY,
        ENV_CUSTOM_CJK_FONT,
        &[],
        &mut ttc_cache,
        &mut face_keys,
    ) {
        loaded.custom_cjk = Some(info.key);
        tracing::info!(
            path = %info.path.display(),
            index = info.index,
            "Loaded custom CJK font override"
        );
    }

    for script in CjkScript::ALL {
        if let Some(info) = load_slot(
            &mut loaded,
            script.font_key(),
            script.env_key(),
            platform_cjk_font_paths(script),
            &mut ttc_cache,
            &mut face_keys,
        ) {
            loaded.set_script_key(script, info.key);
            tracing::info!(
                script = script.log_label(),
                key = info.key,
                path = %info.path.display(),
                index = info.index,
                reused = info.reused,
                "Loaded system CJK fallback font"
            );
        } else {
            tracing::warn!(
                script = script.log_label(),
                env = script.env_key(),
                "No system font found for CJK script; set script env var or KATRAIN_FONT_PATH if glyphs render as boxes"
            );
        }
    }

    if let Some(info) = load_slot(
        &mut loaded,
        BOLD_FONT_KEY,
        ENV_BOLD_FONT,
        platform_bold_font_paths(),
        &mut ttc_cache,
        &mut face_keys,
    ) {
        loaded.bold = Some(info.key);
        tracing::info!(
            key = info.key,
            path = %info.path.display(),
            index = info.index,
            reused = info.reused,
            "Loaded system bold UI font"
        );
    } else {
        tracing::warn!(
            env = ENV_BOLD_FONT,
            "No system bold font found; candidate overlays will use Proportional with faux bold"
        );
    }

    loaded
}

fn build_font_definitions(loaded: &LoadedFonts, preferred: CjkScript) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    for entry in &loaded.entries {
        fonts
            .font_data
            .insert(entry.key.to_owned(), Arc::clone(&entry.data));
    }

    let cjk_chain = loaded.ordered_cjk_keys(preferred);
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        for key in &cjk_chain {
            list.push((*key).to_owned());
        }
    }

    if let Some(bold_key) = loaded.bold {
        let mut chain = vec![bold_key.to_owned()];
        if let Some(base) = fonts.families.get(&egui::FontFamily::Proportional) {
            for key in base {
                if key != bold_key {
                    chain.push(key.clone());
                }
            }
        }
        fonts
            .families
            .insert(egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY)), chain);
    }

    fonts
}

fn load_slot(
    loaded: &mut LoadedFonts,
    slot_key: &'static str,
    env_key: &str,
    defaults: &[FontCandidate],
    ttc_cache: &mut HashMap<PathBuf, Vec<u8>>,
    face_keys: &mut HashMap<FontFaceId, &'static str>,
) -> Option<LoadedSlotInfo> {
    for candidate in candidate_font_paths(env_key, defaults) {
        if !is_candidate_font_file(&candidate.path) {
            if candidate.from_env {
                tracing::warn!(
                    env = env_key,
                    path = %candidate.path.display(),
                    "Configured font override is missing, unreadable, or outside size limits; ignoring"
                );
            }
            continue;
        }

        let canonical =
            fs::canonicalize(&candidate.path).unwrap_or_else(|_| candidate.path.clone());
        let face_id = FontFaceId {
            path: canonical.clone(),
            index: candidate.index,
        };
        if let Some(&existing_key) = face_keys.get(&face_id) {
            return Some(LoadedSlotInfo {
                key: existing_key,
                path: candidate.path,
                index: candidate.index,
                reused: true,
            });
        }

        let Some(font_bytes) = load_face_bytes(&canonical, candidate.index, ttc_cache) else {
            if candidate.from_env {
                tracing::warn!(
                    env = env_key,
                    path = %candidate.path.display(),
                    index = candidate.index,
                    "Failed to load configured font override (unreadable, unsupported header, or invalid face index); ignoring"
                );
            }
            continue;
        };

        let mut font_data = egui::FontData::from_owned(font_bytes);
        font_data.index = candidate.index;
        loaded.entries.push(NamedFont {
            key: slot_key,
            data: Arc::new(font_data),
        });
        face_keys.insert(face_id, slot_key);

        return Some(LoadedSlotInfo {
            key: slot_key,
            path: candidate.path,
            index: candidate.index,
            reused: false,
        });
    }

    None
}

fn candidate_font_paths(env_key: &str, defaults: &[FontCandidate]) -> Vec<OwnedCandidate> {
    let mut paths = Vec::with_capacity(defaults.len() + 1);
    if let Some(custom) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
        paths.push(OwnedCandidate {
            path: PathBuf::from(custom),
            index: 0,
            from_env: true,
        });
    }
    paths.extend(defaults.iter().map(|candidate| OwnedCandidate {
        path: PathBuf::from(candidate.path),
        index: candidate.index,
        from_env: false,
    }));
    paths
}

fn is_candidate_font_file(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && (4..=MAX_FONT_FILE_BYTES).contains(&meta.len()))
}

fn load_face_bytes(
    canonical: &Path,
    index: u32,
    ttc_cache: &mut HashMap<PathBuf, Vec<u8>>,
) -> Option<Vec<u8>> {
    if let Some(cached) = ttc_cache.get(canonical) {
        return face_index_supported(cached, index).then(|| cached.clone());
    }

    let bytes = fs::read(canonical).ok()?;
    if !has_supported_font_magic(&bytes) {
        return None;
    }
    if bytes.starts_with(b"ttcf") {
        let face_count = ttc_face_count(&bytes)?;
        if face_count > 0 {
            ttc_cache.insert(canonical.to_path_buf(), bytes.clone());
        }
        return (index < face_count).then_some(bytes);
    }
    (index == 0).then_some(bytes)
}

fn has_supported_font_magic(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true" | b"ttcf")
    )
}

fn ttc_face_count(bytes: &[u8]) -> Option<u32> {
    if bytes.get(..4) != Some(b"ttcf") {
        return None;
    }
    let raw: [u8; 4] = bytes.get(8..12)?.try_into().ok()?;
    Some(u32::from_be_bytes(raw))
}

fn face_index_supported(bytes: &[u8], index: u32) -> bool {
    if !has_supported_font_magic(bytes) {
        return false;
    }
    if bytes.starts_with(b"ttcf") {
        ttc_face_count(bytes).is_some_and(|count| index < count)
    } else {
        index == 0
    }
}

#[cfg(target_os = "linux")]
const fn platform_cjk_font_paths(script: CjkScript) -> &'static [FontCandidate] {
    // Upstream NotoSansCJK-Regular.ttc orders regional faces as:
    // 0 = JP, 1 = KR, 2 = SC, 3 = TC (, 4 = HK).
    const SC: &[FontCandidate] = &[
        FontCandidate::first("/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/noto-cjk/NotoSansCJKsc-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/google-noto-cjk/NotoSansCJKsc-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/truetype/noto/NotoSansSC-Regular.ttf"),
        FontCandidate::first(
            "/usr/share/fonts/opentype/source-han-sans/SourceHanSansCN-Regular.otf",
        ),
        FontCandidate::with_index("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
        FontCandidate::with_index("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
        FontCandidate::with_index(
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
            2,
        ),
        FontCandidate::first("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc"),
        FontCandidate::first("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc"),
        FontCandidate::first("/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc"),
        FontCandidate::first("/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc"),
        FontCandidate::first("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf"),
    ];
    const JA: &[FontCandidate] = &[
        FontCandidate::first("/usr/share/fonts/opentype/noto/NotoSansCJKjp-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/noto-cjk/NotoSansCJKjp-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/google-noto-cjk/NotoSansCJKjp-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/truetype/noto/NotoSansJP-Regular.ttf"),
        FontCandidate::first(
            "/usr/share/fonts/opentype/source-han-sans/SourceHanSansJP-Regular.otf",
        ),
        FontCandidate::with_index("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
        FontCandidate::with_index("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
        FontCandidate::with_index(
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
            0,
        ),
        FontCandidate::first("/usr/share/fonts/opentype/ipafont-gothic/ipagp.ttf"),
        FontCandidate::first("/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf"),
        FontCandidate::first("/usr/share/fonts/OTF/ipagp.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/fonts-japanese-gothic.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/takao-gothic/TakaoPGothic.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/vlgothic/VL-PGothic-Regular.ttf"),
    ];
    const KO: &[FontCandidate] = &[
        FontCandidate::first("/usr/share/fonts/opentype/noto/NotoSansCJKkr-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/noto-cjk/NotoSansCJKkr-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/google-noto-cjk/NotoSansCJKkr-Regular.otf"),
        FontCandidate::first("/usr/share/fonts/truetype/noto/NotoSansKR-Regular.ttf"),
        FontCandidate::first(
            "/usr/share/fonts/opentype/source-han-sans/SourceHanSansKR-Regular.otf",
        ),
        FontCandidate::with_index("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 1),
        FontCandidate::with_index("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 1),
        FontCandidate::with_index(
            "/usr/share/fonts/google-noto-sans-cjk-fonts/NotoSansCJK-Regular.ttc",
            1,
        ),
        FontCandidate::first("/usr/share/fonts/truetype/nanum/NanumGothic.ttf"),
        FontCandidate::first("/usr/share/fonts/nanum/NanumGothic.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/unfonts-core/UnDotum.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/baekmuk/dotum.ttf"),
    ];

    match script {
        CjkScript::Sc => SC,
        CjkScript::Ja => JA,
        CjkScript::Ko => KO,
    }
}

#[cfg(target_os = "macos")]
const fn platform_cjk_font_paths(script: CjkScript) -> &'static [FontCandidate] {
    const SC: &[FontCandidate] = &[
        FontCandidate::first("/System/Library/Fonts/PingFang.ttc"),
        FontCandidate::first("/System/Library/Fonts/Hiragino Sans GB.ttc"),
        FontCandidate::first("/System/Library/Fonts/STHeiti Medium.ttc"),
    ];
    const JA: &[FontCandidate] = &[
        FontCandidate::first("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc"),
        FontCandidate::first("/System/Library/Fonts/Hiragino Sans W3.ttc"),
        FontCandidate::first("/System/Library/Fonts/Supplemental/Osaka.ttf"),
    ];
    const KO: &[FontCandidate] = &[
        FontCandidate::first("/System/Library/Fonts/AppleSDGothicNeo.ttc"),
        FontCandidate::first("/System/Library/Fonts/Supplemental/AppleGothic.ttf"),
    ];

    match script {
        CjkScript::Sc => SC,
        CjkScript::Ja => JA,
        CjkScript::Ko => KO,
    }
}

#[cfg(target_os = "windows")]
const fn platform_cjk_font_paths(script: CjkScript) -> &'static [FontCandidate] {
    const SC: &[FontCandidate] = &[
        FontCandidate::first(r"C:\Windows\Fonts\msyh.ttc"),
        FontCandidate::first(r"C:\Windows\Fonts\simhei.ttf"),
    ];
    const JA: &[FontCandidate] = &[
        FontCandidate::first(r"C:\Windows\Fonts\YuGothM.ttc"),
        FontCandidate::first(r"C:\Windows\Fonts\YuGothR.ttc"),
        FontCandidate::first(r"C:\Windows\Fonts\meiryo.ttc"),
        FontCandidate::first(r"C:\Windows\Fonts\msgothic.ttc"),
    ];
    const KO: &[FontCandidate] = &[
        FontCandidate::first(r"C:\Windows\Fonts\malgun.ttf"),
        FontCandidate::first(r"C:\Windows\Fonts\gulim.ttc"),
    ];

    match script {
        CjkScript::Sc => SC,
        CjkScript::Ja => JA,
        CjkScript::Ko => KO,
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const fn platform_cjk_font_paths(_script: CjkScript) -> &'static [FontCandidate] {
    &[]
}

#[cfg(target_os = "linux")]
const fn platform_bold_font_paths() -> &'static [FontCandidate] {
    const BOLD: &[FontCandidate] = &[
        FontCandidate::first("/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/noto/NotoSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/ubuntu/Ubuntu-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/liberation2/LiberationSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/liberation/LiberationSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/TTF/DejaVuSans-Bold.ttf"),
        FontCandidate::first("/usr/share/fonts/truetype/freefont/FreeSansBold.ttf"),
        FontCandidate::first("/usr/share/fonts/opentype/noto/NotoSansCJKsc-Bold.otf"),
    ];
    BOLD
}

#[cfg(target_os = "macos")]
const fn platform_bold_font_paths() -> &'static [FontCandidate] {
    const BOLD: &[FontCandidate] = &[
        FontCandidate::first("/System/Library/Fonts/Supplemental/Arial Bold.ttf"),
        FontCandidate::first("/Library/Fonts/Arial Bold.ttf"),
        FontCandidate::first("/System/Library/Fonts/Supplemental/Verdana Bold.ttf"),
        FontCandidate::first("/System/Library/Fonts/STHeiti Medium.ttc"),
    ];
    BOLD
}

#[cfg(target_os = "windows")]
const fn platform_bold_font_paths() -> &'static [FontCandidate] {
    const BOLD: &[FontCandidate] = &[
        FontCandidate::first(r"C:\Windows\Fonts\segoeuib.ttf"),
        FontCandidate::first(r"C:\Windows\Fonts\arialbd.ttf"),
        FontCandidate::first(r"C:\Windows\Fonts\msyhbd.ttc"),
    ];
    BOLD
}

#[cfg(target_os = "macos")]
const fn platform_bold_font_paths() -> &'static [FontCandidate] {
    &[
        FontCandidate::first("/System/Library/Fonts/Supplemental/Arial Bold.ttf"),
        FontCandidate::first("/Library/Fonts/Arial Bold.ttf"),
        FontCandidate::first("/System/Library/Fonts/Supplemental/Verdana Bold.ttf"),
        FontCandidate::first("/System/Library/Fonts/STHeiti Medium.ttc"),
    ]
}

#[cfg(target_os = "windows")]
const fn platform_bold_font_paths() -> &'static [FontCandidate] {
    &[
        FontCandidate::first(r"C:\Windows\Fonts\segoeuib.ttf"),
        FontCandidate::first(r"C:\Windows\Fonts\arialbd.ttf"),
        FontCandidate::first(r"C:\Windows\Fonts\msyhbd.ttc"),
    ]
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
const fn platform_bold_font_paths() -> &'static [FontCandidate] {
    &[]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_font(tag: u8) -> Arc<egui::FontData> {
        Arc::new(egui::FontData::from_owned(vec![tag]))
    }

    fn ttc_header(face_count: u32) -> Vec<u8> {
        let mut bytes = b"ttcf\x00\x01\x00\x00".to_vec();
        bytes.extend_from_slice(&face_count.to_be_bytes());
        bytes
    }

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

    #[test]
    fn validates_ttc_face_counts_and_indices() {
        let collection = ttc_header(3);
        assert_eq!(ttc_face_count(&collection), Some(3));
        assert!(face_index_supported(&collection, 0));
        assert!(face_index_supported(&collection, 2));
        assert!(!face_index_supported(&collection, 3));

        assert!(!face_index_supported(&ttc_header(0), 0));
        assert!(!face_index_supported(b"ttcfrest", 0));

        assert!(face_index_supported(b"OTTOrest", 0));
        assert!(!face_index_supported(b"OTTOrest", 1));
    }

    #[test]
    fn orders_and_deduplicates_cjk_fallback_chain() {
        let loaded = LoadedFonts {
            custom_cjk: Some(CUSTOM_CJK_FONT_KEY),
            sc: Some(SC_FONT_KEY),
            ja: Some(JA_FONT_KEY),
            ko: Some(KO_FONT_KEY),
            ..Default::default()
        };
        assert_eq!(
            loaded.ordered_cjk_keys(CjkScript::Sc),
            vec![CUSTOM_CJK_FONT_KEY, SC_FONT_KEY, JA_FONT_KEY, KO_FONT_KEY]
        );
        assert_eq!(
            loaded.ordered_cjk_keys(CjkScript::Ja),
            vec![CUSTOM_CJK_FONT_KEY, JA_FONT_KEY, SC_FONT_KEY, KO_FONT_KEY]
        );
        assert_eq!(
            loaded.ordered_cjk_keys(CjkScript::Ko),
            vec![CUSTOM_CJK_FONT_KEY, KO_FONT_KEY, SC_FONT_KEY, JA_FONT_KEY]
        );

        let shared = LoadedFonts {
            custom_cjk: Some(CUSTOM_CJK_FONT_KEY),
            sc: Some(CUSTOM_CJK_FONT_KEY),
            ja: Some(JA_FONT_KEY),
            ko: Some(JA_FONT_KEY),
            ..Default::default()
        };
        assert_eq!(
            shared.ordered_cjk_keys(CjkScript::Ko),
            vec![CUSTOM_CJK_FONT_KEY, JA_FONT_KEY]
        );
    }

    #[test]
    fn builds_font_definitions_preserving_builtins_and_bold_chain() {
        let loaded = LoadedFonts {
            entries: vec![
                NamedFont {
                    key: SC_FONT_KEY,
                    data: dummy_font(1),
                },
                NamedFont {
                    key: JA_FONT_KEY,
                    data: dummy_font(2),
                },
                NamedFont {
                    key: KO_FONT_KEY,
                    data: dummy_font(3),
                },
                NamedFont {
                    key: BOLD_FONT_KEY,
                    data: dummy_font(4),
                },
            ],
            custom_cjk: None,
            sc: Some(SC_FONT_KEY),
            ja: Some(JA_FONT_KEY),
            ko: Some(KO_FONT_KEY),
            bold: Some(BOLD_FONT_KEY),
        };

        let defaults = egui::FontDefinitions::default();
        let base_prop = defaults
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        let base_mono = defaults
            .families
            .get(&egui::FontFamily::Monospace)
            .cloned()
            .unwrap_or_default();

        let defs_ja = build_font_definitions(&loaded, CjkScript::Ja);
        let prop_ja = &defs_ja.families[&egui::FontFamily::Proportional];
        let mono_ja = &defs_ja.families[&egui::FontFamily::Monospace];
        let bold_ja = &defs_ja.families[&egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY))];

        assert!(prop_ja.starts_with(&base_prop));
        assert_eq!(
            &prop_ja[base_prop.len()..],
            [JA_FONT_KEY, SC_FONT_KEY, KO_FONT_KEY].as_slice()
        );
        assert!(mono_ja.starts_with(&base_mono));
        assert_eq!(
            &mono_ja[base_mono.len()..],
            [JA_FONT_KEY, SC_FONT_KEY, KO_FONT_KEY].as_slice()
        );
        assert_eq!(bold_ja.first().map(String::as_str), Some(BOLD_FONT_KEY));
        assert_eq!(&bold_ja[1..], prop_ja.as_slice());

        let defs_ko = build_font_definitions(&loaded, CjkScript::Ko);
        let prop_ko = &defs_ko.families[&egui::FontFamily::Proportional];
        assert_eq!(
            &prop_ko[base_prop.len()..],
            [KO_FONT_KEY, SC_FONT_KEY, JA_FONT_KEY].as_slice()
        );
    }

    #[test]
    fn omits_bold_family_when_missing_and_deduplicates_shared_bold_key() {
        let without_bold = LoadedFonts {
            entries: vec![NamedFont {
                key: SC_FONT_KEY,
                data: dummy_font(1),
            }],
            sc: Some(SC_FONT_KEY),
            ..Default::default()
        };
        let defs = build_font_definitions(&without_bold, CjkScript::Sc);
        assert!(
            !defs
                .families
                .contains_key(&egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY)))
        );

        let shared_bold = LoadedFonts {
            entries: vec![NamedFont {
                key: CUSTOM_CJK_FONT_KEY,
                data: dummy_font(2),
            }],
            custom_cjk: Some(CUSTOM_CJK_FONT_KEY),
            bold: Some(CUSTOM_CJK_FONT_KEY),
            ..Default::default()
        };
        let defs_shared = build_font_definitions(&shared_bold, CjkScript::Sc);
        let bold_chain =
            &defs_shared.families[&egui::FontFamily::Name(Arc::from(BOLD_FONT_FAMILY))];
        assert_eq!(
            bold_chain
                .iter()
                .filter(|key| key.as_str() == CUSTOM_CJK_FONT_KEY)
                .count(),
            1
        );
    }

    #[test]
    fn detects_whether_loaded_scripts_are_reorderable() {
        assert!(!LoadedFonts::default().has_reorderable_scripts());
        assert!(
            !LoadedFonts {
                sc: Some(SC_FONT_KEY),
                ..Default::default()
            }
            .has_reorderable_scripts()
        );
        assert!(
            !LoadedFonts {
                sc: Some(SC_FONT_KEY),
                ja: Some(SC_FONT_KEY),
                ..Default::default()
            }
            .has_reorderable_scripts()
        );
        assert!(
            LoadedFonts {
                sc: Some(SC_FONT_KEY),
                ko: Some(KO_FONT_KEY),
                ..Default::default()
            }
            .has_reorderable_scripts()
        );
    }
}
