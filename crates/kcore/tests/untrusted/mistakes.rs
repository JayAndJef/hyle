//! Tests of the tests: each mistake of the stand-in is noticed.

use crate::numbers::*;
use crate::os::*;
use crate::pretend::Mistake;
use crate::sequences::notice;

/// The random sequences notice every mistake.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn random_sequences_notice_every_mistake() {
    let missed: Vec<Mistake> = { Mistake::ALL.into_iter() }
        .filter(|mistake| !notice(*mistake, false))
        .collect();
    assert_eq!(missed, []);
}

/// The processor on paper knows nothing about the moments of the page. It notices alone what
/// really leaves guesses behind, and finds nothing wrong with forgetting too often.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn the_processor_on_paper_notices_what_leaks() {
    use Mistake::*;
    let moments = [
        NeverForgets,
        FirstRunIsSafe,
        OnlyMarkedCount,
        OnlyUnmarkedCount,
        AlwaysForgets,
        ForgetsForAll,
        SleepCounts,
        InterruptCounts,
        LongCallCounts,
        DeathCounts,
        StartCounts,
        TellsOldMark,
    ];
    let noticed: Vec<Mistake> = { moments.into_iter() }
        .filter(|mistake| notice(*mistake, true))
        .collect();
    // With `OnlyUnmarkedCount`, nothing leaks: at the entry from the other marked Thread, the
    // processor has forgotten everything already. The page still asks for a second time.
    assert_eq!(
        noticed,
        [NeverForgets, FirstRunIsSafe, OnlyMarkedCount, TellsOldMark]
    );
}

/// A dead Thread was the last one that ran. The kernel must not take a new one at the same
/// address for it. This is the only way to see that: the new one was made while the processor
/// still held the old one's guesses, and the maker did not count.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn an_old_address_is_noticed() {
    let scene = Scene::new(&[5]);
    let mut os = Os::boot(&scene, Subject::Broken(Mistake::OnlyMarkedCount));
    os.does(&[distrust(1), start(1)]);
    os.leaves_with(&wait(BELL));
    os.interrupt();
    os.does(&[destroy(1), make(1, 0), distrust(1)]);
    os.does(&[attach(1, 1, TABLE), attach(1, 2, SPACE), start(1)]);
    let ask = Cause::Call(Box::new(wait(BELL).0));
    let problem = os.try_to_enter(&ask, PLENTY, 1).unwrap_err();
    assert!(problem.contains("forget: false"), "{problem}");
}
