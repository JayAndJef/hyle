//! A processor on paper that learns from whatever runs. It checks rule 32: "An untrusted program
//! finds and leaves no targets of jumps." and "At each return to a marked Thread, the buffers are
//! clear."
//!
//! It does what the page says that the kernel does with the two answers, and then looks whether
//! any guesses are left that must not be there. So it notices a processor that forgets too
//! rarely, for another reason than the model. That it forgets too often is no harm here.

use std::collections::BTreeSet;

use crate::numbers::Next;

/// Who has taught the processor something: a Thread, and whether it was marked then.
type Teacher = (usize, bool);

/// The processor.
#[derive(Clone, Debug, Default)]
pub struct Paper {
    /// Whose guesses are left. Those of the kernel are not here: the page lets them stay.
    guesses: BTreeSet<Teacher>,
    /// What the kernel has been told about the Thread that runs. It looks at nothing else when it
    /// is entered.
    is_marked: bool,
    /// Whether the buffers hold something.
    has_leftovers: bool,
    /// How often the guesses and the buffers were cleared.
    pub cleared: (u64, u64),
}

impl Paper {
    /// A program enters the kernel. It has run, so its guesses are there.
    pub fn enters(&mut self) -> Result<(), String> {
        if self.is_marked {
            self.guesses.clear();
            self.cleared.0 += 1;
        }
        self.is_marked = false;
        self.has_leftovers = true;
        // "Before the kernel makes such a jump, it has forgotten those of a marked one."
        match self.guesses.iter().find(|(_, is_marked)| *is_marked) {
            Some(teacher) => Err(format!("the kernel jumps where {teacher:?} wants")),
            None => Ok(()),
        }
    }

    /// The kernel returns to this Thread, which is marked or not, with what it was told.
    pub fn leaves(&mut self, thread: usize, is_marked: bool, next: Next) -> Result<(), String> {
        if next.forget {
            self.guesses.clear();
            self.cleared.0 += 1;
        }
        self.is_marked = next.is_marked;
        if next.is_marked {
            self.has_leftovers = false;
            self.cleared.1 += 1;
        }
        // "Before a marked Thread runs, the processor has forgotten where the returns and
        // indirect jumps of other Threads lead." And before another one runs, those of a marked
        // one.
        let mut others = { self.guesses.iter() }.filter(|(teacher, _)| *teacher != thread);
        if let Some(teacher) = others.find(|(_, was_marked)| is_marked || *was_marked) {
            return Err(format!("{thread} finds the guesses of {teacher:?}"));
        }
        if is_marked && self.has_leftovers {
            return Err(format!("{thread} finds something in the buffers"));
        }
        self.guesses.insert((thread, is_marked));
        Ok(())
    }
}
