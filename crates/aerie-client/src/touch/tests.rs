// Adapted from the Starling MIT snapshot's touch tests (`touch/tests/{mod,gestures}.rs` at
// 97dd36553a; see the header of mod.rs), rewritten for Aerie's controls.

use super::*;

fn role(t: &TouchControls, id: u64) -> Role {
    t.fingers[&id].0
}

fn phone() -> TouchControls {
    let mut t = TouchControls::default();
    t.viewport(2400.0, 1080.0, 2.625);
    t
}

/// Backdates a look finger, as if it had been held `ms` milliseconds.
fn age(t: &mut TouchControls, id: u64, ms: u64) {
    if let Some((Role::Look { since, .. }, _)) = t.fingers.get_mut(&id) {
        *since = Instant::now() - Duration::from_millis(ms);
    }
}

/// Backdates the last world tap.
fn age_tap(t: &mut TouchControls, ms: u64) {
    if let Some((_, at)) = &mut t.last_tap {
        *at = Instant::now() - Duration::from_millis(ms);
    }
}

#[test]
fn joystick_camera_and_buttons_have_their_own_fingers() {
    let mut t = phone();
    let home = t.placement(Control::Move).center;
    t.update(1, home, true, false);
    t.update(1, [home[0] + 0.05, home[1] - 0.1], false, false);
    t.update(2, [0.6, 0.4], true, false);
    let d = t.update(2, [0.65, 0.45], false, false);
    assert!((d[0] - 0.05).abs() < 1e-4);
    t.update(3, t.placement(Control::Up).center, true, false);
    let s = t.state();
    assert!(s.up && !s.down);
    assert!(s.stick[0] > 0.3 && s.stick[1] > 0.5, "{:?}", s.stick);
    // A second finger on the joystick neither moves nor steals it.
    t.update(4, [home[0] - 0.02, home[1]], true, false);
    assert!(matches!(role(&t, 4), Role::Ignore));
    t.update(4, [0.02, 0.9], false, false);
    assert_eq!(t.state().stick, s.stick);
    t.clear();
    assert_eq!(t.poll(), TouchInput::default());
    assert_eq!(t.update(9, [0.5, 0.5], false, false), [0.0; 2]);
}

#[test]
fn right_on_the_stick_is_right_and_up_is_forward() {
    let mut t = phone();
    let home = t.placement(Control::Move).center;
    t.update(1, home, true, false);
    t.update(1, [home[0] + 0.2, home[1]], false, false);
    let s = t.state().stick;
    assert!((s[0] - 1.0).abs() < 1e-5 && s[1].abs() < 1e-5, "{s:?}");
    t.update(1, [home[0], home[1] - 0.3], false, false);
    let s = t.state().stick;
    assert!(s[0].abs() < 1e-5 && (s[1] - 1.0).abs() < 1e-5, "{s:?}");
}

#[test]
fn quick_taps_survive_one_poll() {
    let mut t = phone();
    let up = t.placement(Control::Up).center;
    t.update(1, up, true, false);
    t.update(1, up, false, true);
    assert!(t.poll().up);
    assert!(!t.poll().up);
    // Two fingers on one button: it lets go with the last (down shows
    // while flying).
    t.flying = true;
    let down = t.placement(Control::Down).center;
    t.update(2, down, true, false);
    t.update(3, down, true, false);
    t.update(2, down, false, true);
    assert!(t.state().down);
    t.update(3, down, false, true);
    assert!(!t.state().down);
}

#[test]
fn a_world_touch_turns_the_camera_only_once_it_drags() {
    let mut t = phone();
    t.update(1, [0.6, 0.4], true, false);
    assert!(matches!(role(&t, 1), Role::Look { dragged: false, .. }));
    // A small wobble is not a drag.
    assert_eq!(t.update(1, [0.603, 0.4], false, false), [0.0; 2]);
    let d = t.update(1, [0.7, 0.45], false, false);
    assert!((d[0] - 0.097).abs() < 1e-5 && (d[1] - 0.05).abs() < 1e-5);
    t.update(1, [0.7, 0.45], false, true);
    assert!(!t.owns_pointer(1));
    assert_eq!(t.poll().tap, None, "a drag is not a tap");
    // Buttons never turn the camera.
    let up = t.placement(Control::Up).center;
    t.update(2, up, true, false);
    assert_eq!(t.update(2, [up[0] - 0.1, up[1]], false, false), [0.0; 2]);
}

#[test]
fn taps_double_taps_and_holds() {
    let mut t = phone();
    t.update(1, [0.6, 0.4], true, false);
    t.update(1, [0.6, 0.4], false, true);
    let p = t.poll();
    assert_eq!(
        (p.tap, p.double_tap, p.hold),
        (Some([0.6, 0.4]), None, None)
    );
    assert_eq!(t.poll().tap, None);
    // A second tap soon after, nearby: a double tap.
    t.update(2, [0.61, 0.41], true, false);
    t.update(2, [0.61, 0.41], false, true);
    let p = t.poll();
    assert_eq!(p.double_tap, Some([0.61, 0.41]));
    // A third one starts over.
    t.update(3, [0.61, 0.41], true, false);
    t.update(3, [0.61, 0.41], false, true);
    assert_eq!(t.poll().double_tap, None);
    // Too late, or too far: two single taps.
    age_tap(&mut t, 400);
    t.update(4, [0.61, 0.41], true, false);
    t.update(4, [0.61, 0.41], false, true);
    assert_eq!(t.poll().double_tap, None);
    t.update(5, [0.9, 0.1], true, false);
    t.update(5, [0.9, 0.1], false, true);
    assert_eq!(t.poll().double_tap, None);
    // Held still, with holding to break off (the default): no hold, and
    // no tap when it lifts.
    t.update(8, [0.5, 0.5], true, false);
    age(&mut t, 8, 400);
    assert_eq!(t.poll().hold, None);
    t.update(8, [0.5, 0.5], false, true);
    let p = t.poll();
    assert_eq!((p.hold, p.tap), (None, None));
    // On: a hold, no tap; turning the camera ends it (a resting look
    // thumb broke blocks out of sight while it turned).
    t.settings.hold_to_break = true;
    t.update(6, [0.5, 0.5], true, false);
    assert_eq!(t.poll().hold, None);
    age(&mut t, 6, 400);
    assert_eq!(t.poll().hold, Some([0.5, 0.5]));
    assert_ne!(t.update(6, [0.6, 0.5], false, false), [0.0; 2]);
    assert_eq!(t.poll().hold, None);
    t.update(6, [0.6, 0.5], false, true);
    let p = t.poll();
    assert_eq!((p.hold, p.tap), (None, None));
    // A drag before the delay never becomes a hold.
    t.update(7, [0.5, 0.5], true, false);
    t.update(7, [0.6, 0.5], false, false);
    age(&mut t, 7, 1000);
    assert_eq!(t.poll().hold, None);
}

#[test]
fn the_settings_button_asks_once_and_takes_its_finger() {
    let mut t = phone();
    let at = t.placement(Control::Settings).center;
    t.update(1, at, true, false);
    assert!(t.settings_requested);
    assert!(matches!(role(&t, 1), Role::Ignore));
    assert_eq!(t.update(1, [0.1, 0.1], false, false), [0.0; 2]);
    t.update(1, at, false, true);
    assert_eq!(t.poll(), TouchInput::default());
    t.ignore(5);
    assert!(t.owns_pointer(5));
    assert_eq!(t.update(5, [0.9, 0.9], false, false), [0.0; 2]);
}

#[test]
fn sprint_holds_toggles_or_comes_from_the_rim() {
    let mut t = phone();
    let at = t.placement(Control::Sprint).center;
    t.update(1, at, true, false);
    assert!(t.poll().sprint);
    t.update(1, at, false, true);
    assert!(!t.poll().sprint);
    t.settings.sprint_toggle = true;
    t.update(2, at, true, false);
    t.update(2, at, false, true);
    assert!(t.poll().sprint);
    t.update(3, at, true, false);
    t.update(3, at, false, true);
    assert!(!t.poll().sprint);
    t.settings.sprint_toggle = false;
    t.settings.sprint_with_joystick = true;
    assert!(!t.settings.visible(Control::Sprint));
    let home = t.placement(Control::Move).center;
    let r = t.side(t.placement(Control::Move)) / 2.0 / 1080.0;
    t.update(4, home, true, false);
    t.update(4, [home[0], home[1] - r * 0.9], false, false);
    assert!(!t.state().sprint);
    t.update(4, [home[0], home[1] - r * 1.2], false, false);
    assert!(t.state().sprint);
    assert!((t.state().stick[1] - 1.0).abs() < 1e-5);
}

#[test]
fn dpad_slides_between_directions_and_its_middle_flies_down() {
    let mut t = phone();
    t.settings.mode = Mode::Dpad;
    let p = t.placement(Control::Move);
    let cell = t.side(p) / 3.0;
    let (cx, cy) = (p.center[0], p.center[1]);
    let up = [cx, cy - cell / 1080.0];
    t.update(1, up, true, false);
    assert_eq!(t.state().stick, [0.0, 1.0]);
    t.update(1, [cx + cell / 2400.0, cy], false, false);
    assert_eq!(t.state().stick, [1.0, 0.0]);
    t.clear();
    t.update(2, [cx, cy], true, false);
    assert!(t.state().down);
    assert_eq!(t.state().stick, [0.0, 0.0]);
    t.clear();
    t.settings.left_handed = true;
    let p = t.placement(Control::Move);
    t.update(3, [p.center[0], p.center[1] - cell / 1080.0], true, false);
    assert_eq!(t.state().stick, [0.0, 1.0]);
}

#[test]
fn dynamic_joystick_spawns_in_its_strip_and_keeps_its_anchor() {
    let mut t = phone();
    t.settings.dynamic_joystick = true;
    t.update(1, [0.5, 0.5], true, false);
    assert!(matches!(role(&t, 1), Role::Look { .. }));
    t.update(1, [0.5, 0.5], false, true);
    t.update(2, [0.12, 0.4], true, false);
    assert!(matches!(role(&t, 2), Role::Move(a) if a == [0.12, 0.4]));
    t.update(2, [0.2, 0.4], false, false);
    assert!(matches!(role(&t, 2), Role::Move(a) if a == [0.12, 0.4]));
    assert!(t.state().stick[0] > 0.0);
    // One owner.
    t.update(3, [0.1, 0.5], true, false);
    assert!(matches!(role(&t, 3), Role::Look { .. }));
    t.clear();
    t.settings.left_handed = true;
    let a = t.dynamic_area();
    assert!((a[0] - 0.65).abs() < 1e-5);
    t.update(4, [0.8, 0.5], true, false);
    assert!(matches!(role(&t, 4), Role::Move(_)));
    t.clear();
    // Buttons win over the strip.
    t.settings.left_handed = false;
    t.settings.dynamic_area_x = 1.0;
    t.update(5, t.placement(Control::Up).center, true, false);
    assert!(t.state().up && !t.moving());
}

#[test]
fn controls_stay_square_inside_the_surface_and_its_safe_area() {
    for (w, h, dp) in [
        (2400.0, 1080.0, 2.625),
        (1080.0, 2160.0, 2.625),
        (2560.0, 1600.0, 2.0),
        (320.0, 240.0, 1.0),
    ] {
        let mut t = TouchControls::default();
        t.viewport(w, h, dp);
        t.settings.button_scale = 2.0;
        t.set_insets([90.0, 0.0, 90.0, 40.0]);
        for c in Control::ALL {
            let r = t.rect(c);
            assert!(
                (r[2] * w - r[3] * h).abs() < 0.01,
                "{w}x{h} {c:?} not square"
            );
            let (e, px) = (1e-4, 0.01);
            if r[2] * w <= w - 180.0 && r[3] * h <= h - 40.0 {
                assert!(
                    r[0] * w >= 90.0 - px && (r[0] + r[2]) * w <= w - 90.0 + px,
                    "{w}x{h} {c:?}"
                );
                assert!((r[1] + r[3]) * h <= h - 40.0 + px, "{w}x{h} {c:?}");
            }
            assert!(r[0] >= -e && r[1] >= -e && r[0] + r[2] <= 1.0 + e && r[1] + r[3] <= 1.0 + e);
        }
    }
}

#[test]
fn a_tablet_keeps_a_phones_physical_size() {
    let mut phone = TouchControls::default();
    phone.viewport(2400.0, 1080.0, 2.625);
    let mut tablet = TouchControls::default();
    tablet.viewport(2560.0, 1600.0, 2.0);
    let dp = |t: &TouchControls, dp: f32| t.side(t.placement(Control::Up)) / dp;
    let (a, b) = (dp(&phone, 2.625), dp(&tablet, 2.0));
    assert!(
        (a - b).abs() / a < 0.05,
        "{a} dp on a phone, {b} on a tablet"
    );
    // A small phone still fits by its short side.
    let mut small = TouchControls::default();
    small.viewport(1280.0, 720.0, 2.0);
    assert_eq!(small.unit(), 720.0);
}

#[test]
fn hidden_controls_take_no_finger() {
    let mut t = phone();
    let up = t.placement(Control::Up).center;
    t.settings.visibility[Control::Up as usize] = layout::HIDDEN;
    t.update(1, up, true, false);
    assert!(matches!(role(&t, 1), Role::Look { .. }));
    assert!(!t.state().up);
}

#[test]
fn play_buttons_break_while_held_and_place_once() {
    let mut t = phone();
    let brk = t.placement(Control::Break).center;
    t.update(1, brk, true, false);
    assert!(t.poll().break_held);
    assert!(t.poll().break_held, "held, not latched once");
    t.update(1, brk, false, true);
    assert!(!t.poll().break_held);
    let place = t.placement(Control::Place).center;
    t.update(2, place, true, false);
    assert!(t.poll().place);
    assert!(!t.poll().place, "one placement per press");
    t.update(2, place, false, true);
    // The bag and fly buttons act once, at once.
    t.update(3, t.placement(Control::Inventory).center, true, false);
    t.update(4, t.placement(Control::Fly).center, true, false);
    let p = t.poll();
    assert!(p.inventory && p.fly);
    let p = t.poll();
    assert!(!p.inventory && !p.fly);
}

#[test]
fn the_use_button_uses_once() {
    // It used to be set and then lost on the way out (issue #191).
    let mut t = phone();
    t.update(5, t.placement(Control::Use).center, true, false);
    assert!(t.poll().use_block);
    assert!(!t.poll().use_block, "one use per press");
}

#[test]
fn the_down_button_shows_while_flying() {
    let mut t = phone();
    let down = t.placement(Control::Down).center;
    assert_ne!(t.control_at(down), Some(Control::Down));
    t.flying = true;
    assert_eq!(t.control_at(down), Some(Control::Down));
}

#[test]
fn the_play_buttons_overlap_nothing() {
    for (w, h) in [(2400.0, 1080.0), (1920.0, 1080.0), (2560.0, 1600.0)] {
        let mut t = TouchControls::default();
        t.viewport(w, h, 2.625);
        t.flying = true;
        let rects: Vec<_> = Control::ALL
            .into_iter()
            .filter(|c| *c != Control::Move)
            .map(|c| (c, t.rect(c)))
            .collect();
        for (i, (a, ra)) in rects.iter().enumerate() {
            for (b, rb) in &rects[i + 1..] {
                let apart = ra[0] + ra[2] <= rb[0]
                    || rb[0] + rb[2] <= ra[0]
                    || ra[1] + ra[3] <= rb[1]
                    || rb[1] + rb[3] <= ra[1];
                assert!(apart, "{w}x{h}: {a:?} {ra:?} and {b:?} {rb:?}");
            }
        }
    }
}
