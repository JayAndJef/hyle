# if, case and select, [ ], [[ ]] with patterns and regular expressions, and && and ||.

yes() { echo "yes: $1"; }; no() { echo "no: $1"; }
t() { local text="$*"; if "$@"; then yes "${text}"; else no "${text}"; fi; }
echo "-- [ ]"
t [ a = a ]; t [ a != a ]; t [ -z "" ]; t [ -n "" ]; t [ x ]; t [ "" ]; t [ 1 -lt 2 ]; t [ 10 -eq 010 ]
t [ 2 -ge 3 ]
t [ ! a = b ]; t [ a = a -a b = c ]; t [ a = b -o c = c ]; t [ -n ]; t [ "(" x ")" ]; t [ b \> a ]
t test -v HOME_not_set
[ 1 -eq x ] 2>/dev/null; echo "code $?"; [ a = 2>/dev/null; echo "code $?"
echo "-- [[ ]]"
s="some text.txt"; e=
[[ $s == *.txt ]] && yes pattern; [[ $s == "*.txt" ]] || no quoted; [[ $s != a* ]] && yes "not a*"
[[ -z $e && -n $s ]] && yes and; [[ $e || $s ]] && yes or; [[ ! $e ]] && yes empty
[[ ( a == b || c == c ) && d == d ]] && yes groups
[[ a < b ]] && yes "a before b"; [[ B < a ]] && yes "B before a"; [[ 10 -gt 9 ]] && yes "as numbers"
[[ 10 > 9 ]] || no "as text"
x=3; [[ x -eq 3 ]] && yes "name of a variable"; [[ x+1 -eq 4 ]] && yes "arithmetic"
[[ -v x ]] && yes "x is set"; [[ -v nothing ]] || no "nothing is set"
p='s*'; [[ $s == $p ]] && yes "pattern from a variable"; [[ $s == "$p" ]] || no "quoted it is text"
shopt -s nocasematch; [[ SOME == some ]] && yes "without case"; shopt -u nocasematch
echo "-- =~"
[[ 2026-12-27 =~ ^([0-9]{4})-([0-9]{2})-([0-9]{2})$ ]] && echo "${#BASH_REMATCH[@]}: ${BASH_REMATCH[*]:1}"
re='([a-z]+)@([a-z]+(\.[a-z]+)+)'
[[ "mail to ada@example.co.uk now" =~ $re ]] && echo "${BASH_REMATCH[1]} at ${BASH_REMATCH[2]}, ${BASH_REMATCH[3]}"
[[ abc =~ b ]] && echo "in the middle: ${BASH_REMATCH[0]}"; [[ abc =~ ^b ]] || echo "not at the start"
[[ a.c =~ a\.c ]] && yes dot; [[ abc =~ "a.c" ]] || no "quoted dot"
[[ "x  y" =~ ^x[[:space:]]+y$ ]] && yes class
[[ ab12 =~ [[:alpha:]]+([[:digit:]]+) ]] && echo "${BASH_REMATCH[1]}"
[[ aXb =~ (a|b)(Y)?X ]] && echo "<${BASH_REMATCH[1]}><${BASH_REMATCH[2]}>"
[[ größe =~ ^gr.ße$ ]] && yes "one character ö"
bad='('; [[ x =~ $bad ]] 2>/dev/null; echo "code $?"
line="key1=v1;key2=v2;key3=v3"
while [[ $line =~ ^([^=]+)=([^;]+)\;?(.*)$ ]]; do echo -n "${BASH_REMATCH[1]}:${BASH_REMATCH[2]} "; line=${BASH_REMATCH[3]}; done
echo
echo "-- case"
kind() { case $1 in "") echo empty;; [0-9]) echo digit;; [0-9]*[!0-9]*) echo mixed;; [0-9]*) echo number;; a|b|c) echo letter;; "*") echo star;; *.t?t) echo text;; \?) echo mark;; *) echo other;; esac; }
for w in "" 5 55 5x b '*' a.txt '?' ???; do echo -n "$(kind "$w") "; done; echo
case x in x) echo -n "first ";& y) echo -n "falls through ";;& [a-z]) echo -n "tests on ";; *) echo never;; esac
echo; case q in a) ;; esac; echo "nothing fits: $?"
echo "-- && and ||"
true && echo a || echo b; false && echo a || echo b; false || false || echo c; true && false || echo d
! false && echo e; { false || true; } && echo f
if false; then :; elif [[ a ]]; then echo elif; else echo else; fi; if false; then :; fi; echo "if alone: $?"
while false; do :; done; echo "while alone: $?"
echo "-- select"
PS3='choice? '
select x in red green "light blue"; do echo "[$REPLY:$x]"; [[ $x == light* ]] && break; done 2>&1 <<< $'2\n9\n3'
