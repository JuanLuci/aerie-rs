// Adapted from the Starling MIT snapshot (`crates/horizon-client-render/src/touch/aim.rs` at
// 97dd36553a), itself adapted from Starling's `android` branch (Vasysik and the Starling
// contributors). Copyright (c) 2026 Ludovic Marie and the Horizon contributors, MIT licence
// (`LICENSES/MIT-Horizon.txt`). Only the drag-to-turn mapping is kept: see THIRD_PARTY_NOTICES.md.

//! How far a look drag turns the camera.

use super::layout::Settings;

/// The camera turn in radians (yaw right, pitch down) for a drag of `delta`
/// (fractions of a `width` x `height` surface). The same physical drag turns
/// the same on either axis, in landscape and in portrait; at sensitivity 1 a
/// drag across the long side is half a turn.
pub fn camera_delta(delta: [f32; 2], width: f32, height: f32, s: &Settings) -> [f32; 2] {
    let long = width.max(height);
    if long <= 0.0 {
        return [0.0; 2];
    }
    let k = std::f32::consts::PI * s.sensitivity;
    [
        delta[0] * width / long * k * s.sensitivity_horizontal,
        delta[1] * height / long * k * s.sensitivity_vertical,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_turns_by_physical_distance_on_both_axes() {
        let mut s = Settings {
            sensitivity: 1.0,
            ..Settings::default()
        };
        for (w, h) in [(2400.0, 1080.0), (1080.0, 2400.0)] {
            // 100 pixels right and 100 pixels down.
            let drag = [100.0 / w, 100.0 / h];
            let t = camera_delta(drag, w, h, &s);
            assert!((t[0] - t[1]).abs() < 1e-6);
            s.sensitivity_vertical = 0.5;
            let tuned = camera_delta(drag, w, h, &s);
            assert!((tuned[0] - tuned[1] * 2.0).abs() < 1e-6);
            s.sensitivity_vertical = 1.0;
        }
        let full = camera_delta([1.0, 0.0], 2400.0, 1080.0, &s);
        assert!((full[0] - std::f32::consts::PI).abs() < 1e-5);
        s.sensitivity = 2.0;
        let fast = camera_delta([0.5, 0.0], 2400.0, 1080.0, &s);
        assert!((fast[0] - std::f32::consts::PI).abs() < 1e-5);
        assert_eq!(camera_delta([0.5, 0.5], 0.0, 0.0, &s), [0.0, 0.0]);
    }
}
