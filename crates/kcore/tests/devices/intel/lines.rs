//! "Interrupts that arrive on lines come from the interrupt controllers, and work as before."
//! The harness checks after each step that all lines of the scene arrive. These tests check
//! that it would notice a mistake, and that no device can imitate a line.

use std::collections::BTreeSet;

use super::hand::{self, register};
use super::pretend::{boot, line};
use super::{laptop, scenes};
use crate::numbers::*;
use crate::unit::{Iommu, Sent};

const VECTOR: u64 = 0x51;

fn arrives(vector: u64) -> Option<BTreeSet<Sent>> {
    let processor = PROCESSOR;
    Some(BTreeSet::from([Sent::Interrupt { vector, processor }]))
}

/// Section 5.1.5.1: the register and the entry must agree, and no other device can use it.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_register_must_match_its_entry() {
    for stays_active in [false, true] {
        let mut paper = boot(&laptop(&Scene::with_iommu()));
        let [low, high] = hand::interrupt(Scene::CONTROLLER, VECTOR, PROCESSOR);
        let level = if stays_active { hand::LEVEL } else { 0 };
        let ram = &mut paper.copies;
        ram.boot(hand::interrupt_at(200), &[low | level, high]);
        let right = register(200, VECTOR, stays_active, stays_active);
        assert_eq!(paper.line(Scene::CONTROLLER, right), arrives(VECTOR));
        assert_ne!(paper.line(24, right), arrives(VECTOR));
        for bit in 0..64 {
            let sent = paper.line(Scene::CONTROLLER, right ^ 1 << bit);
            // The end of an interrupt is announced with the vector, but only for lines that
            // stay active. Bits 12 and 14 can only be read, and 13 says which voltage means
            // active.
            let is_free = matches!(bit, 12..=14) || bit < 8 && !stays_active;
            assert_eq!(sent == arrives(VECTOR), is_free, "bit {bit}");
        }
    }
}

/// The largest index needs bit 11 of the register.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_register_holds_16_bits_of_the_index() {
    let word = register(0x8001, 0, false, false);
    assert_eq!(word, 1 << 49 | 1 << 48 | 1 << 11);
}

/// A device tries all entries of the table at boot. None of them is for it.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn no_device_can_imitate_a_line() {
    let ram = |_| None;
    for scene in scenes(&Scene::with_iommu()) {
        let mut paper = boot(&scene);
        for line_of in &scene.lines {
            let register = line(&scene, line_of.number).unwrap();
            let vector = vector_of(line_of.number);
            assert_eq!(paper.line(line_of.place, register), arrives(vector));
        }
        for place in [24, 25, Scene::IOMMU, Scene::CONTROLLER + 1] {
            for index in 0..300 {
                let sent = paper.message(&ram, place, hand::MESSAGE, index);
                assert_eq!(sent, BTreeSet::from([Sent::Blocked]), "{index}");
            }
        }
    }
}
