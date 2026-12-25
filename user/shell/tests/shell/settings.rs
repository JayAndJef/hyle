//! The setting on the start page, and the prompt that it makes.

use shell::{Ignored, Settings};

use crate::stand_ins::with_shell;

/// Reads settings, and returns what the log would say.
fn read<'a>(words: &[&'a str]) -> (Settings, Vec<Ignored<'a>>) {
    let mut ignored = Vec::new();
    let settings = Settings::read(words.iter().copied(), |word| ignored.push(word));
    (settings, ignored)
}

#[test]
fn the_prompt_can_be_chosen() {
    for (words, expected) in [
        (&[][..], "/home/a$ "),
        (&["shell"], "/home/a$ "),
        // Word 0 is the name of the shell, whatever it says.
        (&["prompt=x"], "/home/a$ "),
        (&["shell", "prompt=> "], "> "),
        (&["shell", "prompt="], ""),
        (&["shell", "prompt={folder}{folder}="], "/home/a/home/a="),
        // Nothing else stands for something.
        (
            &["shell", "prompt={Folder} {} { folder }"],
            "{Folder} {} { folder }",
        ),
        (&["shell", "prompt=1", "prompt=2"], "2"),
    ] {
        let (settings, ignored) = read(words);
        assert_eq!(ignored, [], "{words:?}");
        assert_eq!(settings.prompt("/home/a"), expected, "{words:?}");
    }
    // The name of the folder is not looked at again.
    let (settings, _) = read(&["shell", "prompt=<{folder}>"]);
    assert_eq!(settings.prompt("/{folder}"), "</{folder}>");
}

#[test]
fn a_wrong_setting_changes_nothing() {
    let most = format!("prompt={}", "é".repeat(50));
    let too_long = format!("{most}a");
    assert_eq!(read(&["shell", &most]).0.prompt("/"), "é".repeat(50));
    let expected = (Settings::default(), vec![Ignored::Senseless(&too_long)]);
    assert_eq!(read(&["shell", &too_long]), expected);
    for word in ["", "prompt", "Prompt=x", "folder=/", "=x"] {
        let expected = (Settings::default(), vec![Ignored::Unknown(word)]);
        assert_eq!(read(&["shell", word]), expected);
    }
    // It keeps the value that made sense.
    let (settings, ignored) = read(&["shell", "prompt=> ", &too_long]);
    assert_eq!(settings.prompt("/"), "> ");
    let text = ignored[0].to_string();
    assert_eq!(text, format!("the value makes no sense: {too_long}"));
}

/// The names of the page, and what is built in, are the same in the file of the user.
#[test]
fn it_is_what_the_user_can_write() {
    let user = settings::User::default();
    let word = format!("prompt={}", user.prompt);
    assert_eq!(read(&["shell", &word]), (Settings::default(), vec![]));
}

#[test]
fn the_terminal_shows_the_prompt() {
    with_shell(|world, shell| {
        shell.set_settings(read(&["shell", "prompt=[{folder}] "]).0);
        world.types_text("cd work\necho a\nx");
        assert!(shell.run().is_err());
        let rows = world.terminal.server().screen.text();
        assert_eq!(rows[0], "[/home] cd work");
        assert_eq!(rows[1..4], ["[/home/work] echo a", "a", "[/home/work] x"]);
    });
    // Control characters of a prompt do not reach the terminal.
    with_shell(|world, shell| {
        shell.set_settings(read(&["shell", "prompt=\u{1b}[2J\t"]).0);
        world.types_text("x");
        assert!(shell.run().is_err());
        assert_eq!(world.terminal.server().screen.text()[0], "?[2J?x");
    });
    // Without a prompt, there is only the line.
    with_shell(|world, shell| {
        shell.set_settings(read(&["shell", "prompt="]).0);
        world.types_text("echo a\nx");
        assert!(shell.run().is_err());
        assert_eq!(
            world.terminal.server().screen.text()[..3],
            ["echo a", "a", "x"]
        );
    });
}
