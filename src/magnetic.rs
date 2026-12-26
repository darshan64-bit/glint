// SPDX-FileCopyrightText: 2026 darshan64-bit
// SPDX-License-Identifier: MIT

//! The magnetic field of the Earth: how far a compass points away from true north.
//!
//! Aircraft send their heading from magnetic north, but maps, and the wind, need it from true north.
//!
//! The numbers are the World Magnetic Model 2025 of the US National Centers for Environmental Information and the
//! British Geological Survey, which is in the public domain. It holds from 2025 to 2030, and errs by about half a
//! degree. Near the magnetic poles a compass is of no use, and neither is this.

use crate::cpr::Place;

/// For degrees 1 to 12 and orders 0 to the degree: g and h in nT for the start of 2025, and how much they change
/// in a year.
#[rustfmt::skip]
const MODEL: [[f32; 4]; 90] = [
    // Degree 1
    [-29351.8, 0.0, 12.0, 0.0], [-1410.8, 4545.4, 9.7, -21.5],
    // Degree 2
    [-2556.6, 0.0, -11.6, 0.0], [2951.1, -3133.6, -5.2, -27.7], [1649.3, -815.1, -8.0, -12.1],
    // Degree 3
    [1361.0, 0.0, -1.3, 0.0], [-2404.1, -56.6, -4.2, 4.0], [1243.8, 237.5, 0.4, -0.3], [453.6, -549.5, -15.6, -4.1],
    // Degree 4
    [895.0, 0.0, -1.6, 0.0], [799.5, 278.6, -2.4, -1.1], [55.7, -133.9, -6.0, 4.1], [-281.1, 212.0, 5.6, 1.6],
    [12.1, -375.6, -7.0, -4.4],
    // Degree 5
    [-233.2, 0.0, 0.6, 0.0], [368.9, 45.4, 1.4, -0.5], [187.2, 220.2, 0.0, 2.2], [-138.7, -122.9, 0.6, 0.4],
    [-142.0, 43.0, 2.2, 1.7], [20.9, 106.1, 0.9, 1.9],
    // Degree 6
    [64.4, 0.0, -0.2, 0.0], [63.8, -18.4, -0.4, 0.3], [76.9, 16.8, 0.9, -1.6], [-115.7, 48.8, 1.2, -0.4],
    [-40.9, -59.8, -0.9, 0.9], [14.9, 10.9, 0.3, 0.7], [-60.7, 72.7, 0.9, 0.9],
    // Degree 7
    [79.5, 0.0, -0.0, 0.0], [-77.0, -48.9, -0.1, 0.6], [-8.8, -14.4, -0.1, 0.5], [59.3, -1.0, 0.5, -0.8],
    [15.8, 23.4, -0.1, 0.0], [2.5, -7.4, -0.8, -1.0], [-11.1, -25.1, -0.8, 0.6], [14.2, -2.3, 0.8, -0.2],
    // Degree 8
    [23.2, 0.0, -0.1, 0.0], [10.8, 7.1, 0.2, -0.2], [-17.5, -12.6, 0.0, 0.5], [2.0, 11.4, 0.5, -0.4],
    [-21.7, -9.7, -0.1, 0.4], [16.9, 12.7, 0.3, -0.5], [15.0, 0.7, 0.2, -0.6], [-16.8, -5.2, -0.0, 0.3],
    [0.9, 3.9, 0.2, 0.2],
    // Degree 9
    [4.6, 0.0, -0.0, 0.0], [7.8, -24.8, -0.1, -0.3], [3.0, 12.2, 0.1, 0.3], [-0.2, 8.3, 0.3, -0.3],
    [-2.5, -3.3, -0.3, 0.3], [-13.1, -5.2, 0.0, 0.2], [2.4, 7.2, 0.3, -0.1], [8.6, -0.6, -0.1, -0.2],
    [-8.7, 0.8, 0.1, 0.4], [-12.9, 10.0, -0.1, 0.1],
    // Degree 10
    [-1.3, 0.0, 0.1, 0.0], [-6.4, 3.3, 0.0, 0.0], [0.2, 0.0, 0.1, -0.0], [2.0, 2.4, 0.1, -0.2],
    [-1.0, 5.3, -0.0, 0.1], [-0.6, -9.1, -0.3, -0.1], [-0.9, 0.4, 0.0, 0.1], [1.5, -4.2, -0.1, 0.0],
    [0.9, -3.8, -0.1, -0.1], [-2.7, 0.9, -0.0, 0.2], [-3.9, -9.1, -0.0, -0.0],
    // Degree 11
    [2.9, 0.0, 0.0, 0.0], [-1.5, 0.0, -0.0, -0.0], [-2.5, 2.9, 0.0, 0.1], [2.4, -0.6, 0.0, -0.0],
    [-0.6, 0.2, 0.0, 0.1], [-0.1, 0.5, -0.1, -0.0], [-0.6, -0.3, 0.0, -0.0], [-0.1, -1.2, -0.0, 0.1],
    [1.1, -1.7, -0.1, -0.0], [-1.0, -2.9, -0.1, 0.0], [-0.2, -1.8, -0.1, 0.0], [2.6, -2.3, -0.1, 0.0],
    // Degree 12
    [-2.0, 0.0, 0.0, 0.0], [-0.2, -1.3, 0.0, -0.0], [0.3, 0.7, -0.0, 0.0], [1.2, 1.0, -0.0, -0.1],
    [-1.3, -1.4, -0.0, 0.1], [0.6, -0.0, -0.0, -0.0], [0.6, 0.6, 0.1, -0.0], [0.5, -0.1, -0.0, -0.0],
    [-0.1, 0.8, 0.0, 0.0], [-0.4, 0.1, 0.0, -0.0], [-0.2, -1.0, -0.1, -0.0], [-1.3, 0.1, -0.0, 0.0],
    [-0.7, 0.2, -0.1, -0.1],
];
const DEGREES: usize = 12;
const EPOCH: f64 = 2025.0;

/// The declination in degrees at this place, east positive. `height` counts in metres, `year` with its fraction.
pub fn declination(place: Place, height: f64, year: f64) -> f64 {
    // From the ellipsoid of the maps to the distance from the centre of the Earth and the latitude seen from there.
    const EQUATOR: f64 = 6378.137;
    const FLATTENING: f64 = 1.0 / 298.257_223_563;
    const SQUARE: f64 = FLATTENING * (2.0 - FLATTENING);
    let (sine, cosine) = place.latitude.to_radians().sin_cos();
    let curvature = EQUATOR / (1.0 - SQUARE * sine * sine).sqrt();
    let (outwards, up) = ((curvature + height / 1000.0) * cosine, (curvature * (1.0 - SQUARE) + height / 1000.0) * sine);
    let radius = outwards.hypot(up);
    // At the poles there is no east. Stay a few metres away.
    let (c, s) = (up / radius, (outwards / radius).max(1e-6));

    // The sum of all parts of the field. `p` holds the Legendre functions of the last two degrees, by order, in
    // the normalisation of Schmidt, and `d` their slopes.
    let years = year - EPOCH;
    let (mut north, mut east, mut down) = (0.0, 0.0, 0.0);
    let mut p = [[0.0; DEGREES + 1]; 2];
    let mut d = [[0.0; DEGREES + 1]; 2];
    p[0][0] = 1.0;
    let turns: [(f64, f64); DEGREES + 1] = std::array::from_fn(|order| (order as f64 * place.longitude.to_radians()).sin_cos());
    let mut coefficients = MODEL.iter();
    for degree in 1..=DEGREES {
        let n = degree as f64;
        let (last, now) = (1 - degree % 2, degree % 2);
        let weaker = (6371.2 / radius).powi(degree as i32 + 2);
        for order in 0..=degree {
            let m = order as f64;
            let (value, slope) = if order == degree {
                let factor = if order == 1 { 1.0 } else { ((2.0 * m - 1.0) / (2.0 * m)).sqrt() };
                (factor * s * p[last][order - 1], factor * (s * d[last][order - 1] + c * p[last][order - 1]))
            } else {
                // What is in place `now` is still that of two degrees before.
                let before = if order + 1 == degree { 0.0 } else { ((n - 1.0).powi(2) - m * m).sqrt() };
                let norm = (n * n - m * m).sqrt();
                (
                    ((2.0 * n - 1.0) * c * p[last][order] - before * p[now][order]) / norm,
                    ((2.0 * n - 1.0) * (c * d[last][order] - s * p[last][order]) - before * d[now][order]) / norm,
                )
            };
            let Some([g, h, g_change, h_change]) = coefficients.next().map(|row| row.map(f64::from)) else { break };
            let (g, h) = (g + g_change * years, h + h_change * years);
            let (sine, cosine) = turns[order];
            north += weaker * (g * cosine + h * sine) * slope;
            east += weaker * m * (g * sine - h * cosine) * value / s;
            down -= weaker * (n + 1.0) * (g * cosine + h * sine) * value;
            (p[now][order], d[now][order]) = (value, slope);
        }
    }
    // Horizontal on the map is not quite at right angles to the line to the centre.
    let tilt = c.atan2(s) - place.latitude.to_radians();
    east.atan2(north * tilt.cos() - down * tilt.sin()).to_degrees()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values that were published together with the model.
    #[test]
    fn agrees_with_the_published_values() {
        for (year, height, latitude, longitude, expected) in [
            (2025.0, 28.0, 89.0, -121.0, -99.77),
            (2025.0, 48.0, 80.0, -96.0, -29.91),
            (2025.0, 54.0, 82.0, 87.0, 54.89),
            (2025.0, 65.0, 43.0, 93.0, 0.50),
            (2025.0, 51.0, -33.0, 109.0, -5.49),
            (2025.0, 39.0, -59.0, -8.0, -15.75),
            (2026.0, 74.0, -57.0, 3.0, -22.51),
            (2026.0, 56.0, -81.0, 40.0, -59.77),
            (2026.5, 19.0, 29.0, 66.0, 2.24),
            (2027.0, 38.0, 27.0, -169.0, 8.48),
            (2027.5, 96.0, -46.0, -85.0, 17.93),
            (2028.0, 75.0, 79.0, 125.0, -18.59),
            (2028.5, 11.0, 34.0, 0.0, 1.57),
        ] {
            let found = declination(Place { latitude, longitude }, height * 1000.0, year);
            assert!((found - expected).abs() < 0.006, "{found} instead of {expected} at {latitude}, {longitude} in {year}");
        }
    }

    #[test]
    fn there_is_an_answer_everywhere() {
        for latitude in -90..=90 {
            for longitude in (-180..=180).step_by(15) {
                let place = Place { latitude: f64::from(latitude), longitude: f64::from(longitude) };
                assert!(declination(place, 10_000.0, 2026.5).abs() <= 180.0, "{place:?}");
            }
        }
    }
}
