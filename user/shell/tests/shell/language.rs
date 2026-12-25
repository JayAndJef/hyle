//! Every row of the tables in `docs/spec/shell.md` about the language.

use shell::language::{
    Command, Condition, MAX_COMMANDS, MAX_LINE, Output, Piece, RedirectionKind, Refusal, parse,
    quote, word_at_end,
};
use shell::names::{BUILT_IN, KEYWORDS, ONLY_IN_BASH};

/// Returns the only command of a line.
fn one(line: &str) -> Command {
    let mut pipelines = parse(line).unwrap_or_else(|refusal| panic!("{line}: {refusal}"));
    assert_eq!(pipelines.len(), 1, "{line}");
    let mut commands = pipelines.remove(0).commands;
    assert_eq!(commands.len(), 1, "{line}");
    commands.remove(0)
}

/// Returns the words of a line in which nothing has to be replaced.
fn words(line: &str) -> Vec<String> {
    let words = one(line).words;
    words
        .iter()
        .map(|word| word.text().unwrap().into())
        .collect()
}

fn refusal(line: &str) -> Refusal {
    match parse(line) {
        Err(refusal) => refusal,
        Ok(commands) => panic!("{line} was accepted: {commands:?}"),
    }
}

fn text(text: &str) -> Piece {
    Piece::Text(text.into())
}

#[test]
fn commands_are_separated() {
    for empty in ["", "  \t ", "# a > ( comment", "  #"] {
        assert_eq!(parse(empty), Ok(vec![]), "{empty}");
    }
    use Condition::{Always, Failure, Success};
    let names = |line: &str| -> Vec<(Condition, String)> {
        let pipelines = parse(line).unwrap();
        let pipelines = pipelines.iter().map(|one| {
            let names = one.commands.iter();
            let names: Vec<_> = names.map(|one| one.words[0].text().unwrap()).collect();
            (one.condition, names.join("|"))
        });
        pipelines.collect()
    };
    let expected = |list: &[(Condition, &str)]| -> Vec<(Condition, String)> {
        list.iter()
            .map(|(condition, names)| (*condition, (*names).into()))
            .collect()
    };
    assert_eq!(names("a; b"), expected(&[(Always, "a"), (Always, "b")]));
    assert_eq!(
        names("a&&b;c"),
        expected(&[(Always, "a"), (Success, "b"), (Always, "c")])
    );
    assert_eq!(
        names("a||b&&c || d"),
        expected(&[
            (Always, "a"),
            (Failure, "b"),
            (Success, "c"),
            (Failure, "d")
        ])
    );
    assert_eq!(names("a ;"), expected(&[(Always, "a")]));
    assert_eq!(names("a;# b"), expected(&[(Always, "a")]));
    // A `|` holds more tightly than all others.
    assert_eq!(names("a|b | c"), expected(&[(Always, "a|b|c")]));
    assert_eq!(
        names("a | b || c | d; e"),
        expected(&[(Always, "a|b"), (Failure, "c|d"), (Always, "e")])
    );
    // The page allows 7.
    assert_eq!(MAX_COMMANDS, 7);
    let longest = ["a"; 7].join("|");
    assert_eq!(names(&longest), expected(&[(Always, &longest)]));
}

#[test]
fn words_and_quotes() {
    assert_eq!(words("a  b\tc "), ["a", "b", "c"]);
    assert_eq!(words(r#"a 'b  "\$?*c'"#), ["a", r#"b  "\$?*c"#]);
    assert_eq!(
        words(r#"a "b  '*~#;|&(){}[]?<>^%""#),
        ["a", "b  '*~#;|&(){}[]?<>^%"]
    );
    // Only these five are special in `"`. Before all others, the `\` stays.
    assert_eq!(
        words(r#"a "\"\\\`\$?" "\a\!\'""#),
        ["a", r#""\`$?"#, r"\a\!\'"]
    );
    assert_eq!(
        words(r"a \*\ \'\\\~\$\?\#\;\|\&\(\)\{\}\[\]\<\>\!\`"),
        ["a", r"* '\~$?#;|&(){}[]<>!`"]
    );
    assert_eq!(words(r#"a '' "" b''c"d"\e"#), ["a", "", "", "bcde"]);
    assert_eq!(words("a b#c 'd'#e"), ["a", "b#c", "d#e"]);
    assert_eq!(words("a b # c 'd"), ["a", "b"]);
    assert_eq!(
        words("a b~ c^d e%f g=h , + - . / : @ é"),
        [
            "a", "b~", "c^d", "e%f", "g=h", ",", "+", "-", ".", "/", ":", "@", "é"
        ]
    );
    // These are no names of variables.
    for command in ["1A=2", "=x", "A-=1", "a.b=1", "+=1"] {
        assert_eq!(words(command), [command]);
    }
    assert_eq!(words("'A'=1"), ["A=1"]);
}

#[test]
fn what_is_replaced_later() {
    let pieces = |line| one(line).words[1].pieces.clone();
    assert_eq!(pieces("a $?"), [Piece::LastResult]);
    assert_eq!(
        pieces(r#"a "b$?c""#),
        [text("b"), Piece::LastResult, text("c")]
    );
    assert_eq!(pieces("a b*'*'c"), [text("b"), Piece::Star, text("*c")]);
    assert_eq!(pieces("a ~"), [Piece::Home]);
    assert_eq!(pieces("a ~;"), [Piece::Home]);
    assert_eq!(pieces("a ~/'b c'"), [Piece::Home, text("/b c")]);
    assert_eq!(pieces("a ''~"), [text("~")]);
}

#[test]
fn redirections_stand_anywhere() {
    use RedirectionKind::{Append, Read, Replace};
    let redirections = |line| -> Vec<(RedirectionKind, String)> {
        let list = one(line).redirections;
        list.iter()
            .map(|one| (one.kind, one.name.text().unwrap().into()))
            .collect()
    };
    let line = "> a b<c d>>'e f'";
    assert_eq!(words(line), ["b", "d"]);
    let expected = [
        (Replace(Output::Stdout), "a"),
        (Read, "c"),
        (Append(Output::Stdout), "e f"),
    ];
    assert_eq!(
        redirections(line),
        expected.map(|(kind, name)| (kind, name.into()))
    );
    let line = "2>a 2 b2>c 2>> d 2> 2";
    assert_eq!(words(line), ["2", "b2"]);
    let expected = [
        (Replace(Output::Stderr), "a"),
        (Replace(Output::Stdout), "c"),
        (Append(Output::Stderr), "d"),
        (Replace(Output::Stderr), "2"),
    ];
    assert_eq!(
        redirections(line),
        expected.map(|(kind, name)| (kind, name.into()))
    );
    // These are words before a redirection, and not the number of a stream.
    assert_eq!(words("a 2 > b"), ["a", "2"]);
    assert_eq!(words(r"a \2>b '2'>b a2>b"), ["a", "2", "2", "a2"]);
}

/// The rows of "What is refused", in the order of the page, and for each the same characters in
/// quotes, behind a `\` or in a comment.
#[test]
fn what_is_refused() {
    use Refusal::*;
    let cases: &[(&str, Refusal)] = &[
        ("a |& b", PipeForBoth),
        ("a | b |&", PipeForBoth),
        ("a|a|a|a|a|a|a|a", TooManyCommands),
        ("cd a | cat", OnlyAlone("cd".into())),
        ("a | 'cd'", OnlyAlone("cd".into())),
        ("a | pwd | b", OnlyAlone("pwd".into())),
        ("exit | a", OnlyAlone("exit".into())),
        ("a | help", OnlyAlone("help".into())),
        ("a & b", Background),
        ("a &", Background),
        ("a &&& b", Background),
        ("(a)", Group('(')),
        ("a()", Group('(')),
        ("a )", Group(')')),
        ("a {b", Group('{')),
        ("a b}", Group('}')),
        ("a $NAME", Dollar),
        ("a $(ls)", Dollar),
        ("a $", Dollar),
        ("a $'b'", Dollar),
        ("a \"$NAME\"", Dollar),
        ("a \"$\"", Dollar),
        ("a `b`", Backquote),
        ("a \"`b`\"", Backquote),
        ("!!", Exclamation),
        ("a !", Exclamation),
        ("a \"!\"", Exclamation),
        ("a \"\\\\!\"", Exclamation),
        ("a?", Pattern('?')),
        ("a [b", Pattern('[')),
        ("a b]", Pattern(']')),
        ("a 1>b", OtherRedirection),
        ("a 02>b", OtherRedirection),
        ("a 22>b", OtherRedirection),
        ("a 2<b", OtherRedirection),
        ("a 0<b", OtherRedirection),
        ("a 2>&1", OtherRedirection),
        ("a 2>&-", OtherRedirection),
        ("a 2>>&1", OtherRedirection),
        ("a 2>|b", OtherRedirection),
        ("a 2<>b", OtherRedirection),
        ("a > 2> b", OtherRedirection),
        ("a 10<b", OtherRedirection),
        ("a >1>b", OtherRedirection),
        ("a >&b", OtherRedirection),
        ("a <&b", OtherRedirection),
        ("a &>b", OtherRedirection),
        ("a << b", OtherRedirection),
        ("a <<< b", OtherRedirection),
        ("a <> b", OtherRedirection),
        ("a >| b", OtherRedirection),
        ("a >>& b", OtherRedirection),
        ("a <(b)", Group('(')),
        ("a > b*", StarInRedirection),
        ("a 2> b*", StarInRedirection),
        ("> a", OnlyRedirections),
        ("2> a", OnlyRedirections),
        ("a | > b", OnlyRedirections),
        ("a; < b", OnlyRedirections),
        ("a ~root", Tilde),
        ("a ~\"/x\"", Tilde),
        ("a ~+", Tilde),
        ("a a=~", Tilde),
        ("a a:~/b", Tilde),
        ("a > ~root", Tilde),
        ("^a^b", FirstCharacter('^')),
        ("%1", FirstCharacter('%')),
        ("a; %", FirstCharacter('%')),
        ("A=1", Assignment),
        ("A=1 b", Assignment),
        ("_a1+=1 b", Assignment),
        ("> b A= c", Assignment),
        ("a 'b", OpenQuote('\'')),
        ("a \"b", OpenQuote('"')),
        ("a \"b\\", OpenQuote('"')),
        ("a \\", LastBackslash),
        ("a &&", LastOperator("&&")),
        ("a && # b", LastOperator("&&")),
        ("a ||", LastOperator("||")),
        ("a |", LastOperator("|")),
        ("a | b | # c", LastOperator("|")),
        ("| a", NoCommand),
        ("|| a", NoCommand),
        ("a | | b", NoCommand),
        ("a ||| b", NoCommand),
        ("a | ; b", NoCommand),
        ("a | && b", NoCommand),
        ("a && | b", NoCommand),
        ("a || ; b", NoCommand),
        ("a ;; b", NoCommand),
        ("&& a", NoCommand),
        ("; a", NoCommand),
        (";", NoCommand),
        ("a && ; b", NoCommand),
        ("a >", NoName),
        ("a > ; b", NoName),
        ("a 2>", NoName),
        ("a 2> | b", NoName),
        ("a > # b", NoName),
        ("a >>> b", NoName),
        ("a\nb", WrongCharacter),
        ("a\0", WrongCharacter),
        ("a '\x01'", WrongCharacter),
        ("a \x7f", WrongCharacter),
        ("a\r", WrongCharacter),
    ];
    for (line, expected) in cases {
        assert_eq!(refusal(line), *expected, "{line}");
        // Every message is for people, on one line.
        assert!(!expected.to_string().contains('\n'));
        // The whole line is refused, also if the reason is at its end.
        assert!(parse(&format!("a; {line}")).is_err(), "{line}");
        if *expected != WrongCharacter {
            assert_eq!(words(&format!("a #{line}")), ["a"]);
            assert_eq!(words(&format!("a {}", quote(line))), ["a", *line]);
            if !line.contains('\'') {
                assert_eq!(words(&format!("a '{line}'")), ["a", *line]);
            }
        }
    }
    assert!(PipeForBoth.to_string().contains("not supported"));
}

#[test]
fn the_length_of_a_line_is_limited() {
    let line = "a".repeat(MAX_LINE);
    assert_eq!(words(&line), [line.as_str()]);
    // Bytes count, and not characters.
    assert_eq!(refusal(&"é".repeat(MAX_LINE / 2 + 1)), Refusal::TooLong);
}

#[test]
fn words_that_belong_to_bash() {
    for word in KEYWORDS {
        assert!(parse(word).is_err(), "{word}");
        assert!(parse(&format!("a && {word} b")).is_err(), "{word}");
        // Bash runs an ordinary command then.
        assert_eq!(words(&format!("'{word}'")), [word]);
        assert_eq!(words(&format!("a '{word}'")), ["a", word]);
    }
    assert_eq!(refusal("if a"), Refusal::Keyword("if".into()));
    for word in ONLY_IN_BASH {
        for line in [
            format!("'{word}' a"),
            format!("\"{word}\""),
            format!("\\{word}"),
        ] {
            assert_eq!(refusal(&line), Refusal::OnlyInBash(word.into()), "{line}");
        }
        assert_eq!(words(&format!("a '{word}'")), ["a", word]);
    }
    for word in BUILT_IN {
        assert_eq!(words(word), [word]);
    }
    // Quotes do not help here either: bash looks for a job.
    assert_eq!(refusal("'%1'"), Refusal::FirstCharacter('%'));
}

#[test]
fn the_word_before_the_cursor() {
    let found = |line| {
        let found = word_at_end(line)?;
        let text = found.word.text().map(String::from);
        Some((found.start, found.is_command, text))
    };
    let word = |start, is_command, text: &str| Some((start, is_command, Some(text.into())));
    assert_eq!(found(""), word(0, true, ""));
    assert_eq!(found("ca"), word(0, true, "ca"));
    assert_eq!(found("if"), word(0, true, "if"));
    assert_eq!(found("cat "), word(4, false, ""));
    assert_eq!(found("cat a b"), word(6, false, "b"));
    assert_eq!(found("cat a;"), word(6, true, ""));
    assert_eq!(found("cat a && "), word(9, true, ""));
    assert_eq!(found("cat a |"), word(7, true, ""));
    assert_eq!(found("cat a | b"), word(8, true, "b"));
    assert_eq!(found("cat a || b c"), word(11, false, "c"));
    assert_eq!(found("cat 2> a"), word(7, false, "a"));
    assert_eq!(found("cat 2>"), word(6, false, ""));
    assert_eq!(found("cat >"), word(5, false, ""));
    assert_eq!(found("> a"), word(2, false, "a"));
    assert_eq!(found("> a "), word(4, true, ""));
    assert_eq!(found("> a b"), word(4, true, "b"));
    assert_eq!(found("cat \"a b"), word(4, false, "a b"));
    assert_eq!(found("cat é'a "), word(4, false, "éa "));
    assert_eq!(found(r"cat a\ b"), word(4, false, "a b"));
    for nothing in [
        "cat # a", "cat |& a", "cat $", r"cat a\", "a ;;", "cat `", "a | | ",
    ] {
        assert_eq!(found(nothing), None, "{nothing}");
    }
}
