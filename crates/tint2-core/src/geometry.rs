//! Integer geometry and border-side bitmasks used by layout and rendering.

/// An integer rectangle in screen/panel coordinates.
///
/// [`Rect::right`] and [`Rect::bottom`] are the inclusive far edges
/// (`x + width - 1`), so a width of 10 covers x offsets 0 through 9.
///
/// Task 11 note: C `area_is_under_mouse` tests `x <= posx + width`, which is
/// one pixel past [`Rect::right`]. Do not reuse these accessors for that hit
/// test without accounting for the extra pixel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    /// Inclusive right edge.
    pub fn right(&self) -> i32 {
        self.x + self.width - 1
    }

    /// Inclusive bottom edge.
    pub fn bottom(&self) -> i32 {
        self.y + self.height - 1
    }

    /// Whether the pixel `(x, y)` lies inside the rectangle, edges included.
    pub fn contains_inclusive(&self, x: i32, y: i32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    /// Whether two rectangles share at least one pixel.
    pub fn intersects(&self, other: &Rect) -> bool {
        self.width > 0
            && self.height > 0
            && other.width > 0
            && other.height > 0
            && self.x <= other.right()
            && other.x <= self.right()
            && self.y <= other.bottom()
            && other.y <= self.bottom()
    }
}

/// A bitmask of border sides, using the same bit values as C `BORDER_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BorderSides(u8);

impl BorderSides {
    pub const TOP: BorderSides = BorderSides(1 << 0);
    pub const BOTTOM: BorderSides = BorderSides(1 << 1);
    pub const LEFT: BorderSides = BorderSides(1 << 2);
    pub const RIGHT: BorderSides = BorderSides(1 << 3);
    pub const ALL: BorderSides = BorderSides(0b1111);

    /// Whether every side in `other` is also present in `self`.
    pub fn contains(self, other: BorderSides) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no side is selected.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Parses the `border_sides` letters `l`, `r`, `t`, `b` (case-insensitive).
    ///
    /// Unknown characters, including separators, are ignored.
    pub fn from_letters(s: &str) -> Self {
        let mut bits = 0;
        for byte in s.bytes() {
            bits |= match byte.to_ascii_lowercase() {
                b'l' => Self::LEFT.0,
                b'r' => Self::RIGHT.0,
                b't' => Self::TOP.0,
                b'b' => Self::BOTTOM.0,
                _ => 0,
            };
        }
        Self(bits)
    }
}

impl std::ops::BitOr for BorderSides {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// The border thickness selected by `mask`, mirroring C `bg_border_width`.
///
/// `mask` is an any-bit mask: `width` is returned if `sides` shares at least
/// one bit with `mask` (C's `sides & mask` test), not only when it contains
/// every bit of `mask`.
pub fn border_width(sides: BorderSides, width: i32, mask: BorderSides) -> i32 {
    if sides.0 & mask.0 != 0 { width } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_inclusive_bounds() {
        let r = Rect {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        assert_eq!(r.right(), 39);
        assert_eq!(r.bottom(), 59);
        assert!(r.contains_inclusive(10, 20));
        assert!(r.contains_inclusive(39, 59));
        assert!(!r.contains_inclusive(9, 20));
        assert!(!r.contains_inclusive(40, 59));
        assert!(!r.contains_inclusive(39, 60));

        let empty = Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        assert!(!empty.contains_inclusive(0, 0));
        assert!(!empty.contains_inclusive(-1, -1));
        assert_eq!(empty.right(), -1);
        assert_eq!(empty.bottom(), -1);

        let negative = Rect {
            x: -10,
            y: -10,
            width: 4,
            height: 4,
        };
        assert_eq!(negative.right(), -7);
        assert_eq!(negative.bottom(), -7);
        assert!(negative.contains_inclusive(-10, -10));
        assert!(negative.contains_inclusive(-7, -7));
        assert!(!negative.contains_inclusive(-6, -7));
    }

    #[test]
    fn rect_intersects_inclusive_edges() {
        let a = Rect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        assert!(a.intersects(&a));
        assert!(a.intersects(&Rect {
            x: 9,
            y: 9,
            width: 5,
            height: 5
        }));
        assert!(a.intersects(&Rect {
            x: -5,
            y: -5,
            width: 10,
            height: 10
        }));
        assert!(!a.intersects(&Rect {
            x: 10,
            y: 0,
            width: 5,
            height: 5
        }));
        assert!(!a.intersects(&Rect {
            x: 0,
            y: 10,
            width: 5,
            height: 5
        }));
        assert!(!a.intersects(&Rect {
            x: 100,
            y: 100,
            width: 2,
            height: 2
        }));
        assert!(!a.intersects(&Rect {
            x: 5,
            y: 5,
            width: 0,
            height: 0
        }));
    }

    #[test]
    fn border_side_bits_match_c() {
        assert_eq!(BorderSides::TOP.0, 1 << 0);
        assert_eq!(BorderSides::BOTTOM.0, 1 << 1);
        assert_eq!(BorderSides::LEFT.0, 1 << 2);
        assert_eq!(BorderSides::RIGHT.0, 1 << 3);
        assert_eq!(BorderSides::ALL.0, 0b1111);
        assert_eq!(BorderSides::default(), BorderSides(0));
        assert!(BorderSides::default().is_empty());
        assert!(!BorderSides::ALL.is_empty());
    }

    #[test]
    fn border_sides_parse_letters() {
        assert_eq!(BorderSides::from_letters("lrtb"), BorderSides::ALL);
        assert_eq!(BorderSides::from_letters("LRTB"), BorderSides::ALL);
        assert_eq!(
            BorderSides::from_letters("lr"),
            BorderSides::LEFT | BorderSides::RIGHT
        );
        assert_eq!(
            BorderSides::from_letters("tb"),
            BorderSides::TOP | BorderSides::BOTTOM
        );
        assert_eq!(BorderSides::from_letters("ll"), BorderSides::LEFT);
        assert_eq!(BorderSides::from_letters("x?,"), BorderSides::default());
        assert_eq!(BorderSides::from_letters(""), BorderSides::default());
    }

    #[test]
    fn border_side_containment() {
        assert!(BorderSides::ALL.contains(BorderSides::TOP));
        assert!(BorderSides::ALL.contains(BorderSides::ALL));
        assert!(BorderSides::ALL.contains(BorderSides::default()));
        assert!(!(BorderSides::LEFT | BorderSides::RIGHT).contains(BorderSides::ALL));
        assert!(!BorderSides::LEFT.contains(BorderSides::RIGHT));
        assert!(
            (BorderSides::LEFT | BorderSides::TOP).contains(BorderSides::LEFT | BorderSides::TOP)
        );
    }

    #[test]
    fn border_width_matches_c_mask_test() {
        let sides = BorderSides::LEFT | BorderSides::TOP;
        assert_eq!(border_width(sides, 2, BorderSides::LEFT), 2);
        assert_eq!(border_width(sides, 2, BorderSides::TOP), 2);
        assert_eq!(border_width(sides, 2, BorderSides::RIGHT), 0);
        assert_eq!(border_width(sides, 2, BorderSides::BOTTOM), 0);
        assert_eq!(
            border_width(BorderSides::default(), 2, BorderSides::LEFT),
            0
        );
        assert_eq!(border_width(BorderSides::ALL, 0, BorderSides::LEFT), 0);
    }
}
