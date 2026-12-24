//! `Frames` alone: `fits` promises exactly what can be taken.

use root::fake::Fake;
use root::frames::{ChunkNote, Frames, Need};
use root::machine::{Chunk, Frame, Parts};

/// Takes blocks, and returns whether there were enough. `taken` gets the halves and the
/// quarters.
fn take(
    frames: &mut Frames,
    fake: &mut Fake,
    need: Need,
    taken: &mut (Vec<Frame>, Vec<Frame>, Vec<Chunk>),
) -> bool {
    for _ in 0..need.halves {
        match frames.take(fake, Parts::Halves) {
            Some(block) => taken.0.push(block),
            None => return false,
        }
    }
    for _ in 0..need.frames {
        match frames.take(fake, Parts::Quarters) {
            Some(block) => taken.1.push(block),
            None => return false,
        }
    }
    for _ in 0..need.chunks {
        match frames.take_chunk() {
            Some(chunk) => taken.2.push(chunk),
            None => return false,
        }
    }
    true
}

/// Every way to need up to 2 chunks, 5 halves and 9 frames.
fn needs() -> impl Iterator<Item = Need> {
    (0..=2).flat_map(|chunks| {
        (0..=5).flat_map(move |halves| {
            (0..=9).map(move |frames| Need {
                chunks,
                halves,
                frames,
            })
        })
    })
}

#[test]
fn fits_says_exactly_what_can_be_taken() {
    // With 4 chunks, of which some blocks are in use already.
    for (halves, quarters) in (0..=3).flat_map(|h| (0..=5).map(move |q| (h, q))) {
        for need in needs() {
            let mut notes = [ChunkNote::EMPTY; 4];
            let mut frames = Frames::new(&mut notes).unwrap();
            let mut fake = Fake::new(4, 0);
            let mut taken = (Vec::new(), Vec::new(), Vec::new());
            let before = Need {
                chunks: 0,
                halves,
                frames: quarters,
            };
            assert!(take(&mut frames, &mut fake, before, &mut taken));
            assert_eq!(frames.free_frames(), 16 - 2 * halves - quarters);
            let fits = frames.fits(need);
            let worked = take(&mut frames, &mut fake, need, &mut taken);
            assert_eq!(fits, worked, "{halves} and {quarters} in use, {need:?}");

            // No frame was given out twice.
            let (halves, quarters, chunks) = taken;
            let second = halves.iter().map(|half| Frame(half.0 + 1));
            let whole = chunks
                .iter()
                .flat_map(|c| (0..4).map(|n| Frame(4 * c.0 + n)));
            let all = halves.iter().copied().chain(second).chain(whole);
            let mut all: Vec<_> = all.chain(quarters.iter().copied()).collect();
            let count = all.len();
            all.sort_unstable();
            all.dedup();
            assert_eq!(all.len(), count);

            // Everything comes back, here in another order than it was taken.
            for block in quarters.into_iter().rev().chain(halves) {
                frames.give_back(&mut fake, block);
            }
            for chunk in chunks {
                // `Fake` knows a chunk as used only after it has become a CapTable.
                use root::machine::{Machine, Place};
                fake.make_cap_table(chunk, Place::new(chunk.0 as usize).unwrap());
                frames.give_back_chunk(&mut fake, chunk);
            }
            assert_eq!(frames.free_frames(), 16);
        }
    }
}

#[test]
fn no_ram_is_no_problem() {
    let mut frames = Frames::new(&mut []).unwrap();
    assert_eq!(frames.free_frames(), 0);
    assert!(frames.fits(Need::default()));
    assert_eq!(frames.take_chunk(), None);
    assert_eq!(frames.take(&mut Fake::new(0, 0), Parts::Halves), None);
}
