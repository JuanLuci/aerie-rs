//! The linear, clamped distance model (spec client-18): full volume
//! within the start distance, falling linearly to silence at the maximum
//! distance.

/// Gain for a source `distance` blocks from the listener.
pub fn gain(distance: f32, start: f32, max: f32) -> f32 {
    if distance <= start {
        return 1.0;
    }
    if max <= start || distance >= max {
        return 0.0;
    }
    1.0 - (distance - start) / (max - start)
}

/// Equal-power stereo gains for a source at `pan` (-1 left, 0 centre,
/// 1 right).
pub fn pan(pan: f32) -> (f32, f32) {
    let p = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    (p.cos(), p.sin())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_inside_the_start_distance() {
        assert_eq!(gain(0.0, 2.0, 16.0), 1.0);
        assert_eq!(gain(2.0, 2.0, 16.0), 1.0);
    }

    #[test]
    fn linear_between_start_and_max() {
        assert!((gain(9.0, 2.0, 16.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn silent_at_and_beyond_max() {
        assert_eq!(gain(16.0, 2.0, 16.0), 0.0);
        assert_eq!(gain(40.0, 2.0, 16.0), 0.0);
    }

    #[test]
    fn centre_pan_is_equal_power() {
        let (l, r) = pan(0.0);
        assert!((l - r).abs() < 1e-6);
        assert!((l * l + r * r - 1.0).abs() < 1e-6);
        assert!(pan(-1.0).1 < 1e-6);
        assert!(pan(1.0).0 < 1e-6);
    }
}
