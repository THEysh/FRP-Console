use gpui_kit::{Hsla, hsla, rgb};

/// Argus 风格 4 级中性炭黑 / 极简浅色设计令牌（拉升表面层次与正文对比度）
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_alt: Hsla,
    pub elevated: Hsla,
    pub hover: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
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
            canvas: rgb(0x131417).into(),
            surface: rgb(0x1b1c20).into(),
            surface_alt: rgb(0x22242a).into(),
            elevated: rgb(0x282b33).into(),
            hover: rgb(0x2e323c).into(),
            border: rgb(0x2f333e).into(),
            border_strong: rgb(0x414654).into(),
            border_subtle: rgb(0x23252d).into(),
            text: rgb(0xf2f4f8).into(),
            text_secondary: rgb(0xa8aebc).into(),
            text_muted: rgb(0x747b8c).into(),
            cyan: hsla(199.0 / 360.0, 0.90, 0.62, 1.0),
            violet: hsla(258.0 / 360.0, 0.85, 0.72, 1.0),
            amber: hsla(38.0 / 360.0, 0.92, 0.58, 1.0),
            emerald: hsla(152.0 / 360.0, 0.72, 0.54, 1.0),
            rose: hsla(350.0 / 360.0, 0.85, 0.66, 1.0),
        }
    }

    pub fn light() -> Self {
        Self {
            canvas: rgb(0xf3f4f7).into(),
            surface: rgb(0xffffff).into(),
            surface_alt: rgb(0xf7f8fb).into(),
            elevated: rgb(0xedeff5).into(),
            hover: rgb(0xe4e8f0).into(),
            border: rgb(0xd8dde8).into(),
            border_strong: rgb(0xbcc4d6).into(),
            border_subtle: rgb(0xe8ebf2).into(),
            text: rgb(0x16181e).into(),
            text_secondary: rgb(0x4a5060).into(),
            text_muted: rgb(0x7a8194).into(),
            cyan: hsla(201.0 / 360.0, 0.88, 0.42, 1.0),
            violet: hsla(258.0 / 360.0, 0.72, 0.54, 1.0),
            amber: hsla(34.0 / 360.0, 0.90, 0.44, 1.0),
            emerald: hsla(152.0 / 360.0, 0.70, 0.35, 1.0),
            rose: hsla(350.0 / 360.0, 0.78, 0.48, 1.0),
        }
    }

    pub fn for_mode(dark: bool) -> Self {
        if dark { Self::dark() } else { Self::light() }
    }
}
