//! Feature-gated provider groups and their installation dependencies.

use crate::namespaces;
use kagari_base::identity::ModuleIdentity;
use kagari_core_image::EmbeddedImage;
#[cfg(feature = "bytes")]
use kagari_std_profile::BYTE_CODECS;
#[cfg(feature = "source")]
use kagari_std_profile::group_name;
use kagari_std_profile::{closures, std_groups};
use std::{collections::BTreeSet, iter};

macro_rules! groups {
    ($( $group:ident => $name:literal $(requires [$($dependency:ident),*])? ),* $(,)?) => {
        /// One group of Std declarations and their matching implementations.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum StdModule {
            $(#[cfg(feature = $name)] $group,)*
        }

        impl StdModule {
            const AVAILABLE: &'static [Self] = &[
                $(#[cfg(feature = $name)] Self::$group,)*
            ];

            /// The top-level module name under the `std` alias.
            pub fn name(self) -> &'static str {
                match self {
                    $(#[cfg(feature = $name)] Self::$group => $name,)*
                }
            }

            pub(crate) fn embedded(self) -> (&'static EmbeddedImage, &'static [u8], &'static str) {
                match self {
                    $(#[cfg(feature = $name)] Self::$group => {
                        static IMAGE: std::sync::OnceLock<EmbeddedImage> = std::sync::OnceLock::new();
                        let bytes = kagari_image_data::IMAGES.iter().find(|(name, _)| *name == $name)
                            .expect("Std feature includes its image").1;
                        (IMAGE.get_or_init(|| EmbeddedImage::new(bytes)), bytes, include_str!(concat!("../image/", $name, ".map")))
                    },)*
                }
            }

            /// Include this group's required providers, irrespective of selection order.
            pub fn selection(self) -> Selection {
                Selection(Self::CLOSURES[self as usize])
            }

            const CLOSURES: [[bool; Self::AVAILABLE.len()]; Self::AVAILABLE.len()] = closures([
                $(#[cfg(feature = $name)] &[$($(Self::$dependency as usize),*)?],)*
            ]);
        }
    };
}

std_groups!(groups);

impl StdModule {
    /// Exact provider identities independent of the selected image and its map.
    pub fn owners(self) -> BTreeSet<ModuleIdentity> {
        let members: &[&str] = match self.name() {
            #[cfg(feature = "collections")]
            "collections" => &[
                "collections::bit_set",
                "collections::btree",
                "collections::btree::map",
                "collections::btree::set",
                "collections::comparison",
                "collections::formatting",
                "collections::hash",
                "collections::hash::map",
                "collections::hash::ordered",
                "collections::hash::ordered::map",
                "collections::hash::ordered::set",
                "collections::hash::set",
                "collections::heap",
                "collections::sequence",
                "collections::sequence::deque",
                "collections::sequence::vec",
            ],
            #[cfg(feature = "bytes")]
            "bytes" => BYTE_CODECS,
            #[cfg(feature = "math")]
            "math" => &["math::f32", "math::f64"],
            _ => &[],
        };
        iter::once(self.name())
            .chain(members.iter().copied())
            .map(|path| namespaces::module("std", path).expect("bundled group path fits"))
            .collect()
    }

    #[cfg(feature = "source")]
    pub(crate) fn owns(self, owner: &ModuleIdentity) -> bool {
        owner.package().as_str() == "kagari-std"
            && owner.segment(0).map(group_name) == Some(self.name())
    }
}

/// A resolved provider set. Its empty value adds nothing to Core and Alloc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection([bool; StdModule::AVAILABLE.len()]);

impl Default for Selection {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl Selection {
    const EMPTY: Self = Self([false; StdModule::AVAILABLE.len()]);

    /// The original six groups that are available in this build.
    pub fn standard() -> Self {
        Self::all()
            .iter()
            .filter(|group| {
                matches!(
                    group.name(),
                    "collections" | "math" | "random" | "json" | "io" | "debug"
                )
            })
            .collect()
    }

    /// Inventory for tooling and image generation.
    pub fn all() -> Self {
        Self([true; StdModule::AVAILABLE.len()])
    }

    pub fn is_empty(self) -> bool {
        self == Self::EMPTY
    }

    pub fn contains(self, module: StdModule) -> bool {
        self.0[module as usize]
    }

    /// Iterate once per selected group, dependencies first.
    pub fn iter(self) -> impl Iterator<Item = StdModule> {
        StdModule::AVAILABLE
            .iter()
            .copied()
            .filter(move |module| self.contains(*module))
    }
}

impl Extend<StdModule> for Selection {
    fn extend<T: IntoIterator<Item = StdModule>>(&mut self, iter: T) {
        for group in iter {
            for (selected, member) in self.0.iter_mut().zip(group.selection().0) {
                *selected |= member;
            }
        }
    }
}

impl FromIterator<StdModule> for Selection {
    fn from_iter<T: IntoIterator<Item = StdModule>>(iter: T) -> Self {
        let mut selection = Self::default();
        selection.extend(iter);
        selection
    }
}
