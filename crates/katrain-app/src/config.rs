use serde::{Deserialize, Serialize};
use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const DEFAULT_VISITS: u32 = 500;

/// Commented configuration template generated on first launch.
pub const DEFAULT_CONFIG_TEMPLATE: &str = r#"# Minimal katrain-rs configuration
# Set the following three values to local paths (absolute paths recommended):

katago_path = ""
model_path = ""
config_path = ""

# Default compute budget per analysis (must be greater than 0)
default_visits = 500

# Optional: additional command-line arguments passed to `katago analysis`
extra_args = []
"#;

const fn default_visits() -> u32 {
    DEFAULT_VISITS
}

/// Application's minimal TOML configuration.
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

/// Configuration loading result, distinguishing an existing file from a newly generated template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub config: AppConfig,
    pub path: PathBuf,
    pub created: bool,
}

/// Configuration read, write, and validation errors.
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
                write!(
                    f,
                    "Failed to read or write configuration file ({}): {}",
                    path.display(),
                    source
                )
            }
            Self::Parse { path, source } => {
                write!(
                    f,
                    "Failed to parse configuration file ({}): {}",
                    path.display(),
                    source
                )
            }
            Self::InvalidVisits { path } => {
                write!(
                    f,
                    "Invalid configuration file ({}): default_visits must be greater than 0",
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
    /// Resolve the configuration file path using this priority:
    /// 1. The `KATRAIN_CONFIG` environment variable
    /// 2. Linux/macOS: `$XDG_CONFIG_HOME/katrain-rs/config.toml` or `~/.config/katrain-rs/config.toml`
    ///    Windows: `%APPDATA%\katrain-rs\config.toml`
    /// 3. Fall back to `config.toml` in the current working directory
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

    /// Load configuration from the default path; create parent directories and write the default template if the file is missing.
    pub fn load_or_create() -> Result<LoadedConfig, ConfigError> {
        Self::load_or_create_at(Self::default_config_path())
    }

    /// Load configuration from the specified path; generate the default template if it is missing.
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

    /// Check that all three required engine paths are non-empty (does not check whether files exist or are executable).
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
