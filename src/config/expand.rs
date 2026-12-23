use std::{
    ffi::OsString,
    path::{self, Path, PathBuf},
    result,
};

use serde_json::{Map, Number, Value as JsonValue};
use toml::{Table, Value as TomlValue};

use super::error::{Error, Result};

/// Expands a leading `~` and environment variables in a path from the config
/// file.
///
/// Supported forms are `$NAME`, `${NAME}`, and on Windows also `%NAME%`. `$$`
/// and (on Windows) `%%` produce a literal `$` or `%`. Referencing an unset
/// variable is an error rather than an empty string, and so is a leading `~` if
/// `home` is `None`.
pub(super) fn expand_path(
    raw: &Path,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
) -> Result<PathBuf> {
    let Some(s) = raw.to_str() else {
        return Err(Error::VariableExpansion {
            value: raw.to_string_lossy().into_owned(),
            reason: "not valid Unicode".into(),
        });
    };
    expand(s, var, home, cfg!(windows), true).map(PathBuf::from)
}

/// Expands environment variables in the strings of a parameter table and
/// converts it to a JSON object. Builds the path to an invalid value only when
/// conversion fails.
pub(super) fn expand_params(
    params: &Table,
    var: &impl Fn(&str) -> Option<OsString>,
) -> result::Result<Map<String, JsonValue>, String> {
    params
        .iter()
        .map(|(key, value)| {
            let value = expand_param(value, var).map_err(|e| format!("[{key:?}]{e}"))?;
            Ok((key.clone(), value))
        })
        .collect()
}

fn expand_param(
    value: &TomlValue,
    var: &impl Fn(&str) -> Option<OsString>,
) -> result::Result<JsonValue, String> {
    match value {
        TomlValue::String(s) => expand_env(s, var)
            .map(JsonValue::String)
            .map_err(|e| format!(": {e}")),
        TomlValue::Integer(i) => Ok(JsonValue::from(*i)),
        TomlValue::Float(f) => Number::from_f64(*f)
            .map(JsonValue::Number)
            .ok_or_else(|| ": non-finite floats are not supported".to_owned()),
        TomlValue::Boolean(b) => Ok(JsonValue::Bool(*b)),
        TomlValue::Datetime(_) => Err(": dates and times are not supported".to_owned()),
        TomlValue::Array(values) => values
            .iter()
            .enumerate()
            .map(|(i, v)| expand_param(v, var).map_err(|e| format!("[{i}]{e}")))
            .collect::<result::Result<_, _>>()
            .map(JsonValue::Array),
        TomlValue::Table(table) => expand_params(table, var).map(JsonValue::Object),
    }
}

/// Expands environment variables in a string from the config file.
///
/// Supported forms are `$NAME`, `${NAME}`, and on Windows also `%NAME%`. `$$`
/// and (on Windows) `%%` produce a literal `$` or `%`. Referencing an unset
/// variable is an error rather than an empty string. Unlike [`expand_path`],
/// this does not expand `~`.
fn expand_env(raw: &str, var: impl Fn(&str) -> Option<OsString>) -> Result<String> {
    expand(raw, var, None, cfg!(windows), false)?
        .into_string()
        .map_err(|_| Error::VariableExpansion {
            value: raw.to_owned(),
            reason: "result is not valid Unicode".to_owned(),
        })
}

/// Expands environment variables in `raw`, shared by [`expand_path`] and
/// [`expand_env`].
///
/// `$NAME`, `${NAME}`, and the `$$` escape are always supported. If `percent`
/// is true, `%NAME%` and the `%%` escape are supported too; otherwise `%` is a
/// literal character. If `tilde` is true, a `~` that is the whole string or is
/// followed by a path separator at the start is replaced with `home`, and
/// `home` being `None` is then an error.
fn expand(
    raw: &str,
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
    percent: bool,
    tilde: bool,
) -> Result<OsString> {
    let fail = |reason| Error::VariableExpansion {
        value: raw.to_owned(),
        reason,
    };
    let lookup = |name: &str| {
        if name.is_empty() {
            return Err(fail("missing variable name".into()));
        }
        var(name).ok_or_else(|| fail(format!("environment variable \"{name}\" is not set")))
    };

    let mut out = OsString::with_capacity(raw.len());
    let mut rest = raw;

    // Only `~` and `~/...`.
    if tilde
        && let Some(after) = raw.strip_prefix('~')
        && after.chars().next().is_none_or(path::is_separator)
    {
        out.push(home.ok_or_else(|| fail("home directory is not known".to_owned()))?);
        rest = after;
    }

    let mut chars = rest.chars().peekable();
    let mut buf = [0; 4];
    while let Some(c) = chars.next() {
        match c {
            '$' if chars.next_if_eq(&'$').is_some() => out.push("$"),
            '$' if chars.next_if_eq(&'{').is_some() => {
                let name = read_until(&mut chars, '}')
                    .ok_or_else(|| fail("unterminated \"${\"".to_owned()))?;
                out.push(lookup(&name)?);
            }
            '$' => {
                let mut name = String::new();
                while let Some(n) = chars.next_if(|&n| n == '_' || n.is_ascii_alphanumeric()) {
                    name.push(n);
                }
                out.push(lookup(&name)?);
            }
            '%' if percent && chars.next_if_eq(&'%').is_some() => out.push("%"),
            '%' if percent => {
                let name = read_until(&mut chars, '%')
                    .ok_or_else(|| fail("unterminated \"%\"".to_owned()))?;
                out.push(lookup(&name)?);
            }
            _ => out.push(c.encode_utf8(&mut buf)),
        }
    }

    Ok(out)
}

fn read_until(chars: &mut impl Iterator<Item = char>, end: char) -> Option<String> {
    let mut result = String::new();
    for c in chars {
        if c == end {
            return Some(result);
        }
        result.push(c);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::fake_env;

    const VARS: &[(&str, &str)] = &[
        ("A", "a"),
        ("EMPTY", ""),
        ("ProgramFiles(x86)", r"C:\pf"),
        ("REF", "$A"),
        ("TILDE", "~"),
    ];
    const HOME: &str = "/home/u";

    fn exp(s: &str, percent: bool, tilde: bool) -> Result<OsString> {
        expand(s, fake_env(VARS), Some(Path::new(HOME)), percent, tilde)
    }

    fn ok(s: &str, percent: bool, tilde: bool) -> OsString {
        exp(s, percent, tilde).unwrap()
    }

    fn reason(s: &str, percent: bool, tilde: bool) -> String {
        match exp(s, percent, tilde) {
            Err(Error::VariableExpansion { reason, .. }) => reason,
            r => panic!("unexpected result for {s:?}: {r:?}"),
        }
    }

    #[test]
    fn leaves_plain_strings_alone() {
        assert_eq!(ok("", true, true), "");
        assert_eq!(ok("plain/path", true, true), "plain/path");
    }

    #[test]
    fn expands_dollar_variables() {
        assert_eq!(ok("$A/b", false, false), "a/b");
        assert_eq!(ok("${A}b", false, false), "ab");
        assert_eq!(ok("x${A}y$A", false, false), "xaya");
    }

    #[test]
    fn bare_dollar_name_stops_at_non_identifier_characters() {
        assert_eq!(ok("$A.b", false, false), "a.b");
        assert_eq!(ok("$A-b", false, false), "a-b");
    }

    #[test]
    fn braced_dollar_name_allows_any_characters() {
        assert_eq!(ok("${ProgramFiles(x86)}", false, false), r"C:\pf");
    }

    #[test]
    fn set_but_empty_variable_expands_to_empty() {
        assert_eq!(ok("x${EMPTY}y", false, false), "xy");
    }

    #[test]
    fn double_dollar_is_literal_dollar() {
        assert_eq!(ok("$$", false, false), "$");
        assert_eq!(ok("$$A", false, false), "$A");
        assert_eq!(ok("$$$A", false, false), "$a");
    }

    #[test]
    fn expanded_values_are_not_expanded_again() {
        assert_eq!(ok("$REF", true, true), "$A");
        assert_eq!(ok("$TILDE/x", true, true), "~/x");
    }

    #[test]
    fn unset_variable_is_an_error() {
        assert_eq!(
            reason("$UNSET", false, false),
            "environment variable \"UNSET\" is not set"
        );
        assert_eq!(
            reason("${UNSET}", false, false),
            "environment variable \"UNSET\" is not set"
        );
    }

    #[test]
    fn missing_dollar_name_is_an_error() {
        for s in ["$", "a$/b", "${}", "$ A"] {
            assert_eq!(reason(s, false, false), "missing variable name", "{s:?}");
        }
    }

    #[test]
    fn unterminated_brace_is_an_error() {
        assert_eq!(reason("${A", false, false), "unterminated \"${\"");
    }

    #[test]
    fn expands_percent_variables_when_enabled() {
        assert_eq!(ok("%A%/b", true, false), "a/b");
        assert_eq!(ok("%ProgramFiles(x86)%", true, false), r"C:\pf");
        assert_eq!(ok("$A%A%", true, false), "aa");
    }

    #[test]
    fn double_percent_is_literal_percent_when_enabled() {
        assert_eq!(ok("100%%", true, false), "100%");
        assert_eq!(ok("%%A%%", true, false), "%A%");
    }

    #[test]
    fn percent_errors_when_enabled() {
        assert_eq!(reason("%A", true, false), "unterminated \"%\"");
        assert_eq!(
            reason("%UNSET%", true, false),
            "environment variable \"UNSET\" is not set"
        );
    }

    #[test]
    fn percent_is_literal_when_disabled() {
        assert_eq!(ok("%A%", false, false), "%A%");
        assert_eq!(ok("100%", false, false), "100%");
        assert_eq!(ok("%%", false, false), "%%");
    }

    #[test]
    fn expands_leading_tilde_when_enabled() {
        assert_eq!(ok("~", false, true), HOME);
        assert_eq!(ok("~/x", false, true), "/home/u/x");
        assert_eq!(ok("~/$A", false, true), "/home/u/a");
    }

    #[test]
    fn tilde_is_literal_unless_alone_or_before_separator() {
        assert_eq!(ok("~user/x", false, true), "~user/x");
        assert_eq!(ok("~$A", false, true), "~a");
        assert_eq!(ok("a/~", false, true), "a/~");
    }

    #[cfg(windows)]
    #[test]
    fn tilde_accepts_backslash_on_windows() {
        assert_eq!(ok(r"~\x", false, true), r"/home/u\x");
    }

    #[test]
    fn tilde_is_literal_when_disabled() {
        assert_eq!(ok("~/x", false, false), "~/x");
    }

    #[test]
    fn tilde_without_home_is_an_error() {
        match expand("~/x", fake_env(VARS), None, false, true) {
            Err(Error::VariableExpansion { reason, .. }) => {
                assert_eq!(reason, "home directory is not known");
            }
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn missing_home_is_fine_without_tilde() {
        assert_eq!(
            expand("$A", fake_env(VARS), None, false, true).unwrap(),
            "a"
        );
    }

    #[test]
    fn error_names_the_original_string() {
        match exp("x/$UNSET", false, false) {
            Err(Error::VariableExpansion { value, .. }) => assert_eq!(value, "x/$UNSET"),
            r => panic!("unexpected result: {r:?}"),
        }
    }

    #[test]
    fn expand_path_expands_tilde_and_variables() {
        assert_eq!(
            expand_path(Path::new("~/$A"), fake_env(VARS), Some(Path::new(HOME))).unwrap(),
            PathBuf::from("/home/u/a")
        );
    }

    #[test]
    fn expand_path_uses_percent_only_on_windows() {
        let p = expand_path(Path::new("%A%"), fake_env(VARS), Some(Path::new(HOME))).unwrap();
        if cfg!(windows) {
            assert_eq!(p, PathBuf::from("a"));
        } else {
            assert_eq!(p, PathBuf::from("%A%"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn expand_path_rejects_non_unicode() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

        let raw = Path::new(OsStr::from_bytes(b"a\xffb"));
        assert!(
            matches!(
                expand_path(raw, fake_env(VARS), Some(Path::new(HOME))),
                Err(Error::VariableExpansion { .. })
            ),
            "non-Unicode path should be rejected"
        );
    }

    #[test]
    fn expand_env_does_not_expand_tilde() {
        assert_eq!(expand_env("~/$A", fake_env(VARS)).unwrap(), "~/a");
    }

    #[test]
    fn expand_env_uses_percent_only_on_windows() {
        let s = expand_env("%A%", fake_env(VARS)).unwrap();
        assert_eq!(s, if cfg!(windows) { "a" } else { "%A%" });
    }

    #[cfg(unix)]
    #[test]
    fn expand_env_rejects_non_unicode_values() {
        use std::os::unix::ffi::OsStringExt;

        let var = |_: &str| Some(OsString::from_vec(b"\xff".to_vec()));
        assert!(
            matches!(expand_env("$A", var), Err(Error::VariableExpansion { .. })),
            "non-Unicode result should be rejected"
        );
    }
}
