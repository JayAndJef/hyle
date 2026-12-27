# trap: EXIT, INT, TERM, USR1, ERR, RETURN and DEBUG, also in subshells, and signals while waiting.

echo "-- EXIT"
( trap 'echo "leaving with $?"' EXIT; echo work; exit 4 ); echo "code $?"
( trap 'echo cleaning' EXIT; echo work ); echo "code $?"
( trap 'echo first' EXIT; trap 'echo second' EXIT ); echo "code $?"
( trap 'echo never' EXIT; trap - EXIT ); echo "code $?"
( trap 'exit 9' EXIT; exit 1 ); echo "code $?"
bash -c 'trap "echo bye" EXIT; f() { exit 2; }; f; echo never'; echo "code $?"
bash -c 'trap "echo bye" EXIT; set -e; false; echo never'; echo "code $?"

echo "-- signals to oneself"
trap 'echo "USR1 came"' USR1
kill -USR1 $$
echo "after the first"
kill -s USR1 $$; kill -SIGUSR1 $$; kill -10 $$
trap 'echo "TERM came"' TERM
kill $$
echo "still here"
trap 'echo "INT came"' INT
kill -INT $$
echo "still here too"
trap 'echo "RTMIN came"' RTMIN+2
kill -RTMIN+2 $$

echo "-- ignoring and forgetting"
trap '' USR2
kill -USR2 $$; echo "ignored"
bash -c 'kill -USR2 $$; echo "a child ignores it too"'
trap - USR2
{ bash -c 'kill -USR2 $$; echo never'; } 2>/dev/null; echo "code $?"

echo "-- in subshells"
trap 'echo "parent handler"' USR1
{ ( kill -USR1 "$BASHPID"; echo never ); } 2>/dev/null; echo "a subshell has no handler: $?"
( trap 'echo "own handler"' USR1; kill -USR1 "$BASHPID"; echo "goes on" ); echo "code $?"
( kill -USR1 $$ ); echo "sent to the parent"
trap 'echo "handler of the parent for EXIT"' EXIT
( echo "the subshell leaves quietly" )
trap - EXIT

echo "-- listing"
trap - INT TERM USR1 RTMIN+2
trap 'echo "a b"' USR1
trap '' HUP
trap
trap -p USR1
trap - USR1 HUP
trap

echo "-- while waiting"
trap 'echo "USR1 while waiting"' USR1
sleep 5 & pid=$!
( sleep 0.5; kill -USR1 $$ ) &
wait "$pid"; echo "wait returns $((  $? > 128 ))"
kill "$pid"
wait 2>/dev/null
echo "-- after a command in the foreground"
( sleep 0.1; kill -USR1 $$ ) &
sleep 0.4; echo "sleep has ended: $?"
wait

echo "-- a handler that leaves"
bash -c 'trap "echo stopping; kill \$p; exit 5" TERM; sleep 5 & p=$!; ( sleep 0.1; kill $$ ) & wait; echo never' 
echo "code $?"
bash -c 'trap "echo caught; exit 6" INT; trap "echo and EXIT" EXIT; kill -INT $$; echo never'; echo "code $?"
{ bash -c 'trap "echo last" EXIT; kill -KILL $$'; } 2>/dev/null; echo "nobody handles KILL: $?"

echo "-- a handler reads variables and sets them"
count=0
trap 'count=$((count + 1))' USR1
for _ in 1 2 3 4 5 6 7 8 9 10; do kill -USR1 $$; done
echo "count $count"

echo "-- ERR, RETURN and DEBUG"
(
    trap 'echo "ERR with $?"' ERR
    false
    (exit 3)
    false || echo "no ERR here"
    if false; then :; fi
    ! true
    echo end
)
( f() { trap 'echo "leaving f"' RETURN; echo "in f"; }; f; trap - RETURN; g() { echo "in g"; }; g )
( trap 'n=$((n + 1))' DEBUG; :; :; :; trap - DEBUG; echo "DEBUG ran $n times" )

echo "-- the end of the script"
trap 'echo "last words, code $?"; exit 13' EXIT
(exit 12)
exit
