use std::net::{Ipv4Addr, Ipv6Addr};

use chrono::{DateTime, Utc};
use url::{Host, Url};

use crate::error::ValidationError;
use crate::short_code::{is_reserved_alias, is_valid_alias};

pub const MAX_URL_LENGTH: usize = 2048;
/// Counted in characters, like the database constraint.
pub const MAX_NAME_LENGTH: usize = 100;
pub const MAX_SCAN_LIMIT: i64 = 1_000_000_000;

/// Parses and validates a user-provided destination URL.
///
/// We deliberately do not resolve DNS here: resolution is slow, can change
/// between validation and use, and the redirector never fetches the target.
/// The trade-off (DNS rebinding) is documented in `docs/architecture.md`.
pub fn validate_target_url(input: &str) -> Result<Url, ValidationError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ValidationError::EmptyUrl);
    }
    if trimmed.len() > MAX_URL_LENGTH {
        return Err(ValidationError::UrlTooLong);
    }

    let url = Url::parse(trimmed).map_err(|_| ValidationError::InvalidUrl)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ValidationError::InvalidScheme);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ValidationError::CredentialsNotAllowed);
    }

    let host = url.host().ok_or(ValidationError::MissingHost)?;
    if host_is_blocked(host) {
        return Err(ValidationError::BlockedHost);
    }

    Ok(url)
}

pub fn validate_alias(alias: &str) -> Result<(), ValidationError> {
    if !is_valid_alias(alias) {
        return if (3..=32).contains(&alias.len()) {
            Err(ValidationError::InvalidAliasCharacters)
        } else {
            Err(ValidationError::InvalidAliasLength)
        };
    }
    if is_reserved_alias(alias) {
        return Err(ValidationError::ReservedAlias(alias.to_owned()));
    }
    Ok(())
}

/// Returns the name without surrounding whitespace. Control characters include
/// line breaks and NUL, which PostgreSQL cannot store.
pub fn validate_name(name: &str) -> Result<&str, ValidationError> {
    let name = name.trim();
    if !(1..=MAX_NAME_LENGTH).contains(&name.chars().count()) || name.chars().any(char::is_control)
    {
        return Err(ValidationError::InvalidName);
    }
    Ok(name)
}

pub fn validate_max_scans(max_scans: i64) -> Result<(), ValidationError> {
    if !(1..=MAX_SCAN_LIMIT).contains(&max_scans) {
        return Err(ValidationError::InvalidMaxScans);
    }
    Ok(())
}

pub fn validate_expiration(expires_at: DateTime<Utc>) -> Result<(), ValidationError> {
    if expires_at <= Utc::now() {
        return Err(ValidationError::ExpirationInPast);
    }
    Ok(())
}

fn host_is_blocked(host: Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            is_numeric_host(&domain) || is_blocked_domain(&domain)
        }
        Host::Ipv4(ip) => ipv4_is_blocked(ip),
        Host::Ipv6(ip) => ipv6_is_blocked(ip),
    }
}

fn is_blocked_domain(domain: &str) -> bool {
    const BLOCKED_SUFFIXES: &[&str] = &[
        ".localhost",
        ".local",
        ".internal",
        ".home.arpa",
        ".lan",
        ".nip.io",
        ".sslip.io",
        ".xip.io",
        ".localtest.me",
    ];

    domain == "localhost"
        || domain == "local"
        || domain == "internal"
        || domain == "home.arpa"
        || domain == "lan"
        || domain == "metadata"
        || BLOCKED_SUFFIXES
            .iter()
            .any(|suffix| domain.ends_with(suffix))
}

/// Browsers accept non-canonical IPv4 forms such as `2130706433` or
/// `0x7f000001`. The `url` crate parses those as domains, so reject them.
fn is_numeric_host(domain: &str) -> bool {
    if domain.is_empty() {
        return false;
    }

    let all_numeric = domain
        .chars()
        .all(|character| character.is_ascii_digit() || character == '.');
    let hex_numeric = domain
        .strip_prefix("0x")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit()));

    all_numeric || hex_numeric
}

fn ipv4_is_blocked(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();

    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || octets[0] == 0
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 198 && matches!(octets[1], 18 | 19))
        || octets[0] >= 240
}

fn ipv6_is_blocked(ip: Ipv6Addr) -> bool {
    ip.to_ipv4_mapped().is_some_and(ipv4_is_blocked)
        || ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_unique_local()
        || ip.is_unicast_link_local()
        || ip.is_multicast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_public_http_urls() {
        assert!(validate_target_url("https://example.com/path?q=1").is_ok());
        assert!(validate_target_url("http://example.com").is_ok());
    }

    #[test]
    fn rejects_unsupported_schemes() {
        assert_eq!(
            validate_target_url("ftp://example.com").unwrap_err(),
            ValidationError::InvalidScheme
        );
        assert_eq!(
            validate_target_url("javascript:alert(1)").unwrap_err(),
            ValidationError::InvalidScheme
        );
    }

    #[test]
    fn rejects_credentials() {
        assert_eq!(
            validate_target_url("https://user:pass@example.com").unwrap_err(),
            ValidationError::CredentialsNotAllowed
        );
    }

    #[test]
    fn rejects_local_and_private_hosts() {
        for url in [
            "http://localhost",
            "http://localhost:8080",
            "http://localhost.",
            "http://api.localhost",
            "http://printer.local",
            "http://metadata.google.internal",
            "http://127.0.0.1",
            "http://10.1.2.3",
            "http://172.16.0.1",
            "http://192.168.1.10",
            "http://169.254.169.254",
            "http://100.64.0.1",
            "http://0.0.0.0",
            "http://[::1]",
            "http://[fc00::1]",
            "http://[fe80::1]",
            "http://[::ffff:127.0.0.1]",
        ] {
            assert!(
                matches!(validate_target_url(url), Err(ValidationError::BlockedHost)),
                "{url} should be blocked"
            );
        }
    }

    #[test]
    fn rejects_numeric_host_shortcuts() {
        assert_eq!(
            validate_target_url("http://2130706433").unwrap_err(),
            ValidationError::BlockedHost
        );
        assert_eq!(
            validate_target_url("http://0x7f000001").unwrap_err(),
            ValidationError::BlockedHost
        );
    }

    #[test]
    fn rejects_long_urls() {
        let url = format!("https://example.com/{}", "a".repeat(MAX_URL_LENGTH));
        assert_eq!(
            validate_target_url(&url).unwrap_err(),
            ValidationError::UrlTooLong
        );
    }

    #[test]
    fn validates_alias_rules() {
        assert!(validate_alias("my-link_2").is_ok());
        assert_eq!(
            validate_alias("ab").unwrap_err(),
            ValidationError::InvalidAliasLength
        );
        assert_eq!(
            validate_alias("with space").unwrap_err(),
            ValidationError::InvalidAliasCharacters
        );
        assert_eq!(
            validate_alias("health").unwrap_err(),
            ValidationError::ReservedAlias("health".to_owned())
        );
    }

    #[test]
    fn validates_names() {
        assert_eq!(validate_name("  Menú de verano ☀ "), Ok("Menú de verano ☀"));
        assert!(validate_name(&"ñ".repeat(100)).is_ok());
        for name in ["", "   ", "a\0b", "a\nb", &"ñ".repeat(101)] {
            assert_eq!(validate_name(name), Err(ValidationError::InvalidName));
        }
    }

    #[test]
    fn requires_future_expiration() {
        let past = Utc::now() - chrono::Duration::seconds(1);
        assert_eq!(
            validate_expiration(past).unwrap_err(),
            ValidationError::ExpirationInPast
        );
        let future = Utc::now() + chrono::Duration::hours(1);
        assert!(validate_expiration(future).is_ok());
    }
}
