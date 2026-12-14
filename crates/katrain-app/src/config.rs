use crate::i18n::LanguageSetting;
use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const DEFAULT_VISITS: u32 = 500;
const MAX_TEMP_ATTEMPTS: usize = 64;
/// Default visit budget for background mainline batch scans (comparable to KaTrain's `fast_visits`).
pub const DEFAULT_BATCH_VISITS: u32 = 80;

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Commented TOML template written on first launch when no config file exists.
pub const DEFAULT_CONFIG_TEMPLATE: &str = r#"# katrain-rs minimal configuration file
# Fill in the three paths below for your machine (absolute paths recommended):

katago_path = ""
model_path = ""
config_path = ""

# UI language: "auto" (detect from environment), "en", "zh-CN", "ja", or "ko"
language = "auto"

# Default max visits per analysis query (must be greater than 0)
default_visits = 500
batch_visits = 80

# Optional extra CLI arguments forwarded to `katago analysis`
extra_args = []
"#;

const fn default_visits() -> u32 {
    DEFAULT_VISITS
}

const fn default_batch_visits() -> u32 {
    DEFAULT_BATCH_VISITS
}

const fn language_setting_code(setting: LanguageSetting) -> &'static str {
    match setting {
        LanguageSetting::Auto => "auto",
        LanguageSetting::En => "en",
        LanguageSetting::ZhCn => "zh-CN",
        LanguageSetting::Ja => "ja",
        LanguageSetting::Ko => "ko",
    }
}

/// Minimal TOML application configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    pub katago_path: PathBuf,
    pub model_path: PathBuf,
    pub config_path: PathBuf,
    #[serde(default)]
    pub(crate) language: LanguageSetting,
    #[serde(default = "default_visits")]
    pub default_visits: u32,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default = "default_batch_visits")]
    pub batch_visits: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            katago_path: PathBuf::new(),
            model_path: PathBuf::new(),
            config_path: PathBuf::new(),
            language: LanguageSetting::default(),
            default_visits: DEFAULT_VISITS,
            extra_args: Vec::new(),
            batch_visits: DEFAULT_BATCH_VISITS,
        }
    }
}

/// Result of loading configuration, distinguishing existing files from a freshly created template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub path: PathBuf,
    pub created: bool,
}

/// Configuration load, validation, and persistence errors.
#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    Serialize {
        path: PathBuf,
        source: toml::ser::Error,
    },
    InvalidVisits {
        path: PathBuf,
    },
    LanguageUpdateVerification {
        path: PathBuf,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(
                    f,
                    "failed to read/write config ({}): {source}",
                    path.display()
                )
            }
            Self::Parse { path, source } => {
                write!(f, "failed to parse config ({}): {source}", path.display())
            }
            Self::Serialize { path, source } => {
                write!(
                    f,
                    "failed to serialize config ({}): {source}",
                    path.display()
                )
            }
            Self::InvalidVisits { path } => {
                write!(
                    f,
                    "invalid config parameter ({}): default_visits must be greater than 0",
                    path.display()
                )
            }
            Self::LanguageUpdateVerification { path } => {
                write!(
                    f,
                    "failed to verify updated language field before writing ({})",
                    path.display()
                )
            }
        }
    }
}

impl Error for ConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            Self::Serialize { source, .. } => Some(source),
            Self::InvalidVisits { .. } | Self::LanguageUpdateVerification { .. } => None,
        }
    }
}

impl AppConfig {
    /// Resolves the default configuration file path:
    /// 1. `KATRAIN_CONFIG` environment variable
    /// 2. Linux/macOS: `$XDG_CONFIG_HOME/katrain-rs/config.toml` or `~/.config/katrain-rs/config.toml`
    ///    Windows: `%APPDATA%\katrain-rs\config.toml`
    /// 3. Fallback to `config.toml` in the current working directory
    pub fn default_config_path() -> PathBuf {
        if let Some(custom) = std::env::var_os("KATRAIN_CONFIG").filter(|v| !v.is_empty()) {
            return PathBuf::from(custom);
        }

        #[cfg(target_os = "windows")]
        if let Some(base) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(base).join("katrain-rs").join("config.toml");
        }

        #[cfg(not(target_os = "windows"))]
        {
            if let Some(base) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
                return PathBuf::from(base).join("katrain-rs").join("config.toml");
            }
            if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                return PathBuf::from(home)
                    .join(".config")
                    .join("katrain-rs")
                    .join("config.toml");
            }
        }

        PathBuf::from("config.toml")
    }

    /// Loads configuration from the default path, writing the default template if absent.
    pub fn load_or_create() -> Result<LoadedConfig, ConfigError> {
        Self::load_or_create_at(Self::default_config_path())
    }

    /// Loads configuration from `path`, creating parent directories and the default template if absent.
    pub fn load_or_create_at(path: impl Into<PathBuf>) -> Result<LoadedConfig, ConfigError> {
        let path = path.into();
        match fs::read_to_string(&path) {
            Ok(content) => {
                let config = Self::parse(&content, &path)?;
                Ok(LoadedConfig {
                    config,
                    path,
                    created: false,
                })
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => match write_template(&path) {
                Ok(()) => Ok(LoadedConfig {
                    config: Self::default(),
                    path,
                    created: true,
                }),
                Err(write_err) if write_err.kind() == io::ErrorKind::AlreadyExists => {
                    let content = fs::read_to_string(&path).map_err(|source| ConfigError::Io {
                        path: path.clone(),
                        source,
                    })?;
                    let config = Self::parse(&content, &path)?;
                    Ok(LoadedConfig {
                        config,
                        path,
                        created: false,
                    })
                }
                Err(source) => Err(ConfigError::Io { path, source }),
            },
            Err(source) => Err(ConfigError::Io { path, source }),
        }
    }

    /// Returns whether all three required engine paths are non-empty (without probing executables).
    pub fn has_engine_paths(&self) -> bool {
        !self.katago_path.as_os_str().is_empty()
            && !self.model_path.as_os_str().is_empty()
            && !self.config_path.as_os_str().is_empty()
    }

    /// Updates only the `language` setting at `path` using an atomic same-directory rename.
    ///
    /// Preserves existing comments, inline notes, and line endings when the file exists, and
    /// validates the rewritten TOML before replacing `path`.
    pub(crate) fn save_language_at(
        &self,
        path: &Path,
        setting: LanguageSetting,
    ) -> Result<(), ConfigError> {
        let updated = self.build_updated_config_text(path, setting)?;
        let parsed = Self::parse(&updated, path)?;
        if parsed.language != setting {
            return Err(ConfigError::LanguageUpdateVerification {
                path: path.to_path_buf(),
            });
        }
        write_file_atomically(path, updated.as_bytes()).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    fn build_updated_config_text(
        &self,
        path: &Path,
        setting: LanguageSetting,
    ) -> Result<String, ConfigError> {
        match fs::read_to_string(path) {
            Ok(existing) => Ok(upsert_language_line(&existing, setting)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let matches_default_body = self.katago_path.as_os_str().is_empty()
                    && self.model_path.as_os_str().is_empty()
                    && self.config_path.as_os_str().is_empty()
                    && self.default_visits == DEFAULT_VISITS
                    && self.extra_args.is_empty();
                if matches_default_body {
                    Ok(upsert_language_line(DEFAULT_CONFIG_TEMPLATE, setting))
                } else {
                    let mut updated = self.clone();
                    updated.language = setting;
                    toml::to_string_pretty(&updated).map_err(|source| ConfigError::Serialize {
                        path: path.to_path_buf(),
                        source,
                    })
                }
            }
            Err(source) => Err(ConfigError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    fn parse(content: &str, path: &Path) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        if config.default_visits == 0 || config.batch_visits == 0 {
            return Err(ConfigError::InvalidVisits {
                path: path.to_path_buf(),
            });
        }
        Ok(config)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MultilineQuote {
    None,
    Basic,
    Literal,
}

fn upsert_language_line(content: &str, setting: LanguageSetting) -> String {
    let code = language_setting_code(setting);
    let default_eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::with_capacity(content.len() + 24);
    let mut ml_state = MultilineQuote::None;
    let mut replaced = false;
    let mut pending_language: Option<String> = None;

    for segment in content.split_inclusive('\n') {
        let (body, line_eol) = strip_line_ending(segment);

        if pending_language.is_some() {
            let comment_idx = scan_toml_line(body, &mut ml_state);
            if ml_state == MultilineQuote::None
                && let Some(indent) = pending_language.take()
            {
                let comment = trailing_comment_slice(body, comment_idx);
                write_language_line(&mut out, &indent, code, comment, line_eol);
                replaced = true;
            }
            continue;
        }

        if !replaced && ml_state == MultilineQuote::None {
            let trimmed = body.trim_start_matches([' ', '\t']);
            if let Some(rhs) = strip_language_assignment(trimmed) {
                let indent = body.strip_suffix(trimmed).unwrap_or("");
                let comment_idx = scan_toml_line(rhs, &mut ml_state);
                if ml_state == MultilineQuote::None {
                    let comment = trailing_comment_slice(rhs, comment_idx);
                    write_language_line(&mut out, indent, code, comment, line_eol);
                    replaced = true;
                } else {
                    pending_language = Some(indent.to_owned());
                }
                continue;
            }
            if trimmed.starts_with('[') {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push_str(default_eol);
                }
                write_language_line(&mut out, "", code, "", default_eol);
                replaced = true;
            }
        }

        scan_toml_line(body, &mut ml_state);
        out.push_str(segment);
    }

    if pending_language.is_some() {
        // Leave unterminated multi-line TOML untouched so `AppConfig::parse` reports the original error.
        return content.to_owned();
    }

    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(default_eol);
        }
        write_language_line(&mut out, "", code, "", default_eol);
    }

    out
}

fn write_language_line(out: &mut String, indent: &str, code: &str, comment: &str, eol: &str) {
    out.push_str(indent);
    out.push_str("language = \"");
    out.push_str(code);
    out.push('"');
    out.push_str(comment);
    out.push_str(eol);
}

fn strip_line_ending(segment: &str) -> (&str, &str) {
    if let Some(body) = segment.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = segment.strip_suffix('\n') {
        (body, "\n")
    } else {
        (segment, "")
    }
}

fn strip_language_assignment(trimmed: &str) -> Option<&str> {
    let rest = trimmed
        .strip_prefix("language")
        .or_else(|| trimmed.strip_prefix("\"language\""))
        .or_else(|| trimmed.strip_prefix("'language'"))?;
    rest.trim_start_matches([' ', '\t']).strip_prefix('=')
}

/// Advances multi-line TOML string state across a single line (without trailing EOL)
/// and returns the byte offset of the trailing `#` comment if one begins outside quotes.
fn scan_toml_line(line: &str, state: &mut MultilineQuote) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match *state {
            MultilineQuote::None => match bytes[i] {
                b'#' => return Some(i),
                b'"' if bytes.get(i..i + 3) == Some(b"\"\"\"") => {
                    *state = MultilineQuote::Basic;
                    i += 3;
                }
                b'\'' if bytes.get(i..i + 3) == Some(b"'''") => {
                    *state = MultilineQuote::Literal;
                    i += 3;
                }
                b'"' => {
                    i += 1;
                    while i < bytes.len() {
                        match bytes[i] {
                            b'\\' => i = i.saturating_add(2),
                            b'"' => {
                                i += 1;
                                break;
                            }
                            _ => i += 1,
                        }
                    }
                }
                b'\'' => {
                    i += 1;
                    while i < bytes.len() {
                        let byte = bytes[i];
                        i += 1;
                        if byte == b'\'' {
                            break;
                        }
                    }
                }
                _ => i += 1,
            },
            MultilineQuote::Basic => match bytes[i] {
                b'\\' => i = i.saturating_add(2),
                b'"' => {
                    let run = bytes[i..].iter().take_while(|&&b| b == b'"').count();
                    i += run;
                    if run >= 3 {
                        *state = MultilineQuote::None;
                    }
                }
                _ => i += 1,
            },
            MultilineQuote::Literal => {
                if bytes[i] == b'\'' {
                    let run = bytes[i..].iter().take_while(|&&b| b == b'\'').count();
                    i += run;
                    if run >= 3 {
                        *state = MultilineQuote::None;
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
    None
}

fn trailing_comment_slice(line: &str, hash_idx: Option<usize>) -> &str {
    let Some(idx) = hash_idx else {
        return "";
    };
    let prefix = line.as_bytes().get(..idx).unwrap_or_default();
    let start = prefix
        .iter()
        .rposition(|&b| b != b' ' && b != b'\t')
        .map_or(0, |pos| pos + 1);
    line.get(start..).unwrap_or("")
}

fn write_template(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(DEFAULT_CONFIG_TEMPLATE.as_bytes())
}

fn resolve_write_target(path: &Path) -> PathBuf {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

fn write_file_atomically(path: &Path, content: &[u8]) -> io::Result<()> {
    let target = resolve_write_target(path);
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let existing_perms = fs::metadata(&target).ok().map(|meta| meta.permissions());
    let (tmp_path, mut file) = create_temp_file(&target, parent)?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(content)?;
        file.sync_all()?;
        if let Some(perms) = existing_perms
            && !perms.readonly()
        {
            let _ = file.set_permissions(perms);
        }
        Ok(())
    })();
    drop(file);

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, &target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

fn create_temp_file(target: &Path, parent: &Path) -> io::Result<(PathBuf, File)> {
    let stem = target
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("config.toml");
    let pid = std::process::id();

    for _ in 0..MAX_TEMP_ATTEMPTS {
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary config file",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_config_path(name: &str) -> (PathBuf, PathBuf) {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "katrain_rs_config_test_{}_{}_{}",
            std::process::id(),
            seq,
            name
        ));
        let file = dir.join("nested").join("config.toml");
        (dir, file)
    }

    #[test]
    fn default_template_matches_default_config() {
        let parsed = AppConfig::parse(DEFAULT_CONFIG_TEMPLATE, Path::new("template.toml")).unwrap();
        assert_eq!(parsed, AppConfig::default());
        assert_eq!(parsed.language, LanguageSetting::Auto);
        assert!(!parsed.has_engine_paths());
    }

    #[test]
    fn creates_default_template_when_missing_then_loads() {
        let (dir, path) = temp_config_path("create_and_reload");

        let first = AppConfig::load_or_create_at(&path).unwrap();
        assert!(first.created);
        assert_eq!(first.path, path);
        assert_eq!(first.config, AppConfig::default());
        assert!(path.is_file());

        let second = AppConfig::load_or_create_at(&path).unwrap();
        assert!(!second.created);
        assert_eq!(second.config, AppConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_minimal_config_with_optional_defaults() {
        let raw = r#"
            katago_path = "/usr/local/bin/katago"
            model_path = "/models/kata.bin.gz"
            config_path = "/models/analysis.cfg"
        "#;
        let cfg = AppConfig::parse(raw, Path::new("config.toml")).unwrap();
        assert!(cfg.has_engine_paths());
        assert_eq!(cfg.language, LanguageSetting::Auto);
        assert_eq!(cfg.default_visits, DEFAULT_VISITS);
        assert_eq!(cfg.batch_visits, DEFAULT_BATCH_VISITS);
        assert!(cfg.extra_args.is_empty());
    }

    #[test]
    fn parses_extra_args_and_explicit_language() {
        let raw = r#"
            katago_path = "/usr/local/bin/katago"
            model_path = "/models/kata.bin.gz"
            config_path = "/models/analysis.cfg"
            language = "ja"
            default_visits = 200
            batch_visits = 60
            extra_args = ["-override-config", "numAnalysisThreads=2"]
        "#;
        let cfg = AppConfig::parse(raw, Path::new("config.toml")).unwrap();
        assert_eq!(cfg.language, LanguageSetting::Ja);
        assert_eq!(cfg.default_visits, 200);
        assert_eq!(cfg.batch_visits, 60);
        assert_eq!(
            cfg.extra_args,
            vec!["-override-config", "numAnalysisThreads=2"]
        );
    }

    #[test]
    fn rejects_zero_visits() {
        let raw = r#"
            katago_path = ""
            model_path = ""
            config_path = ""
            default_visits = 0
        "#;
        let err = AppConfig::parse(raw, Path::new("config.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidVisits { .. }));
    }

    #[test]
    fn rejects_zero_batch_visits() {
        let raw = r#"
            katago_path = ""
            model_path = ""
            config_path = ""
            batch_visits = 0
        "#;
        let err = AppConfig::parse(raw, Path::new("config.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidVisits { .. }));
    }

    #[test]
    fn rejects_unknown_fields() {
        let raw = r#"
            katago_bin = "/usr/local/bin/katago"
            katago_path = ""
            model_path = ""
            config_path = ""
        "#;
        let err = AppConfig::parse(raw, Path::new("config.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
    }

    #[test]
    fn rejects_invalid_language_value() {
        let raw = r#"
            katago_path = ""
            model_path = ""
            config_path = ""
            language = "fr"
        "#;
        let err = AppConfig::parse(raw, Path::new("config.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
    }

    #[test]
    fn save_language_preserves_comments_inline_note_and_crlf() {
        let (dir, path) = temp_config_path("preserve_comments");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let initial = concat!(
            "# top comment\r\n",
            "katago_path = \"/usr/local/bin/katago\"\r\n",
            "model_path = \"/models/kata.bin.gz\"\r\n",
            "config_path = \"/models/analysis.cfg\"\r\n",
            "  language = 'auto'  # keep note\r\n",
            "default_visits = 800\r\n",
        );
        fs::write(&path, initial).unwrap();

        let loaded = AppConfig::load_or_create_at(&path).unwrap();
        loaded
            .config
            .save_language_at(&path, LanguageSetting::Ja)
            .unwrap();

        let saved = fs::read_to_string(&path).unwrap();
        assert_eq!(
            saved,
            concat!(
                "# top comment\r\n",
                "katago_path = \"/usr/local/bin/katago\"\r\n",
                "model_path = \"/models/kata.bin.gz\"\r\n",
                "config_path = \"/models/analysis.cfg\"\r\n",
                "  language = \"ja\"  # keep note\r\n",
                "default_visits = 800\r\n",
            )
        );
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(entries.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_language_appends_when_missing_and_ignores_commented_or_multiline_lines() {
        let (dir, path) = temp_config_path("append_language");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let initial = concat!(
            "# language = \"en\"\n",
            "katago_path = \"/bin/katago\"\n",
            "model_path = \"/m.bin.gz\"\n",
            "config_path = \"/a.cfg\"\n",
            "extra_args = [\"\"\"\n",
            "language = \"en\"\n",
            "\"\"\"]",
        );
        fs::write(&path, initial).unwrap();

        let loaded = AppConfig::load_or_create_at(&path).unwrap();
        loaded
            .config
            .save_language_at(&path, LanguageSetting::Ko)
            .unwrap();

        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with("# language = \"en\"\n"));
        assert!(saved.ends_with("language = \"ko\"\n"));
        let reloaded = AppConfig::load_or_create_at(&path).unwrap();
        assert_eq!(reloaded.config.language, LanguageSetting::Ko);
        assert_eq!(reloaded.config.extra_args, vec!["language = \"en\"\n"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_language_replaces_multiline_language_value() {
        let (dir, path) = temp_config_path("multiline_value");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let initial = concat!(
            "katago_path = \"\"\n",
            "model_path = \"\"\n",
            "config_path = \"\"\n",
            "language = \"\"\"\n",
            "auto\n",
            "\"\"\" # tail\n",
        );
        fs::write(&path, initial).unwrap();

        AppConfig::default()
            .save_language_at(&path, LanguageSetting::ZhCn)
            .unwrap();

        let saved = fs::read_to_string(&path).unwrap();
        assert_eq!(
            saved,
            concat!(
                "katago_path = \"\"\n",
                "model_path = \"\"\n",
                "config_path = \"\"\n",
                "language = \"zh-CN\" # tail\n",
            )
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_language_recreates_missing_file() {
        let (dir, default_path) = temp_config_path("recreate_default");
        AppConfig::default()
            .save_language_at(&default_path, LanguageSetting::ZhCn)
            .unwrap();
        let text = fs::read_to_string(&default_path).unwrap();
        assert!(text.contains("# katrain-rs minimal configuration file"));
        assert_eq!(
            AppConfig::load_or_create_at(&default_path)
                .unwrap()
                .config
                .language,
            LanguageSetting::ZhCn
        );

        let custom_path = dir.join("custom.toml");
        let custom = AppConfig {
            katago_path: PathBuf::from("/bin/katago"),
            model_path: PathBuf::from("/m.bin.gz"),
            config_path: PathBuf::from("/a.cfg"),
            default_visits: 1000,
            ..AppConfig::default()
        };
        custom
            .save_language_at(&custom_path, LanguageSetting::En)
            .unwrap();
        let reloaded = AppConfig::load_or_create_at(&custom_path).unwrap();
        assert_eq!(reloaded.config.katago_path, PathBuf::from("/bin/katago"));
        assert_eq!(reloaded.config.default_visits, 1000);
        assert_eq!(reloaded.config.language, LanguageSetting::En);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_language_refuses_to_overwrite_invalid_toml() {
        let (dir, path) = temp_config_path("invalid_toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = "katago_path = [unclosed\n";
        fs::write(&path, broken).unwrap();

        let err = AppConfig::default()
            .save_language_at(&path, LanguageSetting::En)
            .unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);

        let _ = fs::remove_dir_all(&dir);
    }
}
