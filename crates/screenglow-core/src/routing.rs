//! Target expressions for audio routes, events and the manual override.
//!
//! A route is `target|mask`. Targets are `All` (or empty), `Disabled`, `Physical`,
//! `Virtual`, `group:Name`, `tag:Name`, `region:X,Y,Z,radius`, `device:IdOrName`, or a bare
//! light id or name.

use crate::masks::MaskSpec;
use crate::model::Light;

/// A parsed target expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Every light.
    All,
    /// No light.
    Disabled,
    /// Lights with a physical device.
    Physical,
    /// Virtual emitters.
    Virtual,
    /// Lights in a group (exact name).
    Group(String),
    /// Lights carrying a tag.
    Tag(String),
    /// Lights whose anchor lies within a sphere.
    Region {
        /// Sphere center.
        center: [f64; 3],
        /// Sphere radius.
        radius: f64,
    },
    /// A malformed region, which matches nothing.
    InvalidRegion,
    /// A light by id or name.
    Light(String),
}

impl Target {
    /// Parses a target expression.
    pub fn parse(rule: &str) -> Self {
        match rule {
            "" | "All" => return Target::All,
            "Disabled" => return Target::Disabled,
            "Physical" => return Target::Physical,
            "Virtual" => return Target::Virtual,
            _ => {}
        }
        let (key, name) = rule.split_once(':').unwrap_or((rule, ""));
        match key {
            "group" => Target::Group(name.to_owned()),
            "tag" => Target::Tag(name.to_owned()),
            "region" => parse_region(name),
            "device" => Target::Light(name.to_owned()),
            _ => Target::Light(rule.to_owned()),
        }
    }

    /// Whether the target selects `light`.
    pub fn matches(&self, light: &Light) -> bool {
        match self {
            Target::All => true,
            Target::Disabled | Target::InvalidRegion => false,
            Target::Physical => light.is_physical(),
            Target::Virtual => !light.is_physical(),
            Target::Group(group) => light.group == *group,
            Target::Tag(tag) => light.tag_list().any(|item| item == tag),
            Target::Region { center, radius } => {
                (light.x - center[0]).powi(2) + (light.y - center[1]).powi(2) + (light.z - center[2]).powi(2)
                    <= radius.powi(2)
            }
            Target::Light(name) => light.id.as_str() == name || light.name == *name,
        }
    }
}

fn parse_region(values: &str) -> Target {
    let parsed: Option<Vec<f64>> = values
        .split(',')
        .map(|value| value.trim().parse::<f64>().ok())
        .collect();
    match parsed.as_deref() {
        Some(&[x, y, z, radius]) => Target::Region {
            center: [x, y, z],
            radius,
        },
        _ => Target::InvalidRegion,
    }
}

/// A route split at the first `|` into a target and a mask (default `All`).
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    /// The target text, trimmed.
    pub target_text: String,
    /// The mask text, trimmed, `All` when absent.
    pub mask_text: String,
    /// Parsed target.
    pub target: Target,
    /// Parsed mask.
    pub mask: MaskSpec,
}

impl Route {
    /// Parses `target|mask`.
    pub fn parse(rule: &str) -> Self {
        let (target, mask) = rule.split_once('|').unwrap_or((rule, ""));
        let target_text = target.trim().to_owned();
        let mask_text = match mask.trim() {
            "" => "All".to_owned(),
            text => text.to_owned(),
        };
        Self {
            target: Target::parse(&target_text),
            mask: MaskSpec::parse(&mask_text),
            target_text,
            mask_text,
        }
    }

    /// Whether the route disables audio entirely.
    pub fn is_disabled(&self) -> bool {
        self.target == Target::Disabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_split_and_match_like_the_reference() {
        let mut light = Light::new("physical", "Physical", 1.0, 1.0);
        light.group = "desk".into();
        light.tags = "primary, tall".into();
        assert!(Target::parse("region:1,1,0,1").matches(&light));
        assert!(Target::parse("tag:tall").matches(&light));
        assert!(!Target::parse("tag: tall").matches(&light));
        assert!(Target::parse("device:Physical").matches(&light));
        assert!(Target::parse("physical").matches(&light));
        assert!(!Target::parse("region:1,1,0").matches(&light));
        let route = Route::parse("group:desk|pixels:8,9");
        assert_eq!(
            (route.target_text.as_str(), route.mask_text.as_str()),
            ("group:desk", "pixels:8,9")
        );
        assert_eq!(Route::parse(" Disabled ").mask_text, "All");
    }
}
