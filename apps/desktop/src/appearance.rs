use std::io;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Theme {
    #[default]
    Verde,
    Naranja,
    Azul,
    Rojo,
    Cristal,
    Claro,
    Violeta,
    Cafe,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: u32,
    pub surface: u32,
    pub raised: u32,
    pub border: u32,
    pub accent: u32,
    pub selection: u32,
    pub text: u32,
    pub muted: u32,
    pub light: bool,
    pub gradient: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Appearance {
    pub theme: Theme,
    pub accent: Option<u32>,
}

impl Theme {
    pub const ALL: [Self; 8] = [
        Self::Verde,
        Self::Naranja,
        Self::Azul,
        Self::Rojo,
        Self::Cristal,
        Self::Claro,
        Self::Violeta,
        Self::Cafe,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Verde => "Menta Nocturna",
            Self::Naranja => "Mandarina Solar",
            Self::Azul => "Órbita Azul",
            Self::Rojo => "Cereza Láser",
            Self::Cristal => "Cristal Ártico",
            Self::Claro => "Papel Lunar",
            Self::Violeta => "Uva Cósmica",
            Self::Cafe => "Café de Medianoche",
        }
    }

    pub fn palette(self) -> Palette {
        let (background, surface, raised, border, accent, selection) = match self {
            Self::Verde => (0x131820, 0x191f29, 0x252e3b, 0x344458, 0x85dfc4, 0x24473f),
            Self::Naranja => (0x1d1714, 0x271d19, 0x392923, 0x574034, 0xffb274, 0x503523),
            Self::Azul => (0x111929, 0x172237, 0x21304b, 0x384e72, 0x9bc6ff, 0x28456b),
            Self::Rojo => (0x1e151c, 0x2b1c25, 0x3b2634, 0x593a4d, 0xff9cae, 0x542d40),
            Self::Cristal => (0x152336, 0x1d2e43, 0x2a3d58, 0x4b6586, 0xb6e0ff, 0x2e4867),
            Self::Claro => (0xf3f6fa, 0xe6edf6, 0xdce5f1, 0xb4c2d5, 0x164a83, 0xc6daf7),
            Self::Violeta => (0x1a1529, 0x262039, 0x35274c, 0x533e71, 0xd5b6ff, 0x4c3467),
            Self::Cafe => (0x211b16, 0x2b241c, 0x3e3224, 0x60503c, 0xe7c98e, 0x524128),
        };
        let light = self == Self::Claro;
        Palette {
            background,
            surface,
            raised,
            border,
            accent,
            selection,
            text: if light { 0x17253a } else { 0xe2ebf6 },
            muted: if light { 0x475871 } else { 0xafbfd3 },
            light,
            gradient: (self == Self::Cristal).then_some(0x242340),
        }
    }
}

impl Appearance {
    pub fn load() -> Self {
        mmaeterm_core::workspace::read_appearance()
            .ok()
            .as_deref()
            .map(Self::parse)
            .unwrap_or_default()
    }

    pub fn parse(value: &str) -> Self {
        let (name, accent) = value.trim().split_once('|').unwrap_or((value.trim(), ""));
        let Some(theme) = Theme::ALL.into_iter().find(|theme| theme.label() == name) else {
            return Self::default();
        };
        let accent = (accent.len() == 6)
            .then(|| u32::from_str_radix(accent, 16).ok())
            .flatten();
        Self { theme, accent }
    }

    pub fn save(self) -> io::Result<()> {
        mmaeterm_core::workspace::save_appearance(&self.encode())
    }

    pub fn encode(self) -> String {
        let name = self.theme.label();
        if let Some(accent) = self.accent {
            format!("{name}|{accent:06x}")
        } else {
            name.into()
        }
    }

    pub fn palette(self) -> Palette {
        let mut palette = self.theme.palette();
        if let Some(accent) = self.accent {
            palette.accent = (0..=16)
                .map(|step| mix(accent, palette.text, step, 16))
                .find(|&candidate| {
                    [
                        palette.background,
                        palette.surface,
                        palette.selection,
                        palette.raised,
                        palette.gradient.unwrap_or(palette.background),
                    ]
                    .into_iter()
                    .all(|background| contrast(candidate, background) >= 4.5)
                })
                .unwrap_or(palette.text);
        }
        palette
    }
}

pub fn mix(from: u32, to: u32, step: usize, total: usize) -> u32 {
    let channel = |shift| {
        (((from >> shift & 255u32) as usize * (total - step)
            + (to >> shift & 255u32) as usize * step)
            / total) as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

fn contrast(first: u32, second: u32) -> f64 {
    let luminance = |color: u32| {
        let channel = |shift| {
            let value = f64::from((color >> shift) & 255u32) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    };
    let (a, b) = (luminance(first), luminance(second));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_and_custom_accents_keep_text_legible() {
        for theme in Theme::ALL {
            for accent in [None, Some(0), Some(0xffffff), Some(0x147949)] {
                let palette = Appearance { theme, accent }.palette();
                for background in [
                    palette.background,
                    palette.surface,
                    palette.selection,
                    palette.raised,
                ] {
                    assert!(contrast(palette.text, background) >= 4.5, "{theme:?}");
                    assert!(contrast(palette.muted, background) >= 4.5, "{theme:?}");
                    assert!(contrast(palette.accent, background) >= 4.5, "{theme:?}");
                }
            }
        }
        assert_eq!(
            Appearance::parse("Mandarina Solar|b88209"),
            Appearance {
                theme: Theme::Naranja,
                accent: Some(0xb88209)
            }
        );
        assert_eq!(Appearance::parse("Cristal Ártico|oops").accent, None);
    }
}
