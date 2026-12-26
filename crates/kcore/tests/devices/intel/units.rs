//! What a computer with several IOMMUs of Intel must do, one test for each statement.

use super::{GRAPHICS, all_named, laptop};
use crate::numbers::*;
use crate::os::{Os, Subject};

const SPACE_SLOT: u64 = 70;
const PAGE_SLOT: u64 = 60;
const TABLES: u64 = 80;
const AT: u64 = 0x1000_0000;
/// Devices behind different IOMMUs.
const DISK: u16 = 24;
const NETWORK: u16 = 25;

fn check_on(scene: &Scene, test: impl Fn(&mut Os)) {
    for subject in [Subject::Pretend, Subject::Core] {
        test(&mut Os::boot(scene, subject, None));
    }
}

fn check(test: impl Fn(&mut Os)) {
    check_on(&laptop(&Scene::with_iommu()), test);
}

/// "Such devices stay blocked, and `connect_device` refuses them with `InvalidDevice`." All
/// others work.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_device_without_protected_caches_stays_blocked() {
    check(|os| {
        os.makes(DEVICE_SPACE, SPACE_SLOT);
        let graphics = u64::from(GRAPHICS);
        // The place is checked before the space, and also for 0.
        for space in [SPACE_SLOT, 0, 71, POOL] {
            let connect = [DEVICES, graphics, space];
            assert_eq!(os.call(CONNECT_DEVICE, &connect), INVALID_DEVICE);
        }
        let message = [INTERRUPTS, 128, DEVICES, graphics];
        assert_eq!(os.call(MESSAGE_OF, &message), NOT_CONNECTED);
        os.does(NARROW, &[DEVICES, 20, graphics + 1, 1]);
        let connect = [20, graphics, SPACE_SLOT];
        assert_eq!(os.call(CONNECT_DEVICE, &connect), OUT_OF_RANGE);
        for address in [0, AT, POOL_START] {
            os.is_blocked(GRAPHICS, address);
        }
        os.does(CONNECT_DEVICE, &[DEVICES, graphics + 1, SPACE_SLOT]);
    });
}

/// "It refuses only the places of the IOMMUs and of the interrupt controllers, […] and with
/// Intel's IOMMUs those that none covers." Nobody can limit a device that appears there later.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_place_without_an_iommu_is_refused() {
    check_on(&all_named(&Scene::with_iommu()), |os| {
        os.makes(DEVICE_SPACE, SPACE_SLOT);
        for place in [0, 23, 26, 33, 0x0100, 0xffff] {
            // The place is checked before the space, and also for 0.
            for space in [SPACE_SLOT, 0, 71, POOL] {
                let connect = [DEVICES, place, space];
                assert_eq!(os.call(CONNECT_DEVICE, &connect), INVALID_DEVICE);
            }
            let message = [INTERRUPTS, 128, DEVICES, place];
            assert_eq!(os.call(MESSAGE_OF, &message), NOT_CONNECTED);
        }
        // Whoever does not hold a place hears nothing about it.
        os.does(NARROW, &[DEVICES, 20, 24, 1]);
        let connect = [20, 26, SPACE_SLOT];
        assert_eq!(os.call(CONNECT_DEVICE, &connect), OUT_OF_RANGE);
        // All that are named work.
        os.makes(PAGE, PAGE_SLOT);
        os.maps_tables(SPACE_SLOT, AT, TABLES);
        os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, AT, READ | WRITE]);
        let at = os.model.object(PAGE_SLOT).unwrap();
        for place in [24, 25, 32] {
            os.does(CONNECT_DEVICE, &[DEVICES, place.into(), SPACE_SLOT]);
            os.reaches(place, AT, at, true);
        }
    });
}

/// Two sentences of the page meet here: "such devices stay blocked", and "until somebody
/// connects such a device, it reaches exactly these areas", with a graphics chip as the
/// example. This test takes the second one, because it is about areas. Nobody can end that.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_graphics_chip_keeps_its_picture() {
    const PICTURE: u64 = 0x7c00_0000;
    let scene = Scene {
        areas: vec![(GRAPHICS, PICTURE, 2)],
        ..laptop(&Scene::with_iommu())
    };
    check_on(&scene, |os| {
        os.reaches_past_caches(GRAPHICS, PICTURE + 0x1fff);
        let connect = [DEVICES, GRAPHICS.into(), 0];
        assert_eq!(os.call(CONNECT_DEVICE, &connect), INVALID_DEVICE);
        os.reaches_past_caches(GRAPHICS, PICTURE);
        os.is_blocked(GRAPHICS, PICTURE - 1);
        os.is_blocked(GRAPHICS, PICTURE + 0x2000);
        os.is_blocked(DISK, PICTURE);
    });
}

/// "When `unmap`, `delete`, `revoke` or `connect_device` returns, the device cannot use the old
/// mapping any more", behind whichever IOMMU it is.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn all_iommus_forget_a_shared_space() {
    check(|os| {
        os.makes(DEVICE_SPACE, SPACE_SLOT);
        for place in [DISK, NETWORK, 0x0100] {
            os.does(CONNECT_DEVICE, &[DEVICES, place.into(), SPACE_SLOT]);
        }
        os.makes(PAGE, PAGE_SLOT);
        os.maps_tables(SPACE_SLOT, AT, TABLES);
        let at = os.model.object(PAGE_SLOT).unwrap();
        for _ in 0..2 {
            os.does(MAP_PAGE, &[PAGE_SLOT, SPACE_SLOT, AT, READ | WRITE]);
            for place in [DISK, NETWORK, 0x0100] {
                os.reaches(place, AT, at, true);
            }
            os.does(UNMAP, &[PAGE_SLOT]);
            for place in [DISK, NETWORK, 0x0100] {
                os.is_blocked(place, AT);
            }
        }
    });
}

/// "A number belongs to at most one device." The old and the new one are behind different
/// IOMMUs, which share the table.
#[test]
#[cfg_attr(miri, ignore = "the paper IOMMUs are too slow")]
fn a_number_moves_between_iommus() {
    check(|os| {
        os.makes(DEVICE_SPACE, SPACE_SLOT);
        for place in [DISK, NETWORK] {
            os.does(CONNECT_DEVICE, &[DEVICES, place.into(), SPACE_SLOT]);
        }
        for (new, old) in [(DISK, NETWORK), (NETWORK, DISK), (DISK, NETWORK)] {
            os.does(MESSAGE_OF, &[INTERRUPTS, 140, DEVICES, new.into()]);
            os.can_send(new, 140, true);
            os.can_send(old, 140, false);
        }
        os.does(REVOKE, &[SPACE_SLOT]);
        os.can_send(DISK, 140, false);
    });
}
