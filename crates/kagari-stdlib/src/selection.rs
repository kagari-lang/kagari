//! Feature-gated provider groups and their installation dependencies.

use crate::namespaces;
use kagari_base::identity::ModuleIdentity;
use kagari_core_image::EmbeddedImage;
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

            #[cfg(feature = "source")]
            pub(crate) fn is_group(name: &str) -> bool {
                matches!(name, $($name)|*)
            }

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
                Selection::CLOSURES[self as usize]
            }

            const fn prerequisites(self) -> &'static [Self] {
                match self {
                    $(#[cfg(feature = $name)] Self::$group => &[$($(Self::$dependency),*)?],)*
                }
            }
        }
    };
}

// Installation order is topological so shared dependencies are checked first.
groups! {
    Collections => "collections",
    Math => "math",
    Json => "json" requires [Collections],
    Random => "random" requires [Collections],
    Debug => "debug",
    Io => "io",
    Log => "log",
}

impl StdModule {
    /// Exact provider identities independent of the selected image and its map.
    pub fn owners(self) -> BTreeSet<ModuleIdentity> {
        let members: &[&str] = match self.name() {
            #[cfg(feature = "collections")]
            "collections" => &[
                "collections::comparison",
                "collections::formatting",
                "collections::hash",
                "collections::hash::map",
                "collections::hash::set",
                "collections::sequence",
                "collections::sequence::deque",
                "collections::sequence::vec",
            ],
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
        owner.package().as_str() == "kagari-std" && owner.segment(0) == Some(self.name())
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

    // Derive the closure once at compile time. Only earlier groups can
    // supply an image, so a forward edge is a build error.
    const CLOSURES: [Self; StdModule::AVAILABLE.len()] = {
        let mut sets = [Self::EMPTY; StdModule::AVAILABLE.len()];
        let mut i = 0;
        while i < sets.len() {
            sets[i].0[i] = true;
            let deps = StdModule::AVAILABLE[i].prerequisites();
            let mut j = 0;
            while j < deps.len() {
                let parent = deps[j] as usize;
                assert!(parent < i);
                let mut k = 0;
                while k <= parent {
                    sets[i].0[k] |= sets[parent].0[k];
                    k += 1;
                }
                j += 1;
            }
            i += 1;
        }
        sets
    };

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
