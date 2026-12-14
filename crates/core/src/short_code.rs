//! Short-code generation and alias rules.
//!
//! Codes are base62 representations of the Postgres `links_id_seq` value.
//! The sequence starts at 62^5 so the first codes have six characters.

const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// First value of `links_id_seq`. Must stay in sync with the migration.
pub const INITIAL_SEQUENCE_VALUE: u64 = 62_u64.pow(5);

pub const MIN_ALIAS_LEN: usize = 3;
pub const MAX_ALIAS_LEN: usize = 32;

/// Paths that belong to the application and cannot be used as aliases.
pub const RESERVED_ALIASES: &[&str] = &[
    "api",
    "assets",
    "docs",
    "favicon.ico",
    "health",
    "metrics",
    "robots.txt",
    // Application and frontend paths. Dotted names are also rejected by the
    // alias character rules, but listing them documents the ownership.
    "app",
    "p",
    "login",
    "register",
    "account",
    "config.json",
    "manifest.webmanifest",
    "index.html",
];

/// Encodes a positive sequence value as base62.
pub fn encode_base62(mut value: u64) -> String {
    if value == 0 {
        return "0".to_owned();
    }

    let mut encoded = String::with_capacity(11);
    while value > 0 {
        let digit = (value % 62) as usize;
        encoded.push(char::from(ALPHABET[digit]));
        value /= 62;
    }

    encoded.chars().rev().collect()
}

pub fn is_reserved_alias(code: &str) -> bool {
    RESERVED_ALIASES.contains(&code)
}

/// Custom aliases are stricter than generated codes on purpose: they are
/// user-provided and must be easy to type and unambiguous in logs.
pub fn is_valid_alias(alias: &str) -> bool {
    (MIN_ALIAS_LEN..=MAX_ALIAS_LEN).contains(&alias.len())
        && alias
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_zero() {
        assert_eq!(encode_base62(0), "0");
    }

    #[test]
    fn encodes_base62_boundaries() {
        assert_eq!(encode_base62(1), "1");
        assert_eq!(encode_base62(61), "z");
        assert_eq!(encode_base62(62), "10");
        assert_eq!(encode_base62(62 * 62), "100");
    }

    #[test]
    fn initial_sequence_value_has_six_characters() {
        assert_eq!(encode_base62(INITIAL_SEQUENCE_VALUE), "100000");
    }

    #[test]
    fn validates_custom_aliases() {
        assert!(is_valid_alias("my-link_2"));
        assert!(!is_valid_alias("ab"));
        assert!(!is_valid_alias("with space"));
        assert!(!is_valid_alias("with/slash"));
        assert!(!is_valid_alias("ñandú"));
        assert!(!is_valid_alias(&"a".repeat(MAX_ALIAS_LEN + 1)));
    }

    #[test]
    fn reserved_aliases_are_exact_matches() {
        for alias in [
            "api",
            "assets",
            "docs",
            "favicon.ico",
            "health",
            "metrics",
            "robots.txt",
            "app",
            "p",
            "login",
            "register",
            "account",
            "config.json",
            "manifest.webmanifest",
            "index.html",
        ] {
            assert!(is_reserved_alias(alias), "{alias} should be reserved");
        }
        assert!(!is_reserved_alias("Health"));
        assert!(!is_reserved_alias("healthy"));
    }
}
