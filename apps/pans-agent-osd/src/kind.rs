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
        for k in ["hermes", "pi", "session", "cli", "root"] {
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
    fn aliases_are_not_canonical_names() {
        // aliases map to a canonical kind, but are not themselves canonical names
        assert_eq!(canonical_kind("echo"), Some("root"));
        assert_eq!(canonical_kind("native"), Some("root"));
        assert_eq!(canonical_kind("herdr"), Some("session"));
        assert_eq!(canonical_kind("bogus"), None);
    }
}