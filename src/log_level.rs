use serde::{Deserialize, Deserializer, de};
use tracing::level_filters::LevelFilter;

pub const NAMES: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];

/// Parses a case-sensitive log level name from [`NAMES`].
///
/// # Errors
///
/// Returns an error message if `s` is not a valid lowercase log level name.
pub fn parse(s: &str) -> Result<LevelFilter, String> {
    NAMES
        .contains(&s)
        .then(|| s.parse().ok())
        .flatten()
        .ok_or_else(|| format!("value \"{s}\" is not a valid log level"))
}

pub(crate) const fn default() -> LevelFilter {
    LevelFilter::WARN
}

pub(crate) fn deserialize<'de, D>(d: D) -> Result<LevelFilter, D::Error>
where
    D: Deserializer<'de>,
{
    let s = String::deserialize(d)?;
    parse(&s).map_err(de::Error::custom)
}

pub(crate) fn deserialize_option<'de, D>(d: D) -> Result<Option<LevelFilter>, D::Error>
where
    D: Deserializer<'de>,
{
    deserialize(d).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED: [(&str, LevelFilter); 6] = [
        ("off", LevelFilter::OFF),
        ("error", LevelFilter::ERROR),
        ("warn", LevelFilter::WARN),
        ("info", LevelFilter::INFO),
        ("debug", LevelFilter::DEBUG),
        ("trace", LevelFilter::TRACE),
    ];

    #[test]
    fn names_are_complete_and_in_order() {
        let expected: Vec<_> = EXPECTED.iter().map(|(name, _)| *name).collect();
        assert_eq!(NAMES, expected[..]);
    }

    #[test]
    fn names_parse_to_their_filter() {
        for (name, filter) in EXPECTED {
            assert_eq!(parse(name), Ok(filter), "{name}");
        }
    }

    #[test]
    fn names_are_case_sensitive() {
        assert!(
            parse("DEBUG").is_err(),
            "uppercase level should be rejected"
        );
        assert!(
            parse("Warn").is_err(),
            "mixed-case level should be rejected"
        );
    }

    #[test]
    fn unknown_names_are_rejected() {
        assert_eq!(
            parse("loud"),
            Err("value \"loud\" is not a valid log level".to_owned())
        );
    }
}
