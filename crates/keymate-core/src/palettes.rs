//! Cursor colour palettes and WCAG contrast helpers (port of `ColorPalettes` and the dashboard's contrast note).
use crate::error::{Error, Result};
use crate::model::{is_hex_color, KeyMateConfig, UserProfile};

/// The default palette (`KeyMateConfig.DefaultColors`).
pub const STANDARD: [&str; 6] = KeyMateConfig::DEFAULT_COLORS;
/// Each colour has ≥4.5:1 contrast against white; with a white outline it stays visible on dark backgrounds.
pub const HIGH_CONTRAST: [&str; 6] = [
    "#0040C0", "#006B3C", "#6A1B9A", "#A33F00", "#A3004F", "#005F70",
];
/// Okabe–Ito colour-blind-safe palette.
pub const COLOR_BLIND_SAFE: [&str; 6] = [
    "#0072B2", "#009E73", "#CC79A7", "#E69F00", "#56B4E9", "#D55E00",
];
/// Swatches offered by the dashboard's user page (`Pages.cs` `Swatches`).
pub const SWATCHES: [&str; 8] = [
    "#2563EB", "#DC2626", "#059669", "#D97706", "#7C3AED", "#DB2777", "#0891B2", "#4B5563",
];
/// Palette sets shown in the colour picker: (name, colours).
pub const COLOR_SETS: [(&str, &[&str]); 3] = [
    ("Standard", &SWATCHES),
    ("High contrast", &HIGH_CONTRAST),
    ("Colour-blind safe", &COLOR_BLIND_SAFE),
];

/// Parses `#RRGGBB` into (r, g, b).
pub fn parse_rgb(hex: &str) -> Result<(u8, u8, u8)> {
    if !is_hex_color(hex) {
        return Err(Error::argument("Expected #RRGGBB. (Parameter 'hex')"));
    }
    let v = u32::from_str_radix(&hex[1..7], 16)
        .map_err(|_| Error::argument("Expected #RRGGBB. (Parameter 'hex')"))?;
    Ok(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// WCAG 2.x relative luminance.
pub fn relative_luminance(hex: &str) -> Result<f64> {
    let (r, g, b) = parse_rgb(hex)?;
    let channel = |v: u8| {
        let c = f64::from(v) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Ok(0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b))
}

/// WCAG contrast ratio (1–21).
pub fn contrast_ratio(a: &str, b: &str) -> Result<f64> {
    let la = relative_luminance(a)?;
    let lb = relative_luminance(b)?;
    Ok((la.max(lb) + 0.05) / (la.min(lb) + 0.05))
}

/// First palette colour not used by any profile; cycles when all are taken. `palette` defaults to [`STANDARD`].
pub fn next_color<'a>(
    profiles: impl IntoIterator<Item = &'a UserProfile>,
    palette: Option<&[&'static str]>,
) -> &'static str {
    let palette = palette.filter(|p| !p.is_empty()).unwrap_or(&STANDARD);
    let mut used: Vec<String> = Vec::new();
    for p in profiles {
        let c = p.color.to_ascii_uppercase();
        if !used.contains(&c) {
            used.push(c);
        }
    }
    palette
        .iter()
        .find(|c| !used.contains(&c.to_ascii_uppercase()))
        .copied()
        .unwrap_or(palette[used.len() % palette.len()])
}

/// Euclidean RGB distance.
pub fn rgb_distance(a: &str, b: &str) -> Result<f64> {
    let (x, y) = (parse_rgb(a)?, parse_rgb(b)?);
    let d = |p: u8, q: u8| (f64::from(p) - f64::from(q)).powi(2);
    Ok((d(x.0, y.0) + d(x.1, y.1) + d(x.2, y.2)).sqrt())
}

/// Background of light windows used for the contrast note.
pub const LIGHT_BACKGROUND: &str = "#FFFFFF";
/// Background of dark windows used for the contrast note.
pub const DARK_BACKGROUND: &str = "#1B1C20";

/// The dashboard's WCAG non-text contrast note (3:1 against light and dark desktops) plus a warning when another
/// person's colour is nearly identical (`ContrastNote`).
pub fn contrast_note(color: &str, user_id: &str, profiles: &[UserProfile]) -> String {
    let (Ok(on_light), Ok(on_dark)) = (
        contrast_ratio(color, LIGHT_BACKGROUND),
        contrast_ratio(color, DARK_BACKGROUND),
    ) else {
        return "Not a valid color.".into();
    };
    let similar = profiles.iter().filter(|o| o.id != user_id).find(|o| {
        matches!((contrast_ratio(&o.color, color), rgb_distance(&o.color, color)), (Ok(r), Ok(d)) if r < 1.15 && d < 60.0)
    });
    let mut text = if on_light < 3.0 {
        format!("Low contrast on light windows ({on_light:.1}:1; WCAG asks for 3:1). Pick a darker color for visibility.")
    } else if on_dark < 3.0 {
        format!("Low contrast on dark windows ({on_dark:.1}:1; WCAG asks for 3:1). Pick a lighter color for visibility.")
    } else {
        format!(
            "Contrast {on_light:.1}:1 on light and {on_dark:.1}:1 on dark windows (WCAG 3:1 met)."
        )
    };
    if let Some(s) = similar {
        text = format!("Very similar to {}'s color. {text}", s.display_name);
    }
    text
}
