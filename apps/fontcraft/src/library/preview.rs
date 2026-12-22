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

    /// Shows the style `face`, at its own values: the axes moved on another style are put back.
    pub fn pick(&mut self, face: FaceId) {
        if self.face.replace(face) != Some(face) {
            self.coords.clear();
        }
    }

    /// The axes the user moved on the style `face` of `family`: those of `shown`, the style the
    /// preview shows. None for any other.
    pub fn moved(&self, family: &FamilyKey, face: FaceId, shown: FaceId) -> Option<&BTreeMap<Tag, f32>> {
        (self.is_for(family) && shown == face).then_some(&self.coords)
    }
}

/// `value` of an axis as a style sheet and a printed sheet write it: with at most two decimals, and
/// no mark between its thousands.
pub fn axis_text(value: f32) -> String {
    // Adding zero turns a negative zero into zero.
    ((value * 100.0).round() / 100.0 + 0.0).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The moved axes belong to the style they were moved on, the family's sample face until one is
    /// picked; picking the style shown keeps them.
    #[test]
    fn a_picked_style_starts_at_its_own_values() {
        let moved = BTreeMap::from([(*b"wght", 650.0)]);
        let mut preview = Preview { coords: moved.clone(), ..Preview::default() };
        preview.pick(FaceId(1));
        assert!(preview.coords.is_empty(), "the first pick leaves the sample face's axes");
        preview.coords = moved.clone();
        preview.pick(FaceId(1));
        assert_eq!(preview.coords, moved, "the same style again keeps them");
        preview.pick(FaceId(2));
        assert!(preview.coords.is_empty() && preview.face == Some(FaceId(2)), "another style is at its own values");
    }
}
