use std::cmp::Reverse;

use serde::Deserialize;

use crate::host::{Arch, Host, Os, Set};

/// A condition on the host. An absent axis matches every value.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct When {
    #[serde(default)]
    arch: Set<Arch>,
    #[serde(default)]
    os: Set<Os>,
}

impl When {
    /// Returns whether the given [`Host`] satisfies the [`When`] condition.
    pub(super) fn matches(&self, h: Host) -> bool {
        self.arch.contains(h.arch()) && self.os.contains(h.os())
    }

    fn size(&self) -> usize {
        self.arch.size() * self.os.size()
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
        assert_eq!(
            all.os,
            Set::default(),
            "full os list should equal the default"
        );
        assert_eq!(
            all.arch,
            Set::default(),
            "full arch list should equal the default"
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
