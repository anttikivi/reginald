use std::{
    collections::BTreeSet,
    fmt::{self, Display, Formatter},
    marker::PhantomData,
    result,
};

use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, IntoDeserializer, SeqAccess, Visitor},
};

/// One of the properties that describe a [`Host`], such as its [`Os`].
pub trait Axis: Copy + Ord + DeserializeOwned + 'static {
    const ALL: &'static [Self];
}

/// The operating system and architecture of a machine.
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
    pub(crate) const fn new(arch: Arch, os: Os) -> Self {
        Self { arch, os }
    }

    #[must_use]
    pub const fn arch(self) -> Arch {
        self.arch
    }

    #[must_use]
    pub const fn os(self) -> Os {
        self.os
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::current()
    }
}

impl Display for Host {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.arch, self.os)
    }
}

/// The processor architecture of a [`Host`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
pub enum Arch {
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

/// The operating system of a [`Host`].
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Os {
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

/// Values on one axis, written as `"name"` or `["name", ...]`. Absent means
/// every value. A list of every value is stored the same way, so equal sets
/// compare equal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Set<T>(Option<BTreeSet<T>>);

impl<T: Axis> Set<T> {
    #[must_use]
    pub fn contains(&self, v: T) -> bool {
        self.0.as_ref().is_none_or(|s| s.contains(&v))
    }

    /// The number of values in the set.
    #[must_use]
    pub fn size(&self) -> usize {
        self.0.as_ref().map_or(T::ALL.len(), BTreeSet::len)
    }
}

impl<T> Default for Set<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<'de, T: Axis> Deserialize<'de> for Set<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> result::Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);

        impl<'de, T: Axis> Visitor<'de> for V<T> {
            type Value = BTreeSet<T>;

            fn expecting(&self, f: &mut Formatter<'_>) -> fmt::Result {
                f.write_str("a name or a list of names")
            }

            fn visit_str<E: de::Error>(self, s: &str) -> result::Result<Self::Value, E> {
                T::deserialize(s.into_deserializer()).map(|v| BTreeSet::from([v]))
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> result::Result<Self::Value, A::Error> {
                let mut set = BTreeSet::new();
                #[expect(clippy::excessive_nesting, reason = "nesting is the clearest option")]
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
        Ok(Self((set.len() < T::ALL.len()).then_some(set)))
    }
}
