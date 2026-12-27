# Programs in the background: $!, wait, wait -n, wait -p, kill, jobs, and work divided among several.

echo "-- wait"
sleep 0.1 & wait $!; echo "code $?"
(exit 3) & wait $!; echo "code $?"
(exit 4) & a=$!; (exit 5) & b=$!; wait $b; echo "b $?"; wait $a; echo "a $?"; wait $a; echo "a again $?"
(exit 6) & (exit 7) & wait; echo "wait for all: $?"
(exit 1) & a=$!; (sleep 0.1; exit 2) & wait $a $!; echo "the last one counts: $?"
{ echo in the background; } & wait; f() { echo "function $1"; return 9; }; f x & wait $!; echo "code $?"
x=1; { x=2; } & wait; echo "x is $x"
[[ $! -gt 0 && $! != $$ ]] && echo "\$! is a number of its own"
wait 1 2>/dev/null; echo "not a child: $?"

echo "-- wait -n"
# In a subshell, because "wait -n" may also report a program from further above that ended before its "wait".
(
(sleep 0.6; exit 30) & (sleep 0.05; exit 10) & (sleep 0.3; exit 20) &
wait -n; echo $?; wait -n; echo $?; wait -n; echo $?; wait -n; echo "nobody left: $?"
(sleep 0.4; exit 1) & slow=$!; (exit 2) & fast=$!
wait -n -p who $slow $fast; echo "code $?"; [[ $who == "$fast" ]] && echo "the fast one"; wait -n -p who
echo "code $?"; [[ $who == "$slow" ]] && echo "the slow one"
)

echo "-- kill"
for s in TERM KILL HUP; do sleep 10 & p=$!; { kill -$s $p; wait $p; } 2>/dev/null; echo "$s: $?"; done
bash -c 'echo > up; exec sleep 10' & p=$!; until [[ -s up ]]; do sleep 0.02; done
kill -INT $p; kill $p; wait $p; echo "INT is ignored in the background, TERM is not: $?"
sleep 10 & p=$!; kill -0 $p && echo "alive"; kill $p; wait $p; kill -0 $p 2>/dev/null || echo "gone"
bash -c 'trap "echo handler; exit 8" TERM; echo ready > ready; while :; do sleep 0.05; done' & p=$!
until [[ -s ready ]]; do sleep 0.02; done; kill $p; wait $p; echo "code $?"
( sleep 10 & sleep 11 & kill %1; wait %1; echo $?; kill %2; wait %2; echo $? )

echo "-- jobs"
(
sleep 5 & p=$!; sleep 6 & jobs; jobs -r | wc -l; [[ $(jobs -p | tail -n 1) == "$!" ]] && echo "jobs -p agrees"
disown %1; jobs | wc -l; kill $p $(jobs -p); wait; jobs | wc -l
)

echo "-- the input of a program in the background is empty"
echo "for the shell" > in; exec 5<&0 < in; cat & wait; echo "cat read nothing"; read -r x; echo "$x"
exec 0<&5 5<&-
echo "but not with an own one" > in; { cat & wait; } < in

echo "-- divided work"
sum() { local s=0 i; for ((i = $1; i <= $2; i++)); do ((s += i)); done; echo "$s" > "part$1"; }
for i in 1 1001 2001 3001 4001; do sum "$i" $((i + 999)) & done; wait
cat part* | paste -sd+ | sed 's/.*/$((&))/' > formula; eval "echo $(cat formula)"

echo "-- at most three at the same time"
pool=(); for i in {1..12}; do
    ((${#pool[@]} == 3)) && { wait -n -p ended "${pool[@]}"; for p in "${!pool[@]}"; do [[ ${pool[p]} == "$ended" ]] && unset "pool[p]"; done; }
    { mkdir "lock$i"; n=(lock*); echo ${#n[@]} >> seen; sleep 0.05; rmdir "lock$i"; } & pool+=($!)
done; wait; wc -l < seen; [[ $(sort -n seen | tail -n 1) -le 3 ]] && echo "never more than three"

# Each of the twenty has a "sleep" of its own. Hyle allows 64 programs in a session.
echo "-- twenty at once"
for i in {1..20}; do (sleep 0.2; exit "$i") & pids[i]=$!; done; s=0
for p in "${pids[@]}"; do wait "$p"; ((s += $?)); done; echo "$s"
echo "-- two hundred, twenty at a time"
for i in {1..10}; do for j in {1..20}; do : & done; wait; done; echo "code $?"
