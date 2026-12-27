# coproc, talking with a program over two pipes, and timeout.

echo "-- coproc"
coproc { while read -r a op b; do case $op in +) echo $((a + b)) ;; -) echo $((a - b)) ;; *) echo "what is $op?" ;; esac; done; echo bye; }
ask() { echo "$*" >&"${COPROC[1]}"; read -r answer <&"${COPROC[0]}"; echo "$* = $answer"; }
ask 1 + 2; ask 10 - 4; ask 5 x 5
for i in {1..50}; do ask "$i" + "$i"; done > answers; tail -n 1 answers
exec {COPROC[1]}>&-; read -r x <&"${COPROC[0]}"; echo "$x"; wait "$COPROC_PID"; echo "code $?"
echo "-- with a name"
coproc UPPER { while read -r x; do echo "${x^^}"; done; exit 4; }
pid=$UPPER_PID; echo hello >&"${UPPER[1]}"; read -r x <&"${UPPER[0]}"; echo "$x"
exec {UPPER[1]}>&-; wait "$pid"; echo "code $?"; echo "${UPPER[0]-the array is gone}"
echo "-- a tool that writes at the end"
coproc SORT { sort -n; }
exec 3<&"${SORT[0]}"; printf '%s\n' 10 9 100 1 >&"${SORT[1]}"; exec {SORT[1]}>&-; paste -sd' ' <&3; exec 3<&-
wait
echo "-- awk that answers each line"
coproc AWK { awk '{ s += $1; print s; fflush() }'; }
for i in 5 6 7; do echo $i >&"${AWK[1]}"; read -r x <&"${AWK[0]}"; echo -n "$x "; done; echo; kill "$AWK_PID"
wait "$AWK_PID"; echo "code $?"

echo "-- timeout"
timeout 5 echo "in time"; echo "code $?"
timeout 0.2 sleep 5; echo "too late: $?"
timeout -s INT 0.2 sleep 5; echo "with INT: $?"
timeout 0.3 bash -c 'trap "echo asked to stop; exit 3" TERM; sleep 5 & wait'; echo "handled: $?"
timeout --preserve-status 0.3 bash -c 'trap "exit 3" TERM; sleep 5 & wait'; echo "own code: $?"
{ timeout -k 0.2 0.2 bash -c 'trap "" TERM; sleep 5'; } 2>/dev/null; echo "KILL after TERM: $?"
timeout 0 echo "no limit"; echo a b | timeout 5 tr a-z A-Z; timeout 0.2 yes | head -n 1
timeout 0.2 cat < <(sleep 0.5) ; echo "waiting for input: $?"
timeout 0.3 bash -c 'echo before; sleep 5; echo never'; echo "code $?"
