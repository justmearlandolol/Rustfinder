//! The 7 High Sierra tag colors and their xattr bitmask.
//!
//! Finder stores tags both as a list of labels (`com.apple.metadata:_kMDItemUserTags`)
//! and as a color index. We keep an internal `u8` bitmask (one bit per color) which is
//! portable and trivially serializable into the index. On macOS the daemon additionally
//! mirrors the mask into the native `_kMDItemUserTags` extended attribute.

/// The seven classic macOS tag colors, in Finder's canonical order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TagColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

impl TagColor {
    /// Stable bit position (0..=6) within the tag mask.
    pub fn bit(self) -> u8 {
        match self {
            TagColor::Red => 0,
            TagColor::Orange => 1,
            TagColor::Yellow => 2,
            TagColor::Green => 3,
            TagColor::Blue => 4,
            TagColor::Purple => 5,
            TagColor::Gray => 6,
        }
    }

    /// Bitmask with just this color set.
    pub fn mask(self) -> u8 {
        1u8 << self.bit()
    }

    /// Canonical Finder label string for the color.
    pub fn label(self) -> &'static str {
        match self {
            TagColor::Red => "Red",
            TagColor::Orange => "Orange",
            TagColor::Yellow => "Yellow",
            TagColor::Green => "Green",
            TagColor::Blue => "Blue",
            TagColor::Purple => "Purple",
            TagColor::Gray => "Gray",
        }
    }

    /// RustFinder accent color used in the UI (hex).
    pub fn hex(self) -> &'static str {
        match self {
            TagColor::Red => "#CE422B",     // Rust orange (red slot uses brand accent)
            TagColor::Orange => "#EE8E2D",
            TagColor::Yellow => "#ECC929",
            TagColor::Green => "#46BA46",
            TagColor::Blue => "#0A84FF",    // macOS system blue
            TagColor::Purple => "#9B59E3",
            TagColor::Gray => "#8E8E93",
        }
    }

    /// Parse from the Finder label string.
    pub fn from_label(s: &str) -> Option<TagColor> {
        match s {
            "Red" => Some(TagColor::Red),
            "Orange" => Some(TagColor::Orange),
            "Yellow" => Some(TagColor::Yellow),
            "Green" => Some(TagColor::Green),
            "Blue" => Some(TagColor::Blue),
            "Purple" => Some(TagColor::Purple),
            "Gray" => Some(TagColor::Gray),
            _ => None,
        }
    }

    /// Enumerate all seven colors.
    pub fn all() -> [TagColor; 7] {
        [
            TagColor::Red,
            TagColor::Orange,
            TagColor::Yellow,
            TagColor::Green,
            TagColor::Blue,
            TagColor::Purple,
            TagColor::Gray,
        ]
    }
}

/// A set of tag colors, backed by a 7-bit mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TagSet(u8);

impl TagSet {
    pub const EMPTY: TagSet = TagSet(0);

    pub fn new() -> Self {
        TagSet(0)
    }

    pub fn from_mask(mask: u8) -> Self {
        TagSet(mask & 0b0111_1111)
    }

    pub fn mask(self) -> u8 {
        self.0
    }

    pub fn insert(&mut self, c: TagColor) {
        self.0 |= c.mask();
    }

    pub fn remove(&mut self, c: TagColor) {
        self.0 &= !c.mask();
    }

    pub fn contains(self, c: TagColor) -> bool {
        (self.0 & c.mask()) != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = TagColor> {
        TagColor::all().into_iter().filter(move |c| self.contains(*c))
    }
}

impl std::fmt::Display for TagSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let labels: Vec<&str> = self.iter().map(|c| c.label()).collect();
        f.write_str(&labels.join(", "))
    }
}
