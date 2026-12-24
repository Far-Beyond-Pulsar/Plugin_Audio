//! What things are made of, as sound knows it: the one table from the names
//! that physics materials have to what such a wall lets through.

use pulsar_reflection::Reflectable;
use quasar_space::Stuff;
use serde::{Deserialize, Serialize};

macro_rules! surfaces {
    ($($(#[$meta:meta])* $surface:ident, $name:literal, $stuff:ident;)*) => {
        /// What something is made of.
        #[derive(
            Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflectable,
        )]
        pub enum Surface {
            $($(#[$meta])* $surface,)*
        }

        impl Surface {
            pub const ALL: &'static [Self] = &[$(Self::$surface),*];

            /// The one that a physics material names; [`Surface::Default`] for
            /// a name that is not known.
            pub fn named(name: &str) -> Self {
                match name {
                    $($name => Self::$surface,)*
                    _ => Self::Default,
                }
            }

            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$surface => $name,)*
                }
            }

            /// What sound meets in a wall of it.
            pub fn stuff(self) -> Stuff {
                match self {
                    $(Self::$surface => Stuff::$stuff,)*
                }
            }
        }
    };
}

surfaces! {
    /// Nobody said.
    #[default]
    Default, "default", UNKNOWN;
    Concrete, "concrete", CONCRETE;
    Stone, "stone", STONE;
    Dirt, "dirt", EARTH;
    Sand, "sand", SAND;
    Grass, "grass", GRASS;
    Wood, "wood", WOOD;
    Metal, "metal", METAL;
    Glass, "glass", GLASS;
    Plastic, "plastic", PLASTIC;
    Rubber, "rubber", RUBBER;
    Ice, "ice", ICE;
    Cloth, "cloth", CLOTH;
    Flesh, "flesh", FLESH;
    Asphalt, "asphalt", ASPHALT;
    Gravel, "gravel", GRAVEL;
    Mud, "mud", MUD;
    Snow, "snow", SNOW;
}
