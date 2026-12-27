# Subshells: what ( ) keeps from its parent, and that nothing in it changes the parent.

echo "-- variables, folder and options"
v=outside
mkdir inner
( v=inside; cd inner; set -f; shopt -s nullglob; echo "in: $v ${PWD##*/}"; [[ $- == *f* ]] && echo "globs are off" )
echo "out: $v"
[[ ${PWD##*/} != inner ]] && echo "the folder is the old one"
[[ $- != *f* ]] && echo "globs still work"
shopt -q nullglob || echo "nullglob is off"

echo "-- functions, aliases of names, and positional words"
greet() { echo "hello from the parent"; }
set -- a b c
( greet() { echo "hello from the subshell"; }; greet; set -- x; echo "$# $1"; unset -f greet; type -t greet || echo "gone" )
greet
echo "$# $1"

echo "-- depth"
echo "$BASH_SUBSHELL $( echo "$BASH_SUBSHELL" ) $( ( echo "$BASH_SUBSHELL" ) )"
( ( ( echo "level $BASH_SUBSHELL"; exit 7 ); echo "got $?"; exit 8 ); echo "got $?"; exit 9 ); echo "got $?"

echo "-- numbers of programs"
( [[ $$ != "$BASHPID" ]] && echo "BASHPID differs in a subshell" )
[[ $$ == "$BASHPID" ]] && echo "BASHPID is \$\$ outside"
a=$$; b=$( echo $$ ); [[ $a == "$b" ]] && echo "\$\$ stays the same"

echo "-- exit leaves only the subshell"
( exit 3 ); echo "code $?"
( echo before; exit; echo never ); echo "code $?"
( false; exit ); echo "code $?"

echo "-- { } is no subshell"
{ v=changed; cd inner || exit; }
echo "$v ${PWD##*/}"
cd .. || exit

echo "-- descriptors"
exec 5> five.txt
( echo "one" >&5; exec 5>&-; echo "closed here" )
echo "two" >&5
exec 5>&-
cat five.txt

echo "-- the position in a file is shared"
printf '%s\n' first second third fourth > lines.txt
{ ( read -r x; echo "child: $x" ); read -r y; echo "parent: $y"; ( read -r x; echo "child: $x" ); } < lines.txt

echo "-- a loop in a pipeline is a subshell"
n=0
printf '%s\n' a b c | while read -r _; do n=$((n + 1)); done
echo "n is $n"
shopt -s lastpipe
printf '%s\n' a b c | while read -r _; do n=$((n + 1)); done
echo "with lastpipe, n is $n"

echo "-- many, one in the other"
deep() { if (( $1 == 0 )); then echo "bottom at $BASH_SUBSHELL"; else ( deep $(( $1 - 1 )) ); fi; }
deep 15
