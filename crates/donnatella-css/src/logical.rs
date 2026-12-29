//! Physical mappings for logical box sizes, margins, padding and borders.

use crate::borders;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum PhysicalSide {
    Top,
    Right,
    Bottom,
    Left,
}

impl PhysicalSide {
    fn margin(self) -> &'static str {
        match self {
            Self::Top => "margin-top",
            Self::Right => "margin-right",
            Self::Bottom => "margin-bottom",
            Self::Left => "margin-left",
        }
    }

    fn padding(self) -> &'static str {
        match self {
            Self::Top => "padding-top",
            Self::Right => "padding-right",
            Self::Bottom => "padding-bottom",
            Self::Left => "padding-left",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Axes {
    block: [PhysicalSide; 2],
    inline: [PhysicalSide; 2],
    vertical: bool,
}

impl Axes {
    pub(crate) fn new(writing_mode: &str, direction: &str) -> Self {
        use PhysicalSide::{Bottom, Left, Right, Top};
        let (block, mut inline, vertical) = match writing_mode {
            "vertical-rl" | "sideways-rl" => ([Right, Left], [Top, Bottom], true),
            "vertical-lr" => ([Left, Right], [Top, Bottom], true),
            "sideways-lr" => ([Left, Right], [Bottom, Top], true),
            _ => ([Top, Bottom], [Left, Right], false),
        };
        if direction.eq_ignore_ascii_case("rtl") {
            inline.reverse();
        }
        Self { block, inline, vertical }
    }

    pub(crate) fn inline_start(self) -> PhysicalSide {
        self.inline[0]
    }

    pub(crate) fn physical(self, name: &str) -> Option<&'static str> {
        if let Some((side, kind)) = borders::logical_longhand(name) {
            let sides = [self.block[0], self.block[1], self.inline[0], self.inline[1]];
            return Some(borders::physical_longhand(sides[side] as usize, kind));
        }
        let horizontal = !self.vertical;
        Some(match name {
            "inset-block-start" => crate::inset::PHYSICAL[self.block[0] as usize],
            "inset-block-end" => crate::inset::PHYSICAL[self.block[1] as usize],
            "inset-inline-start" => crate::inset::PHYSICAL[self.inline[0] as usize],
            "inset-inline-end" => crate::inset::PHYSICAL[self.inline[1] as usize],
            "margin-block-start" => self.block[0].margin(),
            "margin-block-end" => self.block[1].margin(),
            "margin-inline-start" => self.inline[0].margin(),
            "margin-inline-end" => self.inline[1].margin(),
            "padding-block-start" => self.block[0].padding(),
            "padding-block-end" => self.block[1].padding(),
            "padding-inline-start" => self.inline[0].padding(),
            "padding-inline-end" => self.inline[1].padding(),
            "overscroll-behavior-block" if horizontal => "overscroll-behavior-y",
            "overscroll-behavior-block" => "overscroll-behavior-x",
            "overscroll-behavior-inline" if horizontal => "overscroll-behavior-x",
            "overscroll-behavior-inline" => "overscroll-behavior-y",
            "block-size" if horizontal => "height",
            "block-size" => "width",
            "inline-size" if horizontal => "width",
            "inline-size" => "height",
            "min-block-size" if horizontal => "min-height",
            "min-block-size" => "min-width",
            "min-inline-size" if horizontal => "min-width",
            "min-inline-size" => "min-height",
            "max-block-size" if horizontal => "max-height",
            "max-block-size" => "max-width",
            "max-inline-size" if horizontal => "max-width",
            "max-inline-size" => "max-height",
            _ => return None,
        })
    }
}

pub(crate) const PHYSICAL_BOX_PROPERTIES: [&str; 20] = [
    "width", "height", "min-width", "min-height", "max-width", "max-height",
    "margin-top", "margin-right", "margin-bottom", "margin-left",
    "padding-top", "padding-right", "padding-bottom", "padding-left",
    "overscroll-behavior-x", "overscroll-behavior-y",
    "top", "right", "bottom", "left",
];

pub(crate) fn initial(name: &str) -> &'static str {
    if name.starts_with("margin-") || name.starts_with("padding-") {
        "0px"
    } else if name.starts_with("max-") {
        "none"
    } else {
        "auto"
    }
}

/// Whether a name is a logical longhand the cascade maps to a physical property.
pub fn is_box_property(name: &str) -> bool {
    Axes::new("horizontal-tb", "ltr").physical(name).is_some()
}
