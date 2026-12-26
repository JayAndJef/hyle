//! Untrusted programs. Whether the processor really forgets something, no program can see.

use orders::{Order, failure, name, post};
use protocol::programs::{Permission, ProgramState};
use protocol::{Error, ProgramNumber};
use runtime::root::{MarkError, Root};

use crate::{HELPER, Init, passed};

/// The limit of a program that has another one, in Pages.
const PARENT: u64 = 1000;

/// Returns the program that this one has created. There is only one.
fn child_of(root: &Root, creator: ProgramNumber) -> ProgramNumber {
    let mut last = creator.get();
    while let Some(note) = root.next_program(last).unwrap() {
        if note.creator == Some(creator) {
            assert_eq!(note.state, ProgramState::New);
            return note.program;
        }
        last = note.program.get();
    }
    panic!("{creator:?} has no program");
}

impl Init {
    /// Marks a program, and looks who is untrusted then. Without protection, it checks that
    /// nobody gets a mark.
    pub fn distrust(&mut self) {
        let root = self.root;
        let refused = |error| Err(MarkError::Failed(failure(error)));
        let missing = ProgramNumber::new(ProgramNumber::MAX).unwrap();
        assert_eq!(root.mark_untrusted(missing), refused(Error::NotFound));
        let nobody = root.is_untrusted(missing);
        assert_eq!(nobody, Err(failure(Error::NotFound)));
        assert_eq!(root.is_untrusted(ProgramNumber::INIT), Ok(false));

        // Both programs do the same, one after the other. So the second one gets what the first
        // one has left, but not its mark.
        let services = [post::SERVICE, example::SERVICE];
        let services = services.map(|service| (name(service), Permission::Connect));
        let mut protects = true;
        for is_marked in [true, false] {
            let loaded = self.load(self.helper, PARENT, HELPER, &services).unwrap();
            let program = loaded.program;
            assert_eq!(root.is_untrusted(program), Ok(false));
            if is_marked {
                match root.mark_untrusted(program) {
                    Ok(()) => assert_eq!(root.mark_untrusted(program), Ok(())),
                    Err(MarkError::NoProtection) => protects = false,
                    Err(MarkError::Failed(failure)) => panic!("{failure:?}"),
                }
            }
            let expected = Ok(is_marked && protects);
            assert_eq!(root.is_untrusted(program), expected);
            let order = Order::HaveChild.encode();
            assert_eq!(root.begin(program, loaded.start, order), Ok(()));
            assert_eq!(root.mark_untrusted(program), refused(Error::NotAllowed));
            // It has asked servers for something by now, and waits.
            self.settle();
            assert_eq!(root.is_untrusted(program), expected);
            assert_eq!(root.is_untrusted(child_of(&root, program)), expected);
            self.send(program, [0; 2]);
            self.expect(program, 0);
            let gone = root.is_untrusted(program);
            assert_eq!(gone, Err(failure(Error::NotFound)));
        }
        if protects {
            passed!("an untrusted program works, and what it creates is untrusted too");
        } else {
            passed!("without protection from the kernel, no program can be marked");
            runtime::println!(
                "init: NOT TESTED: untrusted programs, from which this processor offers no protection"
            );
        }
    }
}
