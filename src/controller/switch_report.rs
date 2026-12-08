//! How a Nintendo Switch Pro Controller's own reports decode.
//!
//! Windows does not describe a Switch-mode Pro Controller as a gamepad: it gives no d-pad and no
//! sticks, only numbered elements from a report it does not understand, so the launcher's gamepad
//! library reads a report counter as buttons and a battery byte as a stick (issue 326). The
//! controller's own input report 0x30 carries all of it correctly, which is what the game sees
//! through SDL, so on Windows the launcher reads that report itself. The decode lives here, with no
//! Windows calls in it, so its checks run on every system.
//!
//! The report layout follows Simple DirectMedia Layer's reading of it in `SDL_hidapi_switch.c`,
//! checked against one wired Pro Controller by pressing a button and reading which bit moved. That
//! second step matters, because this report's face buttons are not in the order the controller's
//! simpler report puts them in, and its left shoulder and left trigger sit in a different byte from
//! the right pair.

use super::Press;

/// Vendor and product IDs of the Nintendo Switch Pro Controller in Switch mode.
pub(super) const NINTENDO: (u16, u16) = (0x057e, 0x2009);

/// The report the controller sends on its own when it is connected: buttons, both sticks, and the
/// motion sensor. Its id is the first byte of what Windows hands back.
pub(crate) const FULL_STATE: u8 = 0x30;

/// The 12-bit stick values sit between 0 and 4095, with 2048 at the centre.
const STICK_MAX: f32 = 4095.0;
const STICK_CENTRE: f32 = 2048.0;

/// One reading of the controller: which buttons are in, and where each stick is, both in the
/// -1.0 to 1.0 range the launcher uses, with up and right positive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Sample {
    pub dpad_up: bool,
    pub dpad_down: bool,
    pub dpad_left: bool,
    pub dpad_right: bool,
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    /// The left shoulder, in the same byte as the d-pad.
    pub l: bool,
    /// The left trigger, in the same byte as the d-pad.
    pub zl: bool,
    pub r: bool,
    pub zr: bool,
    pub minus: bool,
    pub plus: bool,
    pub left: (f32, f32),
    pub right: (f32, f32),
    /// The report's sequence byte, which moves on every report even when nothing does. Windows
    /// reading this as buttons is what issue 326 was, so it is kept to be checked against.
    #[cfg(test)]
    pub counter: u8,
}

fn stick(bytes: &[u8], at: usize, which: u8) -> f32 {
    let raw = if which == 0 {
        u16::from(bytes[at]) | (u16::from(bytes[at + 1] & 0x0F) << 8)
    } else {
        u16::from((bytes[at + 1] & 0xF0) >> 4) | (u16::from(bytes[at + 2]) << 4)
    };
    ((f32::from(raw) - STICK_CENTRE) / (STICK_MAX / 2.0)).clamp(-1.0, 1.0)
}

/// Decode a report Windows read from the controller. The first byte is the report id; a report that
/// is not [`FULL_STATE`], or is too short to hold the buttons and sticks, is not a reading.
pub(crate) fn decode(report: &[u8]) -> Option<Sample> {
    let body = report.split_first().filter(|(id, _)| **id == FULL_STATE)?.1;
    if body.len() < 11 {
        return None;
    }
    // Body: counter and connection, battery, three button bytes, then the two sticks as three
    // bytes each. The motion sensor follows, which the launcher has no use for.
    let (right, shared, left) = (body[2], body[3], body[4]);
    Some(Sample {
        dpad_up: left & 0x02 != 0,
        dpad_down: left & 0x01 != 0,
        dpad_right: left & 0x04 != 0,
        dpad_left: left & 0x08 != 0,
        // The left shoulder and trigger sit in the same byte as the d-pad, and the right pair in
        // the same byte as the face buttons. Reading all four from one byte is what made a press of
        // L look like a button the controller does not have.
        l: left & 0x40 != 0,
        zl: left & 0x80 != 0,
        a: right & 0x08 != 0,
        b: right & 0x04 != 0,
        x: right & 0x02 != 0,
        y: right & 0x01 != 0,
        r: right & 0x40 != 0,
        zr: right & 0x80 != 0,
        minus: shared & 0x01 != 0,
        plus: shared & 0x02 != 0,
        left: (stick(body, 5, 0), stick(body, 5, 1)),
        right: (stick(body, 8, 0), stick(body, 8, 1)),
        #[cfg(test)]
        counter: body[0],
    })
}

/// What the launcher should do with a reading, in the order it already uses: buttons first, then
/// the sticks. On a Switch pad the shoulder buttons and the minus and plus keys both change tabs,
/// which is what the triggers do on an Xbox-style pad. The pad's own Y axis grows upward, where the
/// launcher's gamepad library on every other system has it grow downward.
pub(crate) fn nav(pad: &Sample) -> Option<Press> {
    for (held, input) in [
        (pad.a, Press::Accept),
        (pad.b, Press::Back),
        (pad.x, Press::Version),
        (pad.y, Press::Save),
        (pad.l || pad.zl || pad.minus, Press::Previous),
        (pad.r || pad.zr || pad.plus, Press::Next),
        (pad.dpad_up, Press::Up),
        (pad.dpad_down, Press::Down),
        (pad.dpad_left, Press::Left),
        (pad.dpad_right, Press::Right),
    ] {
        if held {
            return Some(input);
        }
    }
    for (value, over, under) in [
        (pad.left.1, Press::Up, Press::Down),
        (pad.left.0, Press::Right, Press::Left),
        (pad.right.1, Press::ScrollUp, Press::ScrollDown),
    ] {
        if value > super::THRESHOLD {
            return Some(over);
        }
        if value < -super::THRESHOLD {
            return Some(under);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        hex.split_whitespace()
            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
            .collect()
    }

    /// The first two reports of a wired Pro Controller lying flat on a desk, taken on the PC where
    /// the launcher went haywire. Nothing was touched: the counter moves and the sticks sit near
    /// the centre, which is the whole difference from what the launcher was reading.
    const AT_REST: [&str; 2] = [
        "30 42 81 00 80 00 23 D7 7B F7 D6 77 0B 4F FD B0 FF 26 10 11 00 F4 FF FD FF 50 FD B5 FF",
        "30 4B 81 00 80 00 23 D7 7B FE F6 77 0B 4F FD B5 FF 23 10 11 00 F5 FF FD FF 55 FD B5 FF",
    ];

    #[test]
    fn a_wired_pro_controller_at_rest_is_centred_with_nothing_pressed() {
        for report in AT_REST {
            let sample = decode(&bytes(report)).expect("a full state report");
            assert!(!sample.a && !sample.b && !sample.x && !sample.y);
            assert!(
                !sample.dpad_up && !sample.dpad_down && !sample.dpad_left && !sample.dpad_right
            );
            assert!(!sample.l && !sample.r && !sample.zl && !sample.zr);
            for value in [sample.left.0, sample.left.1, sample.right.0, sample.right.1] {
                assert!(
                    value.abs() < 0.2,
                    "a stick at rest read {value}, which the launcher would move on"
                );
            }
        }
        let first = decode(&bytes(AT_REST[0])).unwrap();
        let second = decode(&bytes(AT_REST[1])).unwrap();
        assert_ne!(first.counter, second.counter, "reports are numbered");
    }

    /// Centred sticks: the low 8 bits of X and the high 4 bits of Y share a byte, so 00 08 80 is
    /// 2048 on both axes, and all FF or all 00 is a corner of the stick's travel.
    const CENTRED: &str = "00 08 80 00 08 80";

    #[test]
    fn a_12_bit_stick_becomes_a_signed_axis() {
        let sample = decode(&bytes(&format!("30 00 00 00 00 00 {CENTRED}"))).unwrap();
        for value in [sample.left.0, sample.left.1, sample.right.0, sample.right.1] {
            assert!(value.abs() < 0.001, "centred read {value}");
        }

        let sample = decode(&bytes("30 00 00 00 00 00 FF FF FF 00 00 00")).unwrap();
        assert!(
            sample.left.0 > 0.99 && sample.left.1 > 0.99,
            "{:?}",
            sample.left
        );
        assert!(
            sample.right.0 < -0.99 && sample.right.1 < -0.99,
            "{:?}",
            sample.right
        );

        let sample = decode(&bytes("30 00 00 00 00 00 00 00 00 FF FF FF")).unwrap();
        assert!(
            sample.left.0 < -0.99 && sample.left.1 < -0.99,
            "{:?}",
            sample.left
        );
        assert!(
            sample.right.0 > 0.99 && sample.right.1 > 0.99,
            "{:?}",
            sample.right
        );
    }

    /// A report with every axis in a different place, so a decoder that swaps a stick's two axes,
    /// or swaps the sticks, cannot pass. Left stick 3000 across and 1200 down, right stick 800 and
    /// 4000, out of a possible 4095 with 2048 at the centre.
    #[test]
    fn four_axes_in_four_different_places_decode_apart() {
        let sample = decode(&bytes("30 00 00 00 00 00 B8 0B 4B 20 03 FA")).unwrap();
        let near = |got: f32, want: f32| (got - want).abs() < 0.0001;
        assert!(
            near(sample.left.0, 0.465) && near(sample.left.1, -0.4142),
            "{:?}",
            sample.left
        );
        assert!(
            near(sample.right.0, -0.6095) && near(sample.right.1, 0.9534),
            "{:?}",
            sample.right
        );
    }

    /// One button byte set, the name a hand would call it, and the field it must light up.
    type BitProbe = (u8, u8, u8, &'static str, fn(&Sample) -> bool);

    #[test]
    fn each_button_and_direction_reads_on_its_own() {
        let probes: [BitProbe; 14] = [
            (0x08, 0, 0, "A", |s: &Sample| s.a),
            (0x04, 0, 0, "B", |s: &Sample| s.b),
            (0x02, 0, 0, "X", |s: &Sample| s.x),
            (0x01, 0, 0, "Y", |s: &Sample| s.y),
            (0, 0, 0x40, "L", |s: &Sample| s.l),
            (0, 0, 0x80, "ZL", |s: &Sample| s.zl),
            (0x40, 0, 0, "R", |s: &Sample| s.r),
            (0x80, 0, 0, "ZR", |s: &Sample| s.zr),
            (0, 0x01, 0, "minus", |s: &Sample| s.minus),
            (0, 0x02, 0, "plus", |s: &Sample| s.plus),
            (0, 0, 0x02, "d-pad up", |s: &Sample| s.dpad_up),
            (0, 0, 0x01, "d-pad down", |s: &Sample| s.dpad_down),
            (0, 0, 0x04, "d-pad right", |s: &Sample| s.dpad_right),
            (0, 0, 0x08, "d-pad left", |s: &Sample| s.dpad_left),
        ];
        for (right, shared, left, name, held) in probes {
            let report = bytes(&format!(
                "30 00 00 {right:02x} {shared:02x} {left:02x} {CENTRED}"
            ));
            let sample = decode(&report).expect("a full state report");
            assert!(held(&sample), "{name} was not read in {report:?}");
            let idle = decode(&bytes(&format!("30 00 00 00 00 00 {CENTRED}"))).unwrap();
            assert!(
                !held(&idle),
                "{name} reads held when the controller is at rest"
            );
        }
    }

    #[test]
    fn other_reports_and_short_reads_are_not_readings() {
        let mut simple = String::from("3F 40 81 00 00 80 07 80 07");
        simple.push_str(&" 00".repeat(40));
        assert!(
            decode(&bytes(&simple)).is_none(),
            "a full-length report of another kind is not a reading either"
        );
        assert!(decode(&bytes("30 42 81 00 80 00")).is_none());
        assert!(decode(&[]).is_none());
    }

    /// The reports that made the launcher page through its own settings and close, read again
    /// through this decode: they move nothing.
    #[test]
    fn the_reports_that_broke_the_launcher_move_it_nowhere() {
        for report in AT_REST {
            let sample = decode(&bytes(report)).unwrap();
            assert_eq!(nav(&sample), None, "{report} read as {sample:?}");
        }
    }

    type NavProbe = (fn(&mut Sample), Press);

    #[test]
    fn a_switch_pad_drives_the_launcher_like_the_other_pads() {
        let held = |build: fn(&mut Sample)| {
            let mut sample = Sample::default();
            build(&mut sample);
            sample
        };
        assert_eq!(nav(&Sample::default()), None);
        let probes: [NavProbe; 20] = [
            (|s: &mut Sample| s.a = true, Press::Accept),
            (|s: &mut Sample| s.b = true, Press::Back),
            (|s: &mut Sample| s.x = true, Press::Version),
            (|s: &mut Sample| s.y = true, Press::Save),
            (|s: &mut Sample| s.l = true, Press::Previous),
            (|s: &mut Sample| s.zl = true, Press::Previous),
            (|s: &mut Sample| s.minus = true, Press::Previous),
            (|s: &mut Sample| s.r = true, Press::Next),
            (|s: &mut Sample| s.zr = true, Press::Next),
            (|s: &mut Sample| s.plus = true, Press::Next),
            (|s: &mut Sample| s.dpad_up = true, Press::Up),
            (|s: &mut Sample| s.dpad_down = true, Press::Down),
            (|s: &mut Sample| s.dpad_left = true, Press::Left),
            (|s: &mut Sample| s.dpad_right = true, Press::Right),
            (|s: &mut Sample| s.left = (0.0, 0.9), Press::Up),
            (|s: &mut Sample| s.left = (0.0, -0.9), Press::Down),
            (|s: &mut Sample| s.left = (0.9, 0.0), Press::Right),
            (|s: &mut Sample| s.left = (-0.9, 0.0), Press::Left),
            (|s: &mut Sample| s.right = (0.0, 0.9), Press::ScrollUp),
            (|s: &mut Sample| s.right = (0.0, -0.9), Press::ScrollDown),
        ];
        for (build, input) in probes {
            assert_eq!(nav(&held(build)), Some(input), "{input:?} was not reached");
        }
    }
}
