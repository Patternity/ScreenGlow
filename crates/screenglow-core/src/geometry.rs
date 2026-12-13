//! Universal pixel layouts: local XYZ generators and their placement in the room.
//!
//! The room origin is the upper-left corner of the floor plan; X points right, Y down in
//! the plan and Z up. A layout produces ordered local points that are pitched about local
//! Y, rotated horizontally and translated to the fixture anchor. The index of a point is
//! its hardware index; reversing a layout reverses the order, not the coordinates.

use crate::color::resample;
use crate::model::{Light, Shape, ZoneAxis};

/// One placed light point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zone {
    /// Hardware index in the device frame.
    pub index: usize,
    /// Room X.
    pub x: f64,
    /// Room Y.
    pub y: f64,
    /// Explicit vertical image coordinate of a legacy vertical fixture (0 top, 1 bottom).
    pub image_y: Option<f64>,
    /// Room Z.
    pub z: f64,
}

impl Zone {
    /// The point as an XYZ triple.
    pub fn position(&self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
}

/// A local layout point before placement: XYZ plus an optional legacy image coordinate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPoint {
    /// Local X (along the layout).
    pub x: f64,
    /// Local Y (depth).
    pub y: f64,
    /// Local Z (up).
    pub z: f64,
    /// Legacy vertical image coordinate.
    pub image_y: Option<f64>,
}

impl LocalPoint {
    const fn xyz(x: f64, y: f64, z: f64) -> Self {
        Self {
            x,
            y,
            z,
            image_y: None,
        }
    }
}

/// Generates the ordered local points of a layout for `count` requested points.
///
/// Matrix and non-empty Custom layouts ignore `count` and produce their declared points.
pub fn local_pixels(light: &Light, count: usize) -> Vec<LocalPoint> {
    let width = light.zone_span;
    let height = light.pixel_height;
    let shape = light.shape;
    if shape == Shape::Custom && !light.custom_points.is_empty() {
        return light
            .custom_points
            .iter()
            .map(|point| LocalPoint::xyz(point[0], point[1], point[2]))
            .collect();
    }
    if shape == Shape::SinglePoint || (count == 1 && shape != Shape::PixelMatrix) {
        return vec![LocalPoint::xyz(0.0, 0.0, 0.0)];
    }
    if shape == Shape::PixelMatrix {
        let rows = light.rows;
        let columns = light.columns;
        let column_span = f64::from(columns.saturating_sub(1).max(1));
        let row_span = f64::from(rows.saturating_sub(1).max(1));
        let mut points = Vec::with_capacity(usize::try_from(rows.saturating_mul(columns)).unwrap_or(0));
        for row in 0..rows {
            for column in 0..columns {
                points.push(LocalPoint::xyz(
                    (f64::from(column) / column_span - 0.5) * width,
                    0.0,
                    (f64::from(row) / row_span - 0.5) * height,
                ));
            }
        }
        return points;
    }
    let vertical =
        shape == Shape::VerticalLightBar || (shape == Shape::Legacy && light.zone_axis == ZoneAxis::Vertical);
    (0..count)
        .map(|i| {
            let fraction = (i as f64 + 0.5) / count as f64;
            if shape == Shape::RectanglePerimeter {
                perimeter_point(i, count, width, height)
            } else if vertical {
                LocalPoint {
                    x: 0.0,
                    y: 0.0,
                    z: (fraction - 0.5) * height,
                    image_y: (shape == Shape::Legacy).then_some(1.0 - fraction),
                }
            } else {
                LocalPoint::xyz((fraction - 0.5) * width, 0.0, 0.0)
            }
        })
        .collect()
}

/// Walks the rectangle boundary by physical arc length: bottom, right, top, left.
fn perimeter_point(i: usize, count: usize, width: f64, height: f64) -> LocalPoint {
    let distance = i as f64 * 2.0 * (width + height) / count as f64;
    let (x, z) = if distance < width {
        (distance - width / 2.0, -height / 2.0)
    } else if distance < width + height {
        (width / 2.0, distance - width - height / 2.0)
    } else if distance < 2.0 * width + height {
        (width / 2.0 - (distance - width - height), height / 2.0)
    } else {
        (-width / 2.0, height / 2.0 - (distance - 2.0 * width - height))
    };
    LocalPoint::xyz(x, 0.0, z)
}

/// Places the layout in the room for `count` requested points.
///
/// Pitch rotates about local Y, then the zone rotation turns the result in the plan, then
/// the anchor translates it. Reversal reverses the local sequence before indexing.
pub fn zones(light: &Light, count: usize) -> Vec<Zone> {
    let mut points = local_pixels(light, count);
    let (sa, ca) = light.zone_rotation.to_radians().sin_cos();
    let (sb, cb) = light.pitch.to_radians().sin_cos();
    if light.zone_reverse {
        points.reverse();
    }
    points
        .into_iter()
        .enumerate()
        .map(|(index, point)| {
            let LocalPoint { x, y, z, image_y } = point;
            Zone {
                index,
                x: light.x + (x * cb - z * sb) * ca - y * sa,
                y: light.y + (x * cb - z * sb) * sa + y * ca,
                image_y,
                z: light.z + x * sb + z * cb,
            }
        })
        .collect()
}

/// The layout with its configured point count.
pub fn default_zones(light: &Light) -> Vec<Zone> {
    zones(light, usize::try_from(light.zone_count).unwrap_or(0))
}

/// The points of a physical fixture at its native resolution.
///
/// When the layout generates a different number of points (a matrix or custom layout), the
/// ordered XYZ sequence is resampled to `count`, which clears legacy image coordinates.
pub fn device_zones(light: &Light, count: usize) -> Vec<Zone> {
    let generated = zones(light, count);
    if generated.len() == count {
        return generated;
    }
    let xyz: Vec<[f64; 3]> = generated.iter().map(Zone::position).collect();
    let points = if count == 1 {
        xyz.into_iter().take(1).collect()
    } else {
        resample(&xyz, count)
    };
    points
        .into_iter()
        .enumerate()
        .map(|(index, [x, y, z])| Zone {
            index,
            x,
            y,
            image_y: None,
            z,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Light {
        let mut light = Light::new("physical", "Physical", 1.0, 1.0);
        light.zone_count = 18;
        light
    }

    /// Port of `SpatialTests.test_xyz_generators_and_hardware_resolution` (geometry part).
    #[test]
    fn test_xyz_generators_and_hardware_resolution() {
        let mut light = fixture();
        light.shape = Shape::PixelMatrix;
        light.rows = 3;
        light.columns = 5;
        assert_eq!(default_zones(&light).len(), 15);
        assert_eq!(device_zones(&light, 18).len(), 18);
        light.shape = Shape::RectanglePerimeter;
        let distinct: std::collections::HashSet<(u64, u64)> = default_zones(&light)
            .iter()
            .map(|p| (p.x.to_bits(), p.z.to_bits()))
            .collect();
        assert_eq!(distinct.len(), 18);
        light.shape = Shape::AngledLightBar;
        light.pitch = 45.0;
        let points = default_zones(&light);
        assert!(points[17].z > points[0].z);
        light.shape = Shape::Custom;
        light.custom_points = vec![[0.0, 1.0, 2.0], [3.0, 4.0, 5.0]];
        light.pitch = 0.0;
        light.zone_reverse = true;
        let placed: Vec<(usize, f64, f64, f64)> = default_zones(&light)
            .iter()
            .map(|p| (p.index, p.x, p.y, p.z))
            .collect();
        assert_eq!(placed, vec![(0, 4.0, 5.0, 5.0), (1, 1.0, 2.0, 2.0)]);
    }

    /// Port of `ZoneTests.test_horizontal_zones_use_room_coordinates`.
    #[test]
    fn test_horizontal_zones_use_room_coordinates() {
        let mut light = Light::new("lamp", "Lamp", 3.0, 2.0);
        light.zone_count = 3;
        light.zone_axis = ZoneAxis::Horizontal;
        light.zone_rotation = 90.0;
        light.zone_span = 3.0;
        let points = default_zones(&light);
        let ys: Vec<f64> = points.iter().map(|p| p.y).collect();
        assert_eq!(ys, vec![1.0, 2.0, 3.0]);
        assert!(points.iter().all(|p| p.image_y.is_none() && p.x == 3.0));
    }
}
