use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type, TS)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ModelQuality {
    Auto,
    Low,
    Standard,
    High,
}

impl ModelQuality {
    pub fn resolve(self, title: &str, description: &str) -> Self {
        if self != Self::Auto {
            return self;
        }
        if let Some(size) = longest_side_metres(description) {
            return if size <= 0.5 {
                Self::Low
            } else if size >= 1.5 {
                Self::High
            } else {
                Self::Standard
            };
        }

        // Imports often have no measurements. Use the asset name, excluding
        // story names and model IDs, then fall back to the existing preset.
        let name = title
            .split(['(', '['])
            .next()
            .unwrap_or(title)
            .to_lowercase();
        let words: Vec<_> = name.split(|c: char| !c.is_alphabetic()).collect();
        if words.iter().any(|word| {
            matches!(
                *word,
                "character"
                    | "farmer"
                    | "prisoner"
                    | "policeman"
                    | "sailor"
                    | "man"
                    | "woman"
                    | "person"
                    | "house"
                    | "farmhouse"
                    | "building"
                    | "hut"
                    | "warehouse"
                    | "church"
                    | "boulder"
                    | "pillar"
                    | "monolith"
                    | "chimney"
            )
        }) || name.starts_with("mrs. frye")
            || name.starts_with("standing stone")
        {
            Self::High
        } else if words.iter().any(|word| {
            matches!(
                *word,
                "ring"
                    | "charm"
                    | "tiara"
                    | "pebble"
                    | "rock"
                    | "candle"
                    | "cup"
                    | "saucer"
                    | "teapot"
                    | "bottle"
                    | "tin"
                    | "book"
                    | "tuft"
            )
        }) || matches!(name.trim(), "stone" | "small stone")
        {
            Self::Low
        } else {
            Self::Standard
        }
    }

    pub fn target_faces(self) -> u32 {
        match self {
            Self::Low => 5_000,
            Self::High => 50_000,
            Self::Auto | Self::Standard => 20_000,
        }
    }

    pub fn texture(self) -> (u32, u32) {
        match self {
            Self::High => (1024, 2048),
            _ => (512, 1024),
        }
    }
}

fn longest_side_metres(description: &str) -> Option<f64> {
    // Keep decimal points and separate the multiplication sign used by CSV imports.
    let text = description.to_lowercase().replace('×', " x ");
    let words: Vec<_> = text
        .split(|c: char| !c.is_alphanumeric() && c != '.')
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| !word.is_empty())
        .collect();
    let unit_scale = |unit| match unit {
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => Some(0.001),
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => Some(0.01),
        "m" | "meter" | "meters" | "metre" | "metres" => Some(1.0),
        "inch" | "inches" => Some(0.0254),
        "ft" | "foot" | "feet" => Some(0.3048),
        _ => None,
    };
    let measurement = |index: usize| {
        let word = words[index];
        let end = word.find(char::is_alphabetic).unwrap_or(word.len());
        let (number, unit) = word.split_at(end);
        let (number, scale, start) = if number.is_empty() {
            let start = index.checked_sub(1)?;
            (words[start], unit_scale(unit)?, start)
        } else {
            (number, unit_scale(unit)?, index)
        };
        let mut size: f64 = number.parse().ok()?;
        // In "2 x 0.5 x 0.4 m", the unit applies to all three dimensions.
        for pair in words[..start].rchunks_exact(2) {
            if pair[1] != "x" {
                break;
            }
            let Ok(side) = pair[0].parse() else { break };
            size = size.max(side);
        }
        (size.is_finite() && size > 0.0).then_some(size * scale)
    };
    (0..words.len()).filter_map(measurement).reduce(f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_prefers_written_dimensions_and_uses_the_longest_side() {
        assert_eq!(
            ModelQuality::Auto.resolve("Stone", "Real size 2.4 × 0.8 × 0.7 m."),
            ModelQuality::High
        );
        assert_eq!(
            ModelQuality::Auto.resolve("Model house", "Measures 20cm wide by 30 cm tall."),
            ModelQuality::Low
        );
        assert_eq!(
            ModelQuality::Auto.resolve("Chair", "Real size about 0.9 x 1 x 0.88 m."),
            ModelQuality::Standard
        );
        assert_eq!(
            ModelQuality::Auto.resolve("Seal ring (Witch House)", "Gold."),
            ModelQuality::Low
        );
        assert_eq!(
            ModelQuality::Auto.resolve("Frye farmer with lantern", ""),
            ModelQuality::High
        );
        assert_eq!(
            ModelQuality::High.resolve("Pebble", "2 cm."),
            ModelQuality::High
        );
    }
}
