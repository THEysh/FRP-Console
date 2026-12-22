use gpui_kit::{Hsla, hsla, rgb};

/// Argus 风格深炭黑 / 极简浅色设计令牌
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_alt: Hsla,
    pub elevated: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub cyan: Hsla,
    pub violet: Hsla,
    pub amber: Hsla,
    pub emerald: Hsla,
    pub rose: Hsla,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            canvas: rgb(0x0f1013).into(),
            surface: rgb(0x15171c).into(),
            surface_alt: rgb(0x181a20).into(),
            elevated: rgb(0x1e2129).into(),
            hover: rgb(0x232731).into(),
            border: rgb(0x262a34).into(),
            border_subtle: rgb(0x1d2028).into(),
            text: rgb(0xeceef3).into(),
            text_secondary: rgb(0xb0b6c6).into(),
            text_muted: rgb(0x757c8e).into(),
            cyan: hsla(199.0 / 360.0, 0.90, 0.60, 1.0),
            violet: hsla(258.0 / 360.0, 0.85, 0.72, 1.0),
            amber: hsla(38.0 / 360.0, 0.92, 0.56, 1.0),
            emerald: hsla(152.0 / 360.0, 0.72, 0.52, 1.0),
            rose: hsla(350.0 / 360.0, 0.85, 0.64, 1.0),
        }
    }

    pub fn light() -> Self {
        Self {
            canvas: rgb(0xf4f5f8).into(),
            surface: rgb(0xffffff).into(),
            surface_alt: rgb(0xf8f9fb).into(),
            elevated: rgb(0xf0f2f6).into(),
            hover: rgb(0xe8ebf2).into(),
            border: rgb(0xdde1ea).into(),
            border_subtle: rgb(0xeaecef).into(),
            text: rgb(0x17191f).into(),
            text_secondary: rgb(0x4a5060).into(),
            text_muted: rgb(0x7b8294).into(),
            cyan: hsla(201.0 / 360.0, 0.88, 0.44, 1.0),
            violet: hsla(258.0 / 360.0, 0.72, 0.54, 1.0),
            amber: hsla(34.0 / 360.0, 0.90, 0.45, 1.0),
            emerald: hsla(152.0 / 360.0, 0.70, 0.36, 1.0),
            rose: hsla(350.0 / 360.0, 0.78, 0.50, 1.0),
        }
    }

    pub fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }
}
