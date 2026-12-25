pub const CANONICAL_KINDS: [&str; 5] = ["hermes", "pi", "session", "cli", "root"];

/// Map legacy aliases + canonical names to the canonical kind.
pub fn canonical_kind(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "echo" | "native" => Some("root"),
        "hermes" => Some("hermes"),
        "pi" => Some("pi"),
        "session" | "herdr" => Some("session"),
        "cli" => Some("cli"),
        "root" => Some("root"),
        _ => None,
    }
}

pub fn is_canonical_kind(raw: &str) -> bool {
    matches!(raw, "hermes" | "pi" | "session" | "cli" | "root")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_aliases_map_to_canonical() {
        assert_eq!(canonical_kind("native"), Some("root"));
        assert_eq!(canonical_kind("echo"), Some("root"));
        assert_eq!(canonical_kind("herdr"), Some("session"));
    }

    #[test]
    fn canonical_kinds_pass_through() {
        assert_eq!(CANONICAL_KINDS.len(), 5);
        for k in CANONICAL_KINDS {
            assert_eq!(canonical_kind(k), Some(k));
        }
    }

    #[test]
    fn invalid_kind_returns_none() {
        assert_eq!(canonical_kind(""), None);
        assert_eq!(canonical_kind("bogus"), None);
        assert_eq!(canonical_kind("still"), None);
    }

    #[test]
    fn uppercase_and_whitespace_normalized() {
        assert_eq!(canonical_kind(" Native "), Some("root"));
        assert_eq!(canonical_kind("HERDR"), Some("session"));
        assert_eq!(canonical_kind("Session"), Some("session"));
    }

    #[test]
    fn is_canonical_rejects_aliases() {
        assert!(!is_canonical_kind("echo"));
        assert!(is_canonical_kind("session"));
        assert!(is_canonical_kind("cli"));
        assert!(is_canonical_kind("root"));
        assert!(!is_canonical_kind("native"));
        assert!(!is_canonical_kind("herdr"));
        assert!(!is_canonical_kind("bogus"));
    }
}