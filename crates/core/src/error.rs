use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("missing required configuration value: {0}")]
    Missing(&'static str),
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
    #[error("failed to read configuration: {0}")]
    Figment(#[source] Box<figment::Error>),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ValidationError {
    #[error("url must not be empty")]
    EmptyUrl,
    #[error("url is too long (max 2048 characters)")]
    UrlTooLong,
    #[error("url is not a valid absolute URL")]
    InvalidUrl,
    #[error("url must use http or https")]
    InvalidScheme,
    #[error("url must not include credentials")]
    CredentialsNotAllowed,
    #[error("url must include a host")]
    MissingHost,
    #[error("destination host is not allowed")]
    BlockedHost,
    #[error("alias must be between 3 and 32 characters")]
    InvalidAliasLength,
    #[error("alias may only contain letters, digits, '-' and '_'")]
    InvalidAliasCharacters,
    #[error("alias '{0}' is reserved")]
    ReservedAlias(String),
    #[error("name must be between 1 and 100 characters, without control characters")]
    InvalidName,
    #[error("max_scans must be between 1 and 1000000000")]
    InvalidMaxScans,
    #[error("expiration must be in the future")]
    ExpirationInPast,
}
