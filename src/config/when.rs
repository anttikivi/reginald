use std::{
    cmp::Reverse,
    collections::BTreeSet,
    fmt::{self, Display, Formatter},
    marker::PhantomData,
    result,
};

use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, IntoDeserializer, SeqAccess, Visitor},
};

#[derive(Clone, Copy, Debug)]
pub struct Host {
    arch: Arch,
    os: Os,
}

impl Host {
    #[must_use]
    pub const fn current() -> Self {
        #[cfg(target_arch = "aarch64")]
        const ARCH: Arch = Arch::Aarch64;
        #[cfg(target_arch = "x86_64")]
        const ARCH: Arch = Arch::X86_64;
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        compile_error!("unsupported target architecture");

        #[cfg(target_os = "linux")]
        const OS: Os = Os::Linux;
        #[cfg(target_os = "macos")]
        const OS: Os = Os::Macos;
        #[cfg(windows)]
        const OS: Os = Os::Windows;
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        compile_error!("unsupported target operating system");

        Self { arch: ARCH, os: OS }
    }

    #[cfg(test)]
    pub(super) const fn new(arch: Arch, os: Os) -> Self {
        Self { arch, os }
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::current()
    }
}

/// One of the axes of a [`When`] condition for configuration or configuration
/// overrides.
trait Axis: Copy + Ord + DeserializeOwned + 'static {
    const ALL: &'static [Self];
}

/// An operating system name or family used in a [`When`] condition.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub(super) enum Os {
    Linux,
    Macos,
    Windows,
}

impl Display for Os {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
        })
    }
}

impl Axis for Os {
    const ALL: &'static [Self] = &[Self::Linux, Self::Macos, Self::Windows];
}

/// An architecture used in a [`When`] condition.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Arch {
    #[serde(rename = "aarch64")]
    Aarch64,
    #[serde(rename = "x86_64")]
    X86_64,
}

impl Display for Arch {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Aarch64 => "aarch64",
            Self::X86_64 => "x86_64",
        })
    }
}

impl Axis for Arch {
    const ALL: &'static [Self] = &[Self::Aarch64, Self::X86_64];
}

/// A set of hosts and conditions. An absent axis means every value. A set that
/// lists every value is stored as absent, so equal scopes compare equal.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct When {
    #[serde(default, deserialize_with = "one_or_many_axes")]
    os: Option<BTreeSet<Os>>,
    #[serde(default, deserialize_with = "one_or_many_axes")]
    arch: Option<BTreeSet<Arch>>,
}

impl When {
    /// Returns whether the given [`Host`] satisfies the [`When`] condition.
    pub(super) fn matches(&self, h: Host) -> bool {
        axis_has(self.arch.as_ref(), &h.arch) && axis_has(self.os.as_ref(), &h.os)
    }

    fn size(&self) -> usize {
        axis_size(self.arch.as_ref()) * axis_size(self.os.as_ref())
    }
}

pub(super) fn active_overrides<T>(
    overrides: Vec<T>,
    host: Host,
    when: impl Fn(&T) -> &When,
) -> Vec<T> {
    let mut active: Vec<T> = overrides
        .into_iter()
        .filter(|o| when(o).matches(host))
        .collect();
    active.sort_by_key(|o| Reverse(when(o).size()));
    active
}

fn axis_has<T: Ord>(set: Option<&BTreeSet<T>>, v: &T) -> bool {
    set.is_none_or(|s| s.contains(v))
}

fn axis_size<T: Axis>(set: Option<&BTreeSet<T>>) -> usize {
    set.map_or(T::ALL.len(), BTreeSet::len)
}

/// Accepts `"value"` or `["value", "value2"]`.
fn one_or_many_axes<'de, D, T>(d: D) -> result::Result<Option<BTreeSet<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Axis,
{
    struct V<T>(PhantomData<T>);

    impl<'de, T: Axis> Visitor<'de> for V<T> {
        type Value = BTreeSet<T>;

        fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
            f.write_str("a name or a list of names")
        }

        fn visit_str<E: de::Error>(self, s: &str) -> result::Result<Self::Value, E> {
            T::deserialize(s.into_deserializer()).map(|v| BTreeSet::from([v]))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> result::Result<Self::Value, A::Error> {
            let mut set = BTreeSet::new();
            while let Some(v) = seq.next_element()? {
                set.insert(v);
            }
            Ok(set)
        }
    }

    let set = d.deserialize_any(V(PhantomData))?;
    if set.is_empty() {
        return Err(de::Error::custom("the list is empty"));
    }

    Ok((set.len() < T::ALL.len()).then_some(set))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX_X86_64: Host = Host::new(Arch::X86_64, Os::Linux);
    const LINUX_AARCH64: Host = Host::new(Arch::Aarch64, Os::Linux);
    const MACOS_AARCH64: Host = Host::new(Arch::Aarch64, Os::Macos);
    const WINDOWS_X86_64: Host = Host::new(Arch::X86_64, Os::Windows);
    const WINDOWS_AARCH64: Host = Host::new(Arch::Aarch64, Os::Windows);

    fn parse(data: &str) -> When {
        toml::from_str(data).unwrap()
    }

    #[test]
    fn matches_filters_by_host() {
        let all = When::default();
        let unix = parse(r#"os = ["linux", "macos"]"#);
        let x86 = parse(r#"arch = "x86_64""#);
        let mac_arm = parse("os = \"macos\"\narch = \"aarch64\"");

        assert!(all.matches(LINUX_X86_64), "default should match Linux");
        assert!(all.matches(MACOS_AARCH64), "default should match macOS");
        assert!(all.matches(WINDOWS_X86_64), "default should match Windows");

        assert!(unix.matches(LINUX_X86_64), "unix should match Linux");
        assert!(unix.matches(MACOS_AARCH64), "unix should match macOS");
        assert!(
            !unix.matches(WINDOWS_X86_64),
            "unix should not match Windows"
        );

        assert!(x86.matches(LINUX_X86_64), "x86 should match Linux x86_64");
        assert!(!x86.matches(MACOS_AARCH64), "x86 should not match aarch64");
        assert!(
            x86.matches(WINDOWS_X86_64),
            "x86 should match Windows x86_64"
        );

        assert!(
            !mac_arm.matches(LINUX_X86_64),
            "mac_arm should not match Linux"
        );
        assert!(
            mac_arm.matches(MACOS_AARCH64),
            "mac_arm should match macOS aarch64"
        );
        assert!(
            !mac_arm.matches(WINDOWS_X86_64),
            "mac_arm should not match Windows"
        );
    }

    #[test]
    fn rejects_invalid_conditions() {
        let cases = [
            "os = []",
            "arch = []",
            "os = \"bsd\"",
            "arch = \"riscv64\"",
            "extra = \"x\"",
        ];
        for data in cases {
            assert!(
                toml::from_str::<When>(data).is_err(),
                "expected parse error for {data}"
            );
        }
    }

    #[test]
    fn listing_all_values_has_full_size() {
        let all = parse(
            r#"
os = ["linux", "macos", "windows"]
arch = ["aarch64", "x86_64"]
"#,
        );
        assert!(all.os.is_none(), "full os list should normalize to None");
        assert!(
            all.arch.is_none(),
            "full arch list should normalize to None"
        );
        assert_eq!(all.size(), When::default().size());

        let linux = parse(r#"os = "linux""#);
        let ordered = active_overrides(
            vec![("linux", linux), ("all-explicit", all)],
            LINUX_X86_64,
            |(_, w)| w,
        );
        let names: Vec<_> = ordered.into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["all-explicit", "linux"]);
    }

    #[test]
    fn active_overrides_orders_from_least_to_most_specific() {
        let items = || {
            vec![
                ("exact", parse("os = \"linux\"\narch = \"x86_64\"")),
                ("os-only", parse(r#"os = "linux""#)),
                ("arch-only", parse(r#"arch = "x86_64""#)),
                ("two-os", parse(r#"os = ["linux", "macos"]"#)),
                ("unconditional", When::default()),
            ]
        };
        let names = |host| -> Vec<&'static str> {
            active_overrides(items(), host, |(_, w)| w)
                .into_iter()
                .map(|(n, _)| n)
                .collect()
        };

        assert_eq!(
            names(LINUX_X86_64),
            ["unconditional", "two-os", "arch-only", "os-only", "exact"]
        );
        assert_eq!(names(LINUX_AARCH64), ["unconditional", "two-os", "os-only"]);
        assert_eq!(names(WINDOWS_X86_64), ["unconditional", "arch-only"]);
        assert_eq!(names(MACOS_AARCH64), ["unconditional", "two-os"]);
        assert_eq!(names(WINDOWS_AARCH64), ["unconditional"]);
    }

    #[test]
    fn active_overrides_preserves_order_for_equal_specificity() {
        let items = vec![
            ("first", parse(r#"os = "linux""#)),
            ("second", parse(r#"os = "linux""#)),
        ];
        let names: Vec<_> = active_overrides(items, LINUX_X86_64, |(_, w)| w)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["first", "second"]);
    }
}
