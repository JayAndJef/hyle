# Writing guide

This guide covers the pages in `docs/`, doc comments, `SAFETY` comments and milestone reports.

**The reader** is a programmer who knows Rust but is new to kernels and seL4.

## Words

- Write plain, short sentences in the active voice. Say who does what: "the kernel clears the page", not "the page is cleared".
- Use one name per thing, everywhere: Page, PageTable, CapTable, Thread, slot, capability. The [glossary](spec/glossary.md) defines each one and gives seL4's name for it once.
- Explain or link a term where a page first uses it. Expand abbreviations the first time.
- Leave out filler such as `simply`, `just`, `robust` and `seamless`. Do not call something "fast" or "safe" unless the text says why.
- Prefer a number or a named thing to a general word: "at most 256 objects", not "a limited number".
- Split sentences longer than about 30 words.

## Structure

- Start with what the thing is and why it exists. Then say how it works, then give the details.
- Give every concept page one worked example with real values, such as slot numbers and addresses. Show the state before and after.
- Use a table to compare things, numbered steps for a sequence, and [a picture](#pictures) for how things connect. Otherwise use prose.
- Keep a page to one topic. Split it when it no longer reads in one sitting.
- Put what is missing, assumed or untested near the top. Never bury it in a list of details.

## Pages in `how/`

These explain how the system works to somebody who knows Rust and Linux, but no kernels. Each has one topic, one picture, one example with real values, about 500 words, and links to the exact pages at its end. Say what is different on Linux where that helps.

## Pictures

| Use | For |
|---|---|
| Mermaid, `flowchart` | Who asks whom, and where something goes |
| Mermaid, `sequenceDiagram` | Who does what after whom |
| An SVG file in `docs/pictures` | Memory and time, where lengths mean something. `draw.py` there draws them |
| Text in a code block | A few names with arrows, in doc comments and in pages about the inside |

- **A sentence before the picture says what to look at,** and what an arrow means.
- **Nothing is only in the picture.** The text or a table says it too, for whoever cannot see it.
- **Keep it small:** at most about 9 boxes or 5 participants. Leave out the rest, and say so.
- **Every arrow and number must be true.** Look at the specification and at the code before you draw one. Whoever changes either looks at the picture too.
- An SVG file has a light background of its own, and a text for `alt` that says what it shows.

A block of Mermaid looks like this. GitHub shows it as a picture too:

````markdown
The arrow goes from the client to its server:

```mermaid
flowchart LR
    shell["A shell"] --> files["files"]
    files --> disk["disk"]
```
````

The site knows three kinds of boxes besides the usual one, each with a colour. Write them behind the box: `kernel["The kernel"]:::kernel`, `:::device` for hardware, and `:::untrusted`. GitHub ignores them, so a colour never says anything that is not in the text.

**Look at each new picture** in a light and in a dark theme: `cargo xtask docs`, then the brush at the top of the page. If a picture has a mistake, the site shows its text with a red edge instead.

## Doc comments

- The first line says what the item does, in one sentence, without repeating its name.
- After that, where they apply, use the standard Rust headings:

| Heading | What goes there |
|---|---|
| `# Safety` | What the caller must ensure before calling an `unsafe` function |
| `# Errors` | Each error and when it happens |
| `# Panics` | When it panics, which should be very rare |
| `# Examples` | A short example, which runs as a test. Give one wherever a reader could misunderstand the signature |

- Name the numbered [invariants](spec/invariants.md) an operation relies on or keeps.
- A `SAFETY` comment gives the actual reason this use is sound. It does not restate the rule.
- Comments explain why. They do not narrate what the code already says, or describe earlier versions of it.
- Comments are full sentences with a capital letter and a period.

**Bad:**

> Performs the retype operation on the untyped.

**Good:**

> Turns part of an untyped into `count` new objects and puts a capability for each into the caller's empty slots. Fails without changing anything if they do not fit.

## Assumptions

A proof tool believes whatever it is told to assume, and a skipped test always passes. So each of these needs a written reason:

- An assumption in a proof has a `// TRUST:` comment directly above it, saying why it holds.
- `#[expect]` and `#[ignore]` carry a `reason`. `#[allow]` is not permitted.

`cargo xtask trust` lists them. It searches for the names that proof tools and Rust use for such things, so a new tool or a new version may need a new name added in `xtask/src/trust.rs`.

## What is checked

`cargo xtask check` rejects a short list of filler words, broken links, pages missing from the site, and assumptions without a reason. It rejects a picture in Mermaid that is empty, has no sentence before it, begins with an unknown kind, has more than 5 participants, or leaves a bracket or a `subgraph` open. It also rejects missing docs and headings in `kcore`, `abi` and `kernel`, but not on private functions of `xtask`.

**It cannot see** whether a picture is drawn at all, because only a browser can run the library. Other mistakes in its text, texts that overlap, and a picture that is not true pass too. Nobody notices either if an SVG file is older than `draw.py`.

A reviewer checks the rest: they read each changed page as the reader described above, and list anything they had to guess.
