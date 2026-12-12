use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const DEFAULT_VISITS: u32 = 500;

/// 首次启动自动生成的带注释配置模板。
pub const DEFAULT_CONFIG_TEMPLATE: &str = r#"# katrain-rs 最小配置文件
# 请按本机实际路径填写以下三项（建议使用绝对路径）：

katago_path = ""
model_path = ""
config_path = ""

# 单次分析默认计算量（必须大于 0）
default_visits = 500

# 可选：透传给 `katago analysis` 的额外命令行参数
extra_args = []
"#;

const fn default_visits() -> u32 {
    DEFAULT_VISITS
}

/// 应用最小 TOML 配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    pub katago_path: PathBuf,
    pub model_path: PathBuf,
    pub config_path: PathBuf,
    #[serde(default = "default_visits")]
    pub default_visits: u32,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            katago_path: PathBuf::new(),
            model_path: PathBuf::new(),
            config_path: PathBuf::new(),
            default_visits: DEFAULT_VISITS,
            extra_args: Vec::new(),
        }
    }
}

/// 配置加载结果，区分“读取已有文件”与“首次生成模板”。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub path: PathBuf,
    pub created: bool,
}

/// 配置读写与校验错误。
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
    InvalidVisits {
        path: PathBuf,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "读写配置文件失败（{}）：{}", path.display(), source)
            }
            Self::Parse { path, source } => {
                write!(f, "解析配置文件失败（{}）：{}", path.display(), source)
            }
            Self::InvalidVisits { path } => {
                write!(
                    f,
                    "配置文件参数无效（{}）：default_visits 必须大于 0",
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
            Self::InvalidVisits { .. } => None,
        }
    }
}

impl AppConfig {
    /// 按默认优先级解析配置文件路径：
    /// 1. 环境变量 `KATRAIN_CONFIG`
    /// 2. Linux/macOS: `$XDG_CONFIG_HOME/katrain-rs/config.toml` 或 `~/.config/katrain-rs/config.toml`
    ///    Windows: `%APPDATA%\katrain-rs\config.toml`
    /// 3. 回退到当前工作目录下的 `config.toml`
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

    /// 从默认路径加载配置；若文件不存在则自动创建父目录并写入默认模板。
    pub fn load_or_create() -> Result<LoadedConfig, ConfigError> {
        Self::load_or_create_at(Self::default_config_path())
    }

    /// 从指定路径加载配置；缺失时自动生成默认模板。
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

    /// 检查三个必需引擎路径是否均已填写非空值（不校验磁盘文件是否可执行）。
    pub fn has_engine_paths(&self) -> bool {
        !self.katago_path.as_os_str().is_empty()
            && !self.model_path.as_os_str().is_empty()
            && !self.config_path.as_os_str().is_empty()
    }

    fn parse(content: &str, path: &Path) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(content).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        if config.default_visits == 0 {
            return Err(ConfigError::InvalidVisits {
                path: path.to_path_buf(),
            });
        }
        Ok(config)
    }
}

fn write_template(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(DEFAULT_CONFIG_TEMPLATE.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_config_path(name: &str) -> (PathBuf, PathBuf) {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "katrain_rs_test_{}_{}_{}",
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
        assert_eq!(cfg.default_visits, DEFAULT_VISITS);
        assert!(cfg.extra_args.is_empty());
    }

    #[test]
    fn parses_extra_args() {
        let raw = r#"
            katago_path = "/usr/local/bin/katago"
            model_path = "/models/kata.bin.gz"
            config_path = "/models/analysis.cfg"
            default_visits = 200
            extra_args = ["-override-config", "numAnalysisThreads=2"]
        "#;
        let cfg = AppConfig::parse(raw, Path::new("config.toml")).unwrap();
        assert_eq!(cfg.default_visits, 200);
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
}
