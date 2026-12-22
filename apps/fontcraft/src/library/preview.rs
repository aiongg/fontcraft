//! What the details pane's preview tabs share for the family they show: the style chosen, the
//! variation coordinates and the enabled OpenType features. It lives in the session, is not saved,
//! and starts over when the pane shows another family.

use std::collections::BTreeMap;

use craft_font_library::{FaceId, FamilyKey};

/// A four-byte OpenType tag, such as an axis (`wght`) or a feature (`liga`).
pub type Tag = [u8; 4];

/// The preview choices for one family.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preview {
    /// The family the choices are for.
    family: Option<FamilyKey>,
    /// The style shown; none until the user picks one, which shows the family's sample face.
    pub face: Option<FaceId>,
    /// The variation coordinate of each axis the user moved.
    pub coords: BTreeMap<Tag, f32>,
    /// The features turned on, each with its value (1 for on).
    pub features: BTreeMap<Tag, u32>,
}

impl Preview {
    /// Whether the choices are for `family`.
    pub fn is_for(&self, family: &FamilyKey) -> bool {
        self.family.as_ref() == Some(family)
    }

    /// Makes the state the family's: it is reset when `family` is not the one it was for.
    pub fn of(&mut self, family: &FamilyKey) -> &mut Preview {
        if !self.is_for(family) {
            *self = Preview { family: Some(family.clone()), ..Preview::default() };
        }
        self
    }

    /// The axes the user moved on the style `face` of `family`: those of the style the preview
    /// shows, which is the family's `sample` face until the user picks one. None for any other.
    pub fn moved(&self, family: &FamilyKey, face: FaceId, sample: FaceId) -> Option<&BTreeMap<Tag, f32>> {
        (self.family.as_ref() == Some(family) && self.face.unwrap_or(sample) == face).then_some(&self.coords)
    }
}
