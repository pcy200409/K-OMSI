//! What the weather does to the vehicle: the cabin air's humidity and the road's grip.

/// The relative humidity (a fraction, 1 = saturated) of air at `t` °C holding `abs_hum` g/m³,
/// as OMSI computes `Cabinair_relHum` (the original, Magnus over water with 7.5/237.3,
/// over ice with 7.6/240.7 below 0 °C). It was written as a percentage: 100 times what the
/// scripts and the passengers (a humid saloon at over 0.9) expect.
pub fn relative_humidity(t: f32, abs_hum: f32) -> f32 {
    let (a, b) = if t >= 0.0 { (7.5, 237.3) } else { (7.6, 240.7) };
    let sat = 1323.480_3 * 10f32.powf(a * t / (b + t)) / (273.15 + t);
    if sat > 0.0 && sat.is_finite() {
        (abs_hum / sat).max(0.0)
    } else {
        0.0
    }
}

/// The tyres' friction coefficient on the road under them: `street_cond` as the weather sets
/// it (0 dry … 1 wet; 1 … 2 under snow, the water on it above 1) and the air temperature
/// (°C), below which a wet road freezes (the stock "Ueberfrierende Naesse" weather). Dry
/// asphalt 0.85, wet 0.6, snow 0.3, black ice 0.12 - textbook values for truck tyres, not
/// OMSI's: OMSI hands only `StreetCond` to the scripts and its own friction constants are
/// not documented (see docs/PHYSICS_MODES.md). That OMSI 2 does lose grip on a frozen road
/// is what its community tests ASR on (the NL202 in "Ueberfrierende Naesse").
///
/// A road under snow is told by `StreetCond` above 1 here; [`road_grip_for`] takes the
/// snow cover as the host knows it, which `StreetCond` cannot tell at exactly 1.
pub fn road_grip(street_cond: f32, temperature: f32) -> f32 {
    road_grip_for(street_cond, temperature, street_cond > 1.0)
}

/// [`road_grip`] with the snow cover said outright (`VehicleHost::snow_on_road`). A road
/// under snow with no water on it reads `StreetCond` 1.0 - as a soaked one does - and was
/// taken for a wet film, which below -2.5 °C froze to black ice: every road of a snowy
/// winter map held 0.12, a quarter of what the same snow held with a little water on it
/// (0.51 at 1.3). Snow is snow: its grip runs from where the wet road's ends (0.6 at 1)
/// to the snow's (0.3 at 2), as above 1 it always did.
pub fn road_grip_for(street_cond: f32, temperature: f32, snow_on_road: bool) -> f32 {
    const DRY: f32 = 0.85;
    const WET: f32 = 0.6;
    const SNOW: f32 = 0.3;
    const ICE: f32 = 0.12;
    let c = street_cond.clamp(0.0, 2.0);
    if snow_on_road || c > 1.0 {
        return WET + (SNOW - WET) * (c - 1.0).max(0.0);
    }
    let wet = DRY + (WET - DRY) * c;
    // a wet road at or below freezing turns to ice as the film freezes; a damp one is
    // black ice all over (the stock "Ueberfrierende Naesse": -6 degC, groundwet 0.31)
    if temperature <= 0.0 && c > 0.05 {
        let frozen = ((0.5 - temperature) / 3.0).clamp(0.0, 1.0) * (c / 0.25).min(1.0);
        wet + (ICE - wet) * frozen
    } else {
        wet
    }
}

#[cfg(test)]
mod grip_tests {
    use super::road_grip;

    #[test]
    fn wet_snowy_and_frozen_roads_hold_less() {
        assert_eq!(road_grip(0.0, 15.0), 0.85);
        assert!((road_grip(1.0, 15.0) - 0.6).abs() < 1e-6);
        assert!((road_grip(2.0, -5.0) - 0.3).abs() < 1e-6);
        assert!(road_grip(1.0, -3.0) < 0.2, "black ice");
        assert_eq!(road_grip(0.0, -10.0), 0.85, "a dry road does not freeze");
    }

    /// A snowy road with no water on it reads `StreetCond` 1.0, as a soaked one does. It
    /// held 0.12 below -2.5 degC (taken for a frozen film) - less than the same snow with
    /// some water on it - so that a winter map with `[snowOnRoad]` was black ice all over.
    #[test]
    fn snow_without_water_is_snow_not_black_ice() {
        use super::road_grip_for;
        for t in [-15.0, -5.0, -2.5, 0.0, 3.0] {
            let dry_snow = road_grip_for(1.0, t, true);
            assert!((dry_snow - 0.6).abs() < 1e-6, "{t} degC: {dry_snow}");
            // and no snow is less slippery than snow with more water on it
            assert!(dry_snow >= road_grip_for(1.3, t, true), "{t} degC");
            // continuous with the snow above 1, as it always was
            assert!((road_grip_for(1.0001, t, true) - dry_snow).abs() < 1e-3);
        }
        // a soaked road with no snow still freezes to black ice
        assert!(road_grip_for(1.0, -5.0, false) < 0.13);
        assert_eq!(road_grip(1.0, -5.0), road_grip_for(1.0, -5.0, false));
        // above 1 the old reading is unchanged
        for c in [1.2, 1.5, 2.0] {
            assert_eq!(road_grip(c, -5.0), road_grip_for(c, -5.0, true));
        }
    }
}
