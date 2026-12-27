//! Reading a line from the terminal.

use alloc::string::String;
use alloc::vec::Vec;

use protocol::Failure;
use protocol::terminal::Way;
use runtime::files::Files;
use runtime::root::RootCalls;
use runtime::terminal::Terminal;

use crate::completion::{complete, in_columns};
use crate::editor::{Editor, Event};
use crate::running::Signals;
use crate::view::View;

/// What somebody has typed.
pub enum Typed {
    /// A line.
    Line(String),
    /// Ctrl+C.
    Nothing,
    /// Ctrl+D in an empty line.
    End,
}

/// The line that is typed, and what the terminal shows of it.
#[derive(Debug)]
pub struct Typing {
    /// The line and those before it.
    editor: Editor,
    /// What is on the screen.
    view: View,
}

impl Typing {
    /// Starts with an empty line.
    pub fn new(view: View) -> Self {
        Self {
            editor: Editor::new(),
            view,
        }
    }

    /// Shows the prompt, and reads until a line is finished.
    ///
    /// # Errors
    /// If the terminal does not answer any more, or this program may not read its keys.
    pub fn read<C: RootCalls>(
        &mut self,
        prompt: &str,
        terminal: Terminal<'_, C>,
        files: Files<'_, C>,
        signals: &mut impl Signals,
        print: impl Fn(&str) -> Result<(), Failure>,
    ) -> Result<Typed, Failure> {
        // A name in the prompt can have characters that would control the terminal.
        let visible = |character: char| {
            if character.is_control() {
                '?'
            } else {
                character
            }
        };
        let prompt: Vec<char> = prompt.chars().map(visible).collect();
        terminal.set_way(Way::Keys)?;
        let mut out = String::new();
        self.view.begin(&mut out);
        loop {
            // First all keys that are there. So a long text that somebody pastes, or has typed
            // ahead, is drawn once.
            while let Some(key) = terminal.next_key()? {
                let typed = match self.editor.key(key) {
                    Event::Nothing => continue,
                    Event::Clear => {
                        self.view.clear(&mut out);
                        continue;
                    }
                    Event::Complete(is_second) => {
                        self.complete(files, is_second, &prompt, &mut out);
                        continue;
                    }
                    Event::Finished => {
                        self.view.end(&self.text(&prompt), &mut out);
                        Typed::Line(self.editor.take())
                    }
                    Event::Forget => {
                        let mut text = self.text(&prompt);
                        text.extend("^C".chars());
                        self.view.end(&text, &mut out);
                        self.editor.forget();
                        Typed::Nothing
                    }
                    Event::End => {
                        self.view.end(&self.text(&prompt), &mut out);
                        Typed::End
                    }
                };
                print(&out)?;
                return Ok(typed);
            }
            let cursor = prompt.len().saturating_add(self.editor.cursor());
            self.view.draw(&self.text(&prompt), cursor, &mut out);
            if !out.is_empty() {
                print(&out)?;
                out.clear();
            }
            signals.wait()?;
        }
    }

    /// Returns everything that belongs on the screen.
    fn text(&self, prompt: &[char]) -> Vec<char> {
        [prompt, self.editor.line()].concat()
    }

    /// Completes the word before the cursor. If nobody knows how, a second Tab lists all names
    /// that fit.
    fn complete(
        &mut self,
        files: Files<'_, impl RootCalls>,
        is_second: bool,
        prompt: &[char],
        out: &mut String,
    ) {
        let Some(completion) = complete(&self.editor.before_cursor(), &files) else {
            return;
        };
        match completion.text {
            Some(text) => self.editor.replace(completion.start, &text),
            None if is_second => {
                self.view.end(&self.text(prompt), out);
                out.push_str(&in_columns(&completion.names, self.view.columns()));
            }
            None => {}
        }
    }
}
