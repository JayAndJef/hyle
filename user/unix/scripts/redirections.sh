# Redirections of every kind, also with descriptors above 2, and their order.

echo "-- into files"
echo one > f; echo two >> f; cat < f; cat f - < f | wc -l
echo new > f; cat f; : > f; wc -c < f; > g; ls
echo spaced >f>g; wc -c f g | head -n 2
echo err 2> f >&2; cat f
{ echo out; echo err >&2; } > f 2>&1; cat f
{ echo out; echo err >&2; } 2>&1 > f; cat f
{ echo out; echo err >&2; } &> f; cat f; { echo more >&2; } &>> f; cat f
echo "word > not a file"; echo a \> b

echo "-- noclobber"
set -C; echo keep > c; { echo lost > c; } 2>/dev/null; echo "code $?"; cat c; echo forced >| c; cat c
echo app >> c; cat c; set +C

echo "-- higher numbers"
exec 3> three 9> nine; echo to 3 >&3; echo to 9 >&9; echo more >&3; exec 3>&- 9>&-; cat three nine
{ echo gone >&3; } 2>/dev/null; echo "code $?"
exec 7< three; read -r x <&7; read -r y <&7; echo "$x, $y"; read -r z <&7; echo "end: $? [$z]"; exec 7<&-
exec 200> far; echo far away >&200; exec 200>&-; cat far
exec {fd}> own; [[ $fd -ge 10 ]] && echo "bash chose a number"; echo via variable >&"$fd"; exec {fd}>&-
cat own

echo "-- exchanging"
swap() { { echo out; echo err >&2; } 3>&1 1>&2 2>&3 3>&-; }
swap 2>/dev/null; swap 2>&1 >/dev/null
exec 4>&1; x=$(echo captured; echo not captured >&4); echo "[$x]"; exec 4>&-
code=$( { { echo text; exit 5; } 4>&- | cat >&2; echo "${PIPESTATUS[0]}"; } 2>/dev/null ); echo "$code"

echo "-- reading and writing one file"
printf '%s\n' line1 line2 line3 > rw
exec 5<> rw; read -r x <&5; echo "$x"; echo LINE2 >&5; read -r x <&5; echo "$x"; exec 5>&-; cat rw
exec 6<> new; echo made >&6; exec 6>&-; cat new

echo "-- moving"
exec 3> m; echo a >&3; exec 4>&3-; echo b >&4; { echo c >&3; } 2>/dev/null || echo "3 is closed"; exec 4>&-
cat m

echo "-- for one command, loops and compound commands"
x=before; read -r x < rw; echo "$x"
while read -r a; do while read -r b <&3; do echo -n "$a$b "; done 3< c; done < rw; echo
for i in 1 2 3; do echo "$i"; done > loop; cat loop
if true; then echo in if; fi > if; cat if
{ read -r a; read -r b; } < rw; echo "$a $b"
(( 1 )) > made-by-arithmetic; [[ -e made-by-arithmetic ]] && echo "made"
case x in x) echo case ;; esac > case; cat case
i=0; while (( i < 3 )); do echo "step $i"; i=$((i + 1)); done > steps; echo "$i"; tail -n 1 steps

echo "-- appending from several programs"
for i in 1 2 3 4 5; do for j in 1 2 3 4; do echo "$i$j"; done >> log & done; wait; sort log | paste -sd' '
( echo a; ( echo b ); echo c ) > nested; cat nested

echo "-- closed and missing"
( exec >&-; echo lost ) 2>/dev/null; echo "code $?"
( exec 0<&-; read -r x ) 2>/dev/null; echo "code $?"
cat 2>/dev/null < missing; echo "code $?"; { cat < missing; } 2>/dev/null; echo "code $?"
bash -c 'cat < missing; echo "goes on"; echo x > no/folder; echo x > .' t; echo "code $?"
echo x 2>&1 > /dev/null; echo "code $?"; cat /dev/null; echo "code $?"
bash -c 'echo x >&8' t; echo "code $?"

echo "-- with names in /dev"
# The pipe is needed: Linux opens a file anew through these names, and Hyle does not.
{ echo err > /dev/stderr; echo through > /dev/stdout; echo five 5>&1 > /dev/fd/5; } 2>&1 | cat
echo hi | cat /dev/stdin; echo in | { cat /dev/fd/0; }

echo "-- the name comes from an expansion"
n=named; echo x > "$n-$((1 + 1)).txt"; ls named*; echo y >> $n-*.txt; cat named-2.txt
f="two words"; echo x > "$f"; ls two*; { echo x > $f; } 2>/dev/null; echo "code $?"
