//! "What the firmware asks for": a device that reaches areas of RAM until somebody connects it.

use crate::numbers::*;
use crate::os::{Os, check_on};

const KEYBOARD: u16 = 0x0040;
const SCREEN: u16 = 0x0050;
/// 3 Pages, across the border of two tables of level 1.
const AREA: u64 = 0x3f_f000;
const LAST_PAGE: u64 = AREA + 0x2000;

/// Two devices use the same area, and one has two.
fn scene() -> Scene {
    Scene {
        areas: vec![(KEYBOARD, AREA, 3), (SCREEN, AREA, 3)],
        ..Scene::with_iommu()
    }
}

fn is_allowed(os: &mut Os, place: u16) {
    os.reaches(place, AREA, AREA, true);
    os.reaches(place, LAST_PAGE + 0xfff, LAST_PAGE + 0xfff, true);
    os.is_blocked(place, AREA - 1);
    os.is_blocked(place, LAST_PAGE + 0x1000);
}

/// "Until somebody connects such a device, it reaches exactly these areas." What others do
/// changes nothing.
#[test]
fn a_device_reaches_its_areas() {
    check_on(&scene(), |os| {
        is_allowed(os, KEYBOARD);
        os.is_blocked(24, AREA);
        os.makes(DEVICE_SPACE, 70);
        os.does(CONNECT_DEVICE, &[DEVICES, 24, 70]);
        os.does(REVOKE, &[70]);
        is_allowed(os, KEYBOARD);
        is_allowed(os, SCREEN);
        // It has no numbers for messages, because nobody can give it one.
        let message = [INTERRUPTS, 128, DEVICES, KEYBOARD.into()];
        assert_eq!(os.call(MESSAGE_OF, &message), NOT_CONNECTED);
    });
}

/// "After the first `connect_device` for this place, only the connection counts."
#[test]
fn a_connection_ends_the_areas_for_good() {
    check_on(&scene(), |os| {
        os.makes(DEVICE_SPACE, 70);
        os.does(CONNECT_DEVICE, &[DEVICES, KEYBOARD.into(), 70]);
        os.is_blocked(KEYBOARD, AREA);
        os.does(REVOKE, &[70]);
        os.is_blocked(KEYBOARD, AREA);
        is_allowed(os, SCREEN);
    });
}

/// "So with 0, it takes these areas away, also if there was no connection."
#[test]
fn zero_ends_the_areas() {
    check_on(&scene(), |os| {
        os.does(CONNECT_DEVICE, &[DEVICES, KEYBOARD.into(), 0]);
        os.is_blocked(KEYBOARD, AREA);
        os.is_blocked(KEYBOARD, LAST_PAGE);
        is_allowed(os, SCREEN);
        os.does(CONNECT_DEVICE, &[DEVICES, SCREEN.into(), 0]);
        os.is_blocked(SCREEN, AREA);
    });
}

/// A call that fails changes nothing.
#[test]
fn a_failed_call_keeps_the_areas() {
    check_on(&scene(), |os| {
        let empty = [DEVICES, KEYBOARD.into(), 70];
        assert_eq!(os.call(CONNECT_DEVICE, &empty), EMPTY_SLOT);
        let wrong = [DEVICES, KEYBOARD.into(), POOL];
        assert_eq!(os.call(CONNECT_DEVICE, &wrong), WRONG_KIND);
        os.does(NARROW, &[DEVICES, 20, 24, 1]);
        assert_eq!(
            os.call(CONNECT_DEVICE, &[20, KEYBOARD.into(), 0]),
            OUT_OF_RANGE
        );
        is_allowed(os, KEYBOARD);
    });
}
