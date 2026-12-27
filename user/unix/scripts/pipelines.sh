# Pipelines: exit codes of each part, pipefail, !, |&, long ones, and parts that end early.

echo "-- codes"
true | false; echo "$?"
false | true; echo "$?"
(exit 3) | (exit 4) | (exit 5); echo "${PIPESTATUS[*]}"
false | true | false | true; codes=("${PIPESTATUS[@]}"); echo "${#codes[@]}: ${codes[*]}"
true; echo "one alone: ${PIPESTATUS[*]}"
! true; echo "not true: $?"
! false | true; echo "not (false | true): $?"

echo "-- pipefail"
set -o pipefail
(exit 3) | (exit 4) | true; echo "$?"
(exit 3) | true | true; echo "$?"
true | true; echo "$?"
! (exit 3) | true; echo "$?"
set +o pipefail
(exit 3) | true; echo "$?"

echo "-- stderr"
{ echo out; echo err >&2; } 2>/dev/null | sed 's/^/1: /'
{ echo out; echo err >&2; } |& sed 's/^/both: /'
{ echo out; echo err >&2; } 2>&1 >/dev/null | sed 's/^/only stderr: /'

echo "-- a long one"
echo 0 | awk '{print $1+1}' | awk '{print $1+1}' | awk '{print $1+1}' | awk '{print $1+1}' |
    awk '{print $1+1}' | awk '{print $1+1}' | awk '{print $1+1}' | awk '{print $1+1}' |
    awk '{print $1+1}' | awk '{print $1+1}' | cat | cat | cat | cat | cat

echo "-- the reader ends first"
yes | head -n 2; echo "${PIPESTATUS[*]}"
seq 1 200000 | head -n 1; echo "${PIPESTATUS[*]}"
seq 1 200000 | sed -n '3p;3q'; echo "${PIPESTATUS[*]}"
cat /dev/zero | head -c 100000 | wc -c
seq 1 200000 | true; echo "${PIPESTATUS[1]}"
while echo line; do :; done 2>/dev/null | head -n 1

echo "-- the writer ends first"
{ echo a; sleep 0.1; echo b; } | while read -r x; do echo "got $x"; done
{ echo quick; exit 6; } | { sleep 0.1; cat; }; echo "${PIPESTATUS[*]}"

echo "-- groups and compound commands"
for i in 3 1 2; do echo "$i"; done | sort | while read -r x; do echo -n "$x "; done; echo
if echo yes | grep -q yes; then echo found; else echo missing; fi
{ echo b; echo a; } | { sort; echo end; }
f() { while read -r x; do echo "<$x>"; done; }
printf '%s\n' p q | f | tr p-q P-Q

echo "-- all parts run at the same time"
{ echo ask; read -r answer < <(sleep 0.05; echo later); echo "$answer"; } | { read -r x; echo "early $x"; read -r x; echo "$x"; }

echo "-- nobody reads"
echo ignored | :
echo "done $?"
