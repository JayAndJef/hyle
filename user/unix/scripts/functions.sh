# Functions: words, return codes, local variables, recursion, names, redirections, and scope.

echo "-- words and codes"
f() { echo "$# words: $*"; local first=$1; shift; echo "then $*"; return $#; }
f one "two three" four; echo "code $?"
f; echo "code $?"
set -- outer words
f x; echo "still $1 $2"
r() { return 300; }; r; echo "300 becomes $?"
last() { false; }; last; echo "the last command counts: $?"

echo "-- local"
v=global
inner() { echo "inner sees $v"; v="set by inner"; }
outer() { local v=local; inner; echo "outer has $v"; }
outer; echo "outside $v"
unset_it() { local v=hidden; unset v; echo "after unset: ${v-nothing}"; }
unset_it
loc() { local -i n=5; n+=3; local -r c=fixed; local -a list=(1 2 3); local -A map=([k]=w); echo "$n $c ${#list[@]} ${map[k]}"; }
loc; echo "${n-unset} ${c-unset} ${list-unset}"
lowered() { local -u up=shout; local -l low=WHISPER; echo "$up $low"; }; lowered

echo "-- recursion"
fact() { (( $1 <= 1 )) && { echo 1; return; }; echo $(( $1 * $(fact $(( $1 - 1 ))) )); }
fact 12
fib() { local n=$1; if (( n < 2 )); then REPLY=$n; else fib $((n - 1)); local a=$REPLY; fib $((n - 2)); REPLY=$((a + REPLY)); fi; }
fib 15; echo "$REPLY"
hanoi() { (( $1 == 0 )) && return; hanoi $(( $1 - 1 )) "$2" "$4" "$3"; moves=$((moves + 1)); hanoi $(( $1 - 1 )) "$4" "$3" "$2"; }
moves=0; hanoi 8 a b c; echo "$moves moves"
down() { if (( $1 == 0 )); then echo "depth ${#FUNCNAME[@]}"; else down $(( $1 - 1 )); fi; }
down 400

echo "-- a function in place of a command"
echo() { builtin echo "[$*]"; }
echo hidden
unset -f echo
echo shown
cat() { command cat "$@" | tr a-z A-Z; }
printf 'text\n' | cat
unset -f cat
type -t f; type -t cd; type -t if; type -t cat; type -t nothing || echo "no nothing"

echo "-- who calls whom"
one() { two; }
two() { echo "${FUNCNAME[0]} from ${FUNCNAME[1]}, line $LINENO"; }
one
where() { local out; out=$(caller 0); set -- $out; echo "called in line $1 from $2"; }
three() { where; }
three

echo "-- redirections of a function"
noisy() { echo out; echo err >&2; } > noisy.txt 2>&1
noisy; cat noisy.txt
filter() { while read -r x; do echo "$x$x"; done; }
printf '%s\n' ab cd | filter
filter <<< "ef"

echo "-- other bodies"
sub() ( cd /; x=lost; exit 3 )
sub; echo "code $?, x is ${x-unset}"
loop() for i; do echo -n "$i,"; done
loop 1 2 3; echo
cond() [[ $1 == a* ]]
cond abc && echo "abc matches"; cond b || echo "b does not"

echo "-- exported to another bash"
shared() { echo "shared says $1"; }
export -f shared
bash -c 'shared hello'
export -fn shared
bash -c 'shared hello' t; echo "code $?"

echo "-- names of variables as words"
assign() { local -n target=$1; target="given: $2"; }
assign result value; echo "$result"
swap() { local -n p=$1 q=$2; local t=$p; p=$q; q=$t; }
a=1 b=2; swap a b; echo "$a $b"
fill() { printf -v "$1" '%03d' "$2"; }; fill number 7; echo "$number"
unset -f f; f 2>/dev/null; echo "gone: $?"
declare -F one three; declare -F f || echo "f is gone"
