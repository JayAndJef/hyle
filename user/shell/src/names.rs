//! Names of commands with a meaning of their own.

/// The words that belong to the language of bash. As the first word of a command and without
/// quotes, they are refused. `compgen -k` lists them.
pub const KEYWORDS: [&str; 22] = [
    "if", "then", "else", "elif", "fi", "case", "esac", "for", "select", "while", "until", "do",
    "done", "in", "function", "time", "{", "}", "!", "[[", "]]", "coproc",
];

/// The commands that are built into bash and that this shell does not have. They are refused in
/// quotes too, because bash runs them then as well. `compgen -b` lists them, with [`BUILT_IN`].
pub const ONLY_IN_BASH: [&str; 56] = [
    ".",
    ":",
    "[",
    "alias",
    "bg",
    "bind",
    "break",
    "builtin",
    "caller",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "declare",
    "dirs",
    "disown",
    "enable",
    "eval",
    "exec",
    "export",
    "false",
    "fc",
    "fg",
    "getopts",
    "hash",
    "history",
    "jobs",
    "kill",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "source",
    "suspend",
    "test",
    "times",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
];

/// The commands that are built into this shell.
pub const BUILT_IN: [&str; 5] = ["cd", "echo", "exit", "help", "pwd"];

/// The word that gives a program permissions for the network. Only this shell has it, so it is not
/// among [`BUILT_IN`].
pub const ALLOW: &str = "allow";

/// Returns whether bash would run something of its own for this first word, also in quotes. A
/// `%` at the start is for its jobs.
#[must_use]
pub fn belongs_to_bash(name: &str) -> bool {
    name.starts_with('%') || ONLY_IN_BASH.contains(&name)
}

/// Returns whether a command is built into this shell and cannot run in a pipeline. In bash, it
/// would run in a copy of the shell there. For `echo`, there is also a program.
#[must_use]
pub fn runs_only_alone(name: &str) -> bool {
    name != "echo" && BUILT_IN.contains(&name)
}

/// Returns whether a command can run as a program. For `echo`, there is one too.
#[must_use]
pub fn is_program(name: &str) -> bool {
    name != ALLOW && !runs_only_alone(name)
}
