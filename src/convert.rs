//! The layout's values as Bevy's: [`ToBevy`].
//!
//! The layout lives in petritype-layout, which knows nothing of Bevy, and
//! gives positions as its own [`Point`] and frames as its own [`Bounds`].
//! The orphan rule keeps a `From` impl between those and Bevy's types out of
//! this crate's reach, so the viewer converts where a value arrives.

use bevy::prelude::*;
use petritype_layout::{Bounds, Point};

/// One of the layout's values as Bevy's own type: a [`Point`] becomes a
/// `Vec2` and a [`Bounds`] a `Rect`, with the same coordinates.
///
/// ```
/// # use bevy::prelude::*;
/// use petritype_bevy::{Point, ToBevy};
///
/// assert_eq!(Point::new(1.0, 2.0).to_bevy(), Vec2::new(1.0, 2.0));
/// ```
pub trait ToBevy {
    /// The Bevy type the value becomes.
    type Bevy;

    /// The same value, as the Bevy type.
    fn to_bevy(self) -> Self::Bevy;
}

impl ToBevy for Point {
    type Bevy = Vec2;

    fn to_bevy(self) -> Vec2 {
        Vec2::from_array(self.to_array())
    }
}

impl ToBevy for Bounds {
    type Bevy = Rect;

    fn to_bevy(self) -> Rect {
        Rect {
            min: self.min.to_bevy(),
            max: self.max.to_bevy(),
        }
    }
}
