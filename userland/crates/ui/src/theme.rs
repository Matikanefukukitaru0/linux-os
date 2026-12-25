//! Colours. Every colour on screen comes from here.

use crate::canvas::{rgb, rgba, Color};
use candor_core::why::Level;

pub struct Theme {
    pub dark: bool,
    /// Window background.
    pub back: Color,
    /// Cards, lists and fields.
    pub card: Color,
    pub hover: Color,
    pub press: Color,
    pub line: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    pub on_accent: Color,
    /// Selection and other quiet uses of the accent.
    pub soft: Color,
    pub good: Color,
    pub busy: Color,
    pub trouble: Color,
    pub good_soft: Color,
    pub busy_soft: Color,
    pub trouble_soft: Color,
    pub title: Color,
    pub title_idle: Color,
}

pub static LIGHT: Theme = Theme {
    dark: false,
    back: rgb(0xF3F5F9),
    card: rgb(0xFFFFFF),
    hover: rgba(0x2A4678, 20),
    press: rgba(0x2A4678, 40),
    line: rgb(0xD3DAE5),
    text: rgb(0x18212F),
    dim: rgb(0x566275),
    accent: rgb(0x2C57C9),
    on_accent: rgb(0xFFFFFF),
    soft: rgb(0xDCE6FB),
    good: rgb(0x1B7F4F),
    busy: rgb(0x9A6100),
    trouble: rgb(0xBF3419),
    good_soft: rgb(0xDDF3E7),
    busy_soft: rgb(0xFCEDCB),
    trouble_soft: rgb(0xFBE1DA),
    title: rgb(0xE3E9F4),
    title_idle: rgb(0xEEF1F6),
};

pub static DARK: Theme = Theme {
    dark: true,
    back: rgb(0x1A202B),
    card: rgb(0x232B39),
    hover: rgba(0xB4CAFF, 22),
    press: rgba(0xB4CAFF, 44),
    line: rgb(0x3A4558),
    text: rgb(0xE9EDF4),
    dim: rgb(0xA0ADC0),
    accent: rgb(0x7DA2FF),
    on_accent: rgb(0x0F1626),
    soft: rgb(0x2D3F69),
    good: rgb(0x6CD39D),
    busy: rgb(0xF2BE5C),
    trouble: rgb(0xFF8F74),
    good_soft: rgb(0x1F3D31),
    busy_soft: rgb(0x43361A),
    trouble_soft: rgb(0x4A2A22),
    title: rgb(0x2B3547),
    title_idle: rgb(0x212937),
};

pub fn theme(dark: bool) -> &'static Theme {
    if dark {
        &DARK
    } else {
        &LIGHT
    }
}

impl Theme {
    pub fn level(&self, l: Level) -> Color {
        match l {
            Level::Good => self.good,
            Level::Busy => self.busy,
            Level::Trouble => self.trouble,
        }
    }
    pub fn level_soft(&self, l: Level) -> Color {
        match l {
            Level::Good => self.good_soft,
            Level::Busy => self.busy_soft,
            Level::Trouble => self.trouble_soft,
        }
    }
}

/// The desktop's own bars, dark in both themes.
pub mod bar {
    use super::*;
    pub const BACK: Color = rgb(0x141B29);
    pub const EDGE: Color = rgb(0x2A3448);
    pub const TEXT: Color = rgb(0xF0F3F8);
    pub const DIM: Color = rgb(0xA3AFC2);
    pub const HOVER: Color = rgba(0xC8D8FF, 28);
    pub const ACTIVE: Color = rgba(0xC8D8FF, 46);
    pub const ACCENT: Color = rgb(0x7DA2FF);
    pub const GOOD: Color = rgb(0x5FCB93);
    pub const BUSY: Color = rgb(0xF2B84B);
    pub const TROUBLE: Color = rgb(0xFF7F61);
    pub fn level(l: Level) -> Color {
        match l {
            Level::Good => GOOD,
            Level::Busy => BUSY,
            Level::Trouble => TROUBLE,
        }
    }
}
