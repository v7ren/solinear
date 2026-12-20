//! Golden vectors for the controller encoders and feedback decoders, worked out by hand from SPEC.md "Input"
//! section 6 and "Control channel" 1.9. Every packet reads: size (BE u32), type (LE u32), body in SPEC's offsets.
use solclient::gamepad::*;
use solclient::input::channel;

fn hex(p: Vec<u8>) -> String {
    hex::encode(p)
}

fn st(n: u8) -> State {
    State { number: n, active: 0, buttons: 0, left_trigger: 0, right_trigger: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0 }
}

#[test]
fn arrival_packets() {
    // size 12 | type 0x55000004 | number 3 | kind 2 | caps 0x012b LE (2b 01) | supported 0x0020f7ff LE
    let caps = caps::ANALOG_TRIGGERS | caps::RUMBLE | caps::TOUCHPAD | caps::GYRO | caps::DUAL_TOUCHPAD;
    assert_eq!(caps, 0x012b);
    assert_eq!(hex(arrival(3, kind::PLAYSTATION, caps, 0x0020_F7FF)), concat!("0000000c", "04000055", "03", "02", "2b01", "fff72000"));
    // dual touchpad alone also sets the touchpad bit: 0x100 -> 0x108
    assert_eq!(hex(arrival(0, kind::XBOX, caps::DUAL_TOUCHPAD, 0)), concat!("0000000c", "04000055", "00", "01", "0801", "00000000"));
    // number 15, Steam, every capability, every button bit
    assert_eq!(hex(arrival(15, kind::STEAM, 0x1ff, u32::MAX)), concat!("0000000c", "04000055", "0f", "04", "ff01", "ffffffff"));
}

#[test]
fn state_packets() {
    // size 30 | type 0x0c | marker A 001a | number 2 | active 0x1234 | marker B 0014 | buttons lo 0x1001
    // | LT 0x80 | RT 0xff | LX 0x1234 | LY -2 | RX -32768 | RY 32767 | marker C 009c | buttons hi 0x0021 | marker D 0055
    let s = State {
        number: 2,
        active: 0x1234,
        buttons: buttons::A | buttons::UP | buttons::PADDLE1 | buttons::MISC,
        left_trigger: 0x80,
        right_trigger: 0xFF,
        left_x: 0x1234,
        left_y: -2,
        right_x: i16::MIN,
        right_y: i16::MAX,
    };
    assert_eq!(s.buttons, 0x0021_1001);
    assert_eq!(hex(state(&s)), concat!("0000001e", "0c000000", "1a00", "0200", "3412", "1400", "0110", "80", "ff", "3412", "feff", "0080", "ff7f", "9c00", "2100", "5500"));
    // removal: bit cleared, everything else zero
    assert_eq!(hex(state(&st(0))), concat!("0000001e", "0c000000", "1a00", "0000", "0000", "1400", "0000", "00", "00", "0000", "0000", "0000", "0000", "9c00", "0000", "5500"));
    // number 15 (bit 0x8000), a negative Y, and bit 31 set: a sign-extended word, so only lo ffff goes out, hi 0000
    let s = State { number: 15, active: 0x8000, buttons: u32::MAX, left_y: i16::MIN, right_y: -1, ..st(15) };
    assert_eq!(hex(state(&s)), concat!("0000001e", "0c000000", "1a00", "0f00", "0080", "1400", "ffff", "00", "00", "0000", "0080", "0000", "ffff", "9c00", "0000", "5500"));
    // bit 31 clear: the high word goes out as given (every defined high bit, 0x003f)
    let s = State { buttons: 0x003F_8000, ..st(1) };
    assert_eq!(hex(state(&s))[56..], *concat!("9c00", "3f00", "5500"));
}

#[test]
fn touch_packets() {
    // size 24 | type 0x55000005 | number 1 | move 3 | reserved 0 | pad 1 | pointer 0x01020304 | x .75 | y .25 | pressure .5
    assert_eq!(hex(touch(1, MOVE, 1, 0x0102_0304, 0.75, 0.25, 0.5)), concat!("00000018", "05000055", "01", "03", "00", "01", "04030201", "0000403f", "0000803e", "0000003f"));
    // number 15, hover, pad 0, pointer 0xffffffff, x 0, y 1.0, pressure 0
    assert_eq!(hex(touch(15, HOVER, 0, u32::MAX, 0.0, 1.0, 0.0)), concat!("00000018", "05000055", "0f", "00", "00", "00", "ffffffff", "00000000", "0000803f", "00000000"));
}

#[test]
fn motion_packets() {
    // size 20 | type 0x55000006 | number 4 | gyro 2 | reserved 0000 | x 1.0 | y -2.0 | z .5
    assert_eq!(hex(motion(4, GYRO, 1.0, -2.0, 0.5)), concat!("00000014", "06000055", "04", "02", "0000", "0000803f", "000000c0", "0000003f"));
    // number 15, accel 1, x -1.0, y 0, z f32::MAX
    assert_eq!(hex(motion(15, ACCEL, -1.0, 0.0, f32::MAX)), concat!("00000014", "06000055", "0f", "01", "0000", "000080bf", "00000000", "ffff7f7f"));
}

#[test]
fn battery_packets() {
    // size 8 | type 0x55000007 | number 2 | charging 3 | 85% (0x55) | reserved
    assert_eq!(hex(battery(2, 3, 85)), concat!("00000008", "07000055", "02", "03", "55", "00"));
    // number 15, not present, unknown percentage
    assert_eq!(hex(battery(15, 1, 0xFF)), concat!("00000008", "07000055", "0f", "01", "ff", "00"));
}

#[test]
fn sizes_and_channels() {
    let all = [
        (arrival(5, 1, 0, 0), 16, 0x15),
        (state(&st(6)), 34, 0x16),
        (touch(7, UP, 0, 1, 0.0, 0.0, 0.0), 28, 0x17),
        (motion(8, ACCEL, 0.0, 0.0, 0.0), 24, 0x28),
        (battery(9, 2, 50), 12, 0x19),
    ];
    for (p, total, ch) in &all {
        // SPEC input section 7: total bytes, size field = total - 4
        assert_eq!(p.len(), *total);
        assert_eq!(u32::from_be_bytes(p[..4].try_into().unwrap()) as usize, total - 4);
        assert_eq!(channel(p), *ch);
    }
    assert_eq!(channel(&state(&st(15))), 0x1f);
    assert_eq!(channel(&motion(15, GYRO, 0.0, 0.0, 0.0)), 0x2f);
}

#[test]
#[should_panic]
fn controller_number_above_15_is_a_bug() {
    battery(16, 0, 0);
}

#[test]
fn feedback_golden() {
    // trigger rumble: controller 1 | left 0x1234 | right 0xabcd
    assert_eq!(decode_feedback(TRIGGER_RUMBLE, &hex::decode(concat!("0100", "3412", "cdab")).unwrap()), Some(Feedback::TriggerRumble { controller: 1, left: 0x1234, right: 0xABCD }));
    // motion enable: controller 2 | 250 Hz | gyro; then rate 0 (stop) for accel on controller 0x0102
    assert_eq!(decode_feedback(MOTION_ENABLE, &hex::decode(concat!("0200", "fa00", "02")).unwrap()), Some(Feedback::MotionEnable { controller: 2, rate_hz: 250, sensor: 2 }));
    assert_eq!(decode_feedback(MOTION_ENABLE, &hex::decode(concat!("0201", "0000", "01")).unwrap()), Some(Feedback::MotionEnable { controller: 0x0102, rate_hz: 0, sensor: 1 }));
    // LED: controller 0x0102 | r 255 | g 128 | b 1
    assert_eq!(decode_feedback(LED, &hex::decode(concat!("0201", "ff", "80", "01")).unwrap()), Some(Feedback::Led { controller: 0x0102, rgb: [255, 128, 1] }));
    // adaptive triggers: controller 3 | flags 0x0c | left type 0x21 | right type 0x22 | 10 bytes | 10 bytes
    let p = hex::decode(concat!("0300", "0c", "21", "22", "0102030405060708090a", "0b0c0d0e0f1011121314")).unwrap();
    let want = Feedback::AdaptiveTriggers {
        controller: 3,
        flags: 0x0c,
        left_type: 0x21,
        right_type: 0x22,
        left: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        right: [11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
    };
    assert_eq!(p.len(), 25);
    assert_eq!(decode_feedback(ADAPTIVE_TRIGGERS, &p), Some(want));
}

#[test]
fn feedback_short_and_garbage_input_does_not_panic() {
    let full: [(u16, Vec<u8>); 4] = [
        (TRIGGER_RUMBLE, vec![1; 6]),
        (MOTION_ENABLE, vec![1; 5]),
        (LED, vec![1; 5]),
        (ADAPTIVE_TRIGGERS, vec![1; 25]),
    ];
    for (ty, p) in &full {
        for n in 0..p.len() {
            assert_eq!(decode_feedback(*ty, &p[..n]), None, "type {ty:#x} accepted {n} bytes");
        }
        assert!(decode_feedback(*ty, p).is_some());
        // trailing bytes are tolerated
        assert!(decode_feedback(*ty, &[p.clone(), vec![9; 7]].concat()).is_some());
    }
    assert_eq!(decode_feedback(0x010b, &[0; 10]), None); // rumble belongs to control.rs
    assert_eq!(decode_feedback(0xFFFF, &[]), None);
    // a cheap deterministic fuzz: every type, every length up to 40, every byte pattern 0x00/0xff/0xa5
    for ty in [TRIGGER_RUMBLE, MOTION_ENABLE, LED, ADAPTIVE_TRIGGERS, 0, 0x5504] {
        for len in 0..40 {
            for b in [0u8, 0xFF, 0xA5] {
                decode_feedback(ty, &vec![b; len]);
            }
        }
    }
}
