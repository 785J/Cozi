//! Cozi's shared light and dark palette values.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemeTokens {
    pub luminous: u32,
    pub bg_canvas: u32,
    pub bg_surface: u32,
    pub bg_elevated: u32,
    pub border_subtle: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub accent_primary: u32,
    pub accent_hover: u32,
    pub accent_deep: u32,
    pub accent_warm: u32,
}

impl ThemeTokens {
    pub const fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                luminous: 0xC8DFFF,
                bg_canvas: 0x101010,
                bg_surface: 0x191919,
                bg_elevated: 0x262626,
                border_subtle: 0x383838,
                text_primary: 0xF5F5F5,
                text_secondary: 0xB0B0B0,
                accent_primary: 0xF0F0F0,
                accent_hover: 0xFFFFFF,
                accent_deep: 0x292929,
                accent_warm: 0xC4C4C4,
            }
        } else {
            Self {
                luminous: 0x7396C5,
                bg_canvas: 0xDDDBD6,
                bg_surface: 0xE7E5E0,
                bg_elevated: 0xD1CFC9,
                border_subtle: 0xBDBBB5,
                text_primary: 0x191919,
                text_secondary: 0x51504C,
                accent_primary: 0x171717,
                accent_hover: 0x000000,
                accent_deep: 0xE5E5E5,
                accent_warm: 0x555555,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ThemeTokens;

    #[test]
    fn token_palettes_preserve_existing_design_values() {
        let dark = ThemeTokens::for_mode(true);
        assert_eq!(dark.bg_canvas, 0x101010);
        assert_eq!(dark.text_secondary, 0xB0B0B0);

        let light = ThemeTokens::for_mode(false);
        assert_eq!(light.bg_canvas, 0xDDDBD6);
        assert_eq!(light.text_secondary, 0x51504C);
    }
}
