use std::{collections::HashMap, env, net::SocketAddr, path::Path, str::FromStr, time::Duration};

use http::HeaderValue;
use url::Url;

use crate::auth::{DevelopmentAuthConfig, LocalAccountConfig};

#[derive(Clone)]
pub struct AppConfig {
    pub environment: AppEnvironment,
    pub log_level: LogLevel,
    pub bind_addr: SocketAddr,
    pub request_timeout: Duration,
    pub orthanc_readiness_timeout: Duration,
    pub allowed_cors_origins: Vec<HeaderValue>,
    pub max_page_size: usize,
    pub max_page_offset: usize,
    pub max_upstream_response_bytes: usize,
    pub orthanc: Option<OrthancConfig>,
    pub development_auth: Option<DevelopmentAuthConfig>,
    pub local_account: Option<LocalAccountConfig>,
}

impl std::fmt::Debug for AppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppConfig")
            .field("environment", &self.environment)
            .field("log_level", &self.log_level)
            .field("bind_addr", &self.bind_addr)
            .field("request_timeout", &self.request_timeout)
            .field("orthanc_readiness_timeout", &self.orthanc_readiness_timeout)
            .field("allowed_cors_origins", &self.allowed_cors_origins)
            .field("max_page_size", &self.max_page_size)
            .field("max_page_offset", &self.max_page_offset)
            .field(
                "max_upstream_response_bytes",
                &self.max_upstream_response_bytes,
            )
            .field("orthanc", &self.orthanc)
            .field("development_auth", &self.development_auth)
            .field("local_account", &self.local_account)
            .finish()
    }
}

#[derive(Clone)]
pub struct OrthancConfig {
    // These settings stay in application state for the future PACS client.
    #[allow(dead_code)]
    pub dicomweb_base_url: Url,
    #[allow(dead_code)]
    pub username: String,
    #[allow(dead_code)]
    pub password: String,
}

impl std::fmt::Debug for OrthancConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrthancConfig")
            .field("dicomweb_base_url", &"[REDACTED]")
            .field("username", &"[REDACTED]")
            .field("password", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppEnvironment {
    Development,
    Test,
    Production,
}

impl AppEnvironment {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Test => "test",
            Self::Production => "production",
        }
    }
}

impl FromStr for AppEnvironment {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "development" => Ok(Self::Development),
            "test" => Ok(Self::Test),
            "production" => Ok(Self::Production),
            _ => Err(()),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl FromStr for LogLevel {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "trace" => Ok(Self::Trace),
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            _ => Err(()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid configuration for {0}")]
    Invalid(&'static str),
    #[error("could not read local .env file")]
    DotenvRead,
    #[error("local .env file contains invalid syntax")]
    DotenvSyntax,
}

impl AppConfig {
    /// Load optional local `.env` values, then overlay process environment values.
    pub fn from_env() -> Result<Self, ConfigError> {
        let dotenv = read_dotenv(Path::new(".env"))?;
        let process = env::vars().collect();
        Self::from_sources(&process, &dotenv)
    }

    fn from_sources(
        process: &HashMap<String, String>,
        dotenv: &HashMap<String, String>,
    ) -> Result<Self, ConfigError> {
        let mut values = dotenv.clone();
        values.extend(process.clone());
        Self::from_map(&values)
    }

    pub(crate) fn from_map(vars: &HashMap<String, String>) -> Result<Self, ConfigError> {
        let environment = parse_or_default(vars, "APP_ENV", AppEnvironment::Development)?;
        let log_level = parse_or_default(vars, "LOG_LEVEL", LogLevel::Info)?;
        let bind_addr: SocketAddr = parse_or_default(
            vars,
            "API_BIND_ADDR",
            "127.0.0.1:8080"
                .parse()
                .expect("static default socket address is valid"),
        )?;
        let request_timeout_secs = parse_or_default(vars, "REQUEST_TIMEOUT_SECS", 30_u64)?;
        if !(1..=300).contains(&request_timeout_secs) {
            return Err(ConfigError::Invalid("REQUEST_TIMEOUT_SECS"));
        }
        let orthanc_readiness_timeout_secs =
            parse_or_default(vars, "ORTHANC_READINESS_TIMEOUT_SECS", 2_u64)?;
        if !(1..=30).contains(&orthanc_readiness_timeout_secs) {
            return Err(ConfigError::Invalid("ORTHANC_READINESS_TIMEOUT_SECS"));
        }

        let max_page_size = parse_or_default(vars, "MAX_PAGE_SIZE", 100_usize)?;
        if !(1..=1000).contains(&max_page_size) {
            return Err(ConfigError::Invalid("MAX_PAGE_SIZE"));
        }

        let max_page_offset = parse_or_default(vars, "MAX_PAGE_OFFSET", 1_000_000_usize)?;
        if !(1..=1_000_000).contains(&max_page_offset) {
            return Err(ConfigError::Invalid("MAX_PAGE_OFFSET"));
        }

        let max_upstream_response_bytes =
            parse_or_default(vars, "MAX_UPSTREAM_RESPONSE_BYTES", 4 * 1024 * 1024_usize)?;
        if !(1024..=64 * 1024 * 1024).contains(&max_upstream_response_bytes) {
            return Err(ConfigError::Invalid("MAX_UPSTREAM_RESPONSE_BYTES"));
        }

        let allowed_cors_origins = vars
            .get("ALLOWED_CORS_ORIGINS")
            .map(|value| parse_origins(value))
            .transpose()?
            .unwrap_or_default();

        let development_auth = if environment == AppEnvironment::Development {
            let dev_auth_token = vars
                .get("PACS_DEV_AUTH_TOKEN")
                .filter(|value| !value.is_empty());
            let dev_auth_subject = vars
                .get("PACS_DEV_AUTH_SUBJECT")
                .map(|value| value.trim())
                .filter(|value| !value.is_empty());
            let dev_auth_allow_all_studies =
                parse_or_default(vars, "PACS_DEV_AUTH_ALLOW_ALL_STUDIES", false)?;
            match (dev_auth_token, dev_auth_subject, dev_auth_allow_all_studies) {
                (None, None, false) => None,
                (Some(token), Some(subject), true)
                    if bind_addr.ip().is_loopback()
                        && token.len() >= 32
                        && subject.len() <= 128 =>
                {
                    Some(DevelopmentAuthConfig {
                        token: token.to_owned(),
                        subject: subject.to_owned(),
                    })
                }
                _ => return Err(ConfigError::Invalid("PACS_DEV_AUTH_*")),
            }
        } else {
            None
        };

        let local_username = vars
            .get("PACS_LOCAL_USERNAME")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty());
        let local_password = vars
            .get("PACS_LOCAL_PASSWORD")
            .filter(|value| !value.is_empty());
        let local_account = match (local_username, local_password) {
            (None, None) => None,
            (Some(username), Some(password))
                if username.len() <= 128 && (12..=1024).contains(&password.len()) =>
            {
                Some(LocalAccountConfig {
                    username: username.to_owned(),
                    password: password.to_owned(),
                })
            }
            _ => {
                return Err(ConfigError::Invalid(
                    "PACS_LOCAL_USERNAME/PACS_LOCAL_PASSWORD",
                ));
            }
        };

        let allow_http_orthanc_in_production =
            parse_or_default(vars, "ORTHANC_ALLOW_HTTP_IN_PRODUCTION", false)?;
        let orthanc = orthanc_config(vars, environment, allow_http_orthanc_in_production);

        Ok(Self {
            environment,
            log_level,
            bind_addr,
            request_timeout: Duration::from_secs(request_timeout_secs),
            orthanc_readiness_timeout: Duration::from_secs(orthanc_readiness_timeout_secs),
            allowed_cors_origins,
            max_page_size,
            max_page_offset,
            max_upstream_response_bytes,
            orthanc,
            development_auth,
            local_account,
        })
    }
}

fn orthanc_config(
    vars: &HashMap<String, String>,
    environment: AppEnvironment,
    allow_http_in_production: bool,
) -> Option<OrthancConfig> {
    let dicomweb_base_url = vars.get("ORTHANC_DICOMWEB_BASE_URL")?.parse::<Url>().ok()?;
    if !matches!(dicomweb_base_url.scheme(), "http" | "https")
        || dicomweb_base_url.host().is_none()
        || !dicomweb_base_url.username().is_empty()
        || dicomweb_base_url.password().is_some()
        || dicomweb_base_url.query().is_some()
        || dicomweb_base_url.fragment().is_some()
        || (environment == AppEnvironment::Production
            && dicomweb_base_url.scheme() != "https"
            && !allow_http_in_production)
    {
        return None;
    }
    let username = vars.get("ORTHANC_USERNAME")?.trim();
    let password = vars.get("ORTHANC_PASSWORD")?.trim();
    if username.is_empty() || password.is_empty() {
        return None;
    }
    Some(OrthancConfig {
        dicomweb_base_url,
        username: username.to_owned(),
        password: password.to_owned(),
    })
}

fn read_dotenv(path: &Path) -> Result<HashMap<String, String>, ConfigError> {
    match dotenvy::from_path_iter(path) {
        Ok(entries) => entries
            .map(|entry| entry.map_err(|_| ConfigError::DotenvSyntax))
            .collect(),
        Err(dotenvy::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(HashMap::new())
        }
        Err(dotenvy::Error::Io(_)) => Err(ConfigError::DotenvRead),
        Err(_) => Err(ConfigError::DotenvSyntax),
    }
}

fn parse_or_default<T>(
    vars: &HashMap<String, String>,
    name: &'static str,
    default: T,
) -> Result<T, ConfigError>
where
    T: FromStr,
{
    vars.get(name)
        .map(|value| value.parse().map_err(|_| ConfigError::Invalid(name)))
        .unwrap_or(Ok(default))
}

fn parse_origins(value: &str) -> Result<Vec<HeaderValue>, ConfigError> {
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    value
        .split(',')
        .map(|origin| {
            let origin = origin.trim();
            let parsed =
                Url::parse(origin).map_err(|_| ConfigError::Invalid("ALLOWED_CORS_ORIGINS"))?;
            if !matches!(parsed.scheme(), "http" | "https")
                || parsed.host().is_none()
                || parsed.path() != "/"
                || parsed.query().is_some()
                || parsed.fragment().is_some()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err(ConfigError::Invalid("ALLOWED_CORS_ORIGINS"));
            }
            HeaderValue::from_str(origin).map_err(|_| ConfigError::Invalid("ALLOWED_CORS_ORIGINS"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn valid_process_env() -> HashMap<String, String> {
        HashMap::from([
            (
                "ORTHANC_DICOMWEB_BASE_URL".into(),
                "http://orthanc.internal/dicom-web".into(),
            ),
            ("ORTHANC_USERNAME".into(), "placeholder-user".into()),
            ("ORTHANC_PASSWORD".into(), "placeholder-secret".into()),
        ])
    }

    #[test]
    fn loads_configuration_from_process_environment_values() {
        let mut process = valid_process_env();
        process.insert("API_BIND_ADDR".into(), "0.0.0.0:9090".into());
        process.insert("LOG_LEVEL".into(), "debug".into());
        let config = AppConfig::from_sources(&process, &HashMap::new()).unwrap();
        assert_eq!(config.bind_addr.to_string(), "0.0.0.0:9090");
        assert_eq!(config.log_level, LogLevel::Debug);
    }

    #[test]
    fn loads_values_from_a_local_dotenv_file() {
        let path =
            std::env::temp_dir().join(format!("service-config-{}.env", uuid::Uuid::new_v4()));
        fs::write(
            &path,
            "ORTHANC_DICOMWEB_BASE_URL=http://orthanc.internal/dicom-web\nORTHANC_USERNAME=placeholder-user\nORTHANC_PASSWORD=placeholder-secret\nAPI_BIND_ADDR=127.0.0.1:8181\n",
        )
        .unwrap();
        let dotenv = read_dotenv(&path).unwrap();
        let config = AppConfig::from_sources(&HashMap::new(), &dotenv).unwrap();
        assert_eq!(config.bind_addr.to_string(), "127.0.0.1:8181");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn process_environment_takes_precedence_over_dotenv() {
        let dotenv = HashMap::from([
            (
                "ORTHANC_DICOMWEB_BASE_URL".into(),
                "http://orthanc.internal/dicom-web".into(),
            ),
            ("ORTHANC_USERNAME".into(), "dotenv-user".into()),
            ("ORTHANC_PASSWORD".into(), "dotenv-password".into()),
            ("API_BIND_ADDR".into(), "127.0.0.1:8181".into()),
        ]);
        let process = HashMap::from([
            ("ORTHANC_USERNAME".into(), "process-user".into()),
            ("ORTHANC_PASSWORD".into(), "process-password".into()),
            ("API_BIND_ADDR".into(), "127.0.0.1:9191".into()),
        ]);
        let config = AppConfig::from_sources(&process, &dotenv).unwrap();
        assert_eq!(config.bind_addr.to_string(), "127.0.0.1:9191");
        let orthanc = config.orthanc.unwrap();
        assert_eq!(orthanc.username, "process-user");
        assert_eq!(orthanc.password, "process-password");
    }

    #[test]
    fn defaults_are_explicit_and_validated() {
        let config = AppConfig::from_sources(&valid_process_env(), &HashMap::new()).unwrap();
        assert_eq!(config.environment, AppEnvironment::Development);
        assert_eq!(config.log_level, LogLevel::Info);
        assert_eq!(config.bind_addr.to_string(), "127.0.0.1:8080");
        assert_eq!(config.request_timeout, Duration::from_secs(30));
        assert_eq!(config.orthanc_readiness_timeout, Duration::from_secs(2));
        assert_eq!(config.max_page_size, 100);
        assert_eq!(config.max_page_offset, 1_000_000);
        assert_eq!(config.max_upstream_response_bytes, 4 * 1024 * 1024);
        assert!(config.allowed_cors_origins.is_empty());
        assert!(config.development_auth.is_none());
    }

    #[test]
    fn development_static_auth_requires_explicit_local_only_configuration() {
        let mut vars = valid_process_env();
        vars.insert("PACS_DEV_AUTH_TOKEN".into(), "x".repeat(48));
        vars.insert(
            "PACS_DEV_AUTH_SUBJECT".into(),
            "local-preview-developer".into(),
        );
        vars.insert("PACS_DEV_AUTH_ALLOW_ALL_STUDIES".into(), "true".into());
        let config = AppConfig::from_sources(&vars, &HashMap::new()).unwrap();
        let auth = config.development_auth.unwrap();
        assert_eq!(auth.subject, "local-preview-developer");
        assert!(!format!("{auth:?}").contains(&auth.token));

        vars.insert("API_BIND_ADDR".into(), "0.0.0.0:8080".into());
        assert!(AppConfig::from_sources(&vars, &HashMap::new()).is_err());
        vars.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
        vars.insert("APP_ENV".into(), "production".into());
        let production = AppConfig::from_sources(&vars, &HashMap::new()).unwrap();
        assert!(production.development_auth.is_none());
    }

    #[test]
    fn rejects_missing_or_malformed_values_without_echoing_values() {
        let mut vars = valid_process_env();
        vars.remove("ORTHANC_PASSWORD");
        assert!(
            AppConfig::from_sources(&vars, &HashMap::new())
                .unwrap()
                .orthanc
                .is_none()
        );

        for (name, value) in [
            ("APP_ENV", "prod"),
            ("LOG_LEVEL", "verbose-secret"),
            ("API_BIND_ADDR", "127.0.0.1:99999"),
            ("REQUEST_TIMEOUT_SECS", "0"),
            ("REQUEST_TIMEOUT_SECS", "301"),
            ("ORTHANC_READINESS_TIMEOUT_SECS", "0"),
            ("ORTHANC_READINESS_TIMEOUT_SECS", "31"),
            ("MAX_PAGE_SIZE", "1001"),
            ("MAX_PAGE_OFFSET", "0"),
            ("MAX_PAGE_OFFSET", "1000001"),
            ("MAX_UPSTREAM_RESPONSE_BYTES", "512"),
            ("MAX_UPSTREAM_RESPONSE_BYTES", "67108865"),
            ("ALLOWED_CORS_ORIGINS", "https://example.test/path"),
        ] {
            let mut vars = valid_process_env();
            vars.insert(name.into(), value.into());
            let error = AppConfig::from_sources(&vars, &HashMap::new()).unwrap_err();
            assert!(!error.to_string().contains(value));
        }
    }

    #[test]
    fn debug_output_redacts_all_orthanc_connection_values() {
        let config = AppConfig::from_sources(&valid_process_env(), &HashMap::new()).unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("placeholder-secret"));
        assert!(!debug.contains("placeholder-user"));
        assert!(!debug.contains("orthanc.internal"));
    }

    #[test]
    fn missing_or_malformed_orthanc_settings_leave_safe_unconfigured_state() {
        let mut vars = valid_process_env();
        vars.insert(
            "ORTHANC_DICOMWEB_BASE_URL".into(),
            "http://user:secret@orthanc.internal/dicom-web".into(),
        );
        assert!(
            AppConfig::from_sources(&vars, &HashMap::new())
                .unwrap()
                .orthanc
                .is_none()
        );
        vars.remove("ORTHANC_DICOMWEB_BASE_URL");
        assert!(
            AppConfig::from_sources(&vars, &HashMap::new())
                .unwrap()
                .orthanc
                .is_none()
        );
    }

    #[test]
    fn production_requires_https_for_orthanc() {
        let mut vars = valid_process_env();
        vars.insert("APP_ENV".into(), "production".into());
        assert!(
            AppConfig::from_sources(&vars, &HashMap::new())
                .unwrap()
                .orthanc
                .is_none()
        );
        vars.insert(
            "ORTHANC_DICOMWEB_BASE_URL".into(),
            "https://orthanc.internal/dicom-web".into(),
        );
        assert!(
            AppConfig::from_sources(&vars, &HashMap::new())
                .unwrap()
                .orthanc
                .is_some()
        );
    }

    #[test]
    fn missing_dotenv_file_is_optional_but_invalid_syntax_fails() {
        let missing = std::env::temp_dir().join(format!("missing-{}.env", uuid::Uuid::new_v4()));
        assert!(read_dotenv(&missing).unwrap().is_empty());

        let invalid = std::env::temp_dir().join(format!("invalid-{}.env", uuid::Uuid::new_v4()));
        fs::write(&invalid, "not a valid dotenv entry\n").unwrap();
        assert!(matches!(
            read_dotenv(&invalid),
            Err(ConfigError::DotenvSyntax)
        ));
        fs::remove_file(invalid).unwrap();
    }
}
