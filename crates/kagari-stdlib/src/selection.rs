//! Feature-gated provider groups and their installation dependencies.

use crate::namespaces;
use kagari_base::identity::ModuleIdentity;
use kagari_core_image::EmbeddedImage;
use kagari_image_data::IMAGES;
use std::{collections::BTreeSet, iter, sync::OnceLock};

macro_rules! groups {
    ($( $group:ident => $name:literal $(requires $dependency:ident)? ),* $(,)?) => {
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
                        static IMAGE: OnceLock<EmbeddedImage> = OnceLock::new();
                        let bytes = IMAGES.iter().find(|(name, _)| *name == $name)
                            .expect("Std feature includes its image").1;
                        (IMAGE.get_or_init(|| EmbeddedImage::new(bytes)), bytes, include_str!(concat!("../image/", $name, ".map")))
                    },)*
                }
            }

            /// Include this group's required providers, irrespective of selection order.
            pub fn selection(self) -> Selection {
                match self {
                    $(#[cfg(feature = $name)] Self::$group =>
                        Selection(1 << Self::$group as u8 $(| Self::$dependency.selection().0)?),)*
                }
            }
        }
    };
}

// Installation order is topological so shared dependencies are checked first.
groups! {
    Collections => "collections",
    Math => "math",
    Json => "json" requires Collections,
    Random => "random" requires Collections,
    Debug => "debug",
    Io => "io",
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection(u8);

impl Selection {
    pub fn all() -> Self {
        StdModule::AVAILABLE.iter().copied().collect()
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn contains(self, module: StdModule) -> bool {
        self.0 & (1 << module as u8) != 0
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
            self.0 |= group.selection().0;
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
