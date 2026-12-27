# exec: with a command, and without one to change the descriptors of the shell itself.

echo "-- with a command"
( exec echo "replaced"; echo never ); echo "code $?"
( exec bash -c 'exit 7'; echo never ); echo "code $?"
( before=$BASHPID; exec bash -c '[[ $$ == '"$before"' ]] && echo "the number stays"' )
( exec -a other bash -c 'echo "called $0"' ); ( exec -c /usr/bin/env ); echo "an empty environment"
( X=1 exec bash -c 'echo "X is $X"' )
( export A=a; B=b; exec bash -c 'echo "${A-unset} ${B-unset}"' )
( exec 3> f; exec bash -c 'echo "through 3" >&3' ); cat f
( cd /tmp && exec bash -c 'echo "${PWD##*/}"' )
( trap '' USR1; trap 'echo handler' USR2; exec bash -c 'trap; kill -USR1 $$; echo alive' )
( trap 'echo "EXIT does not run"' EXIT; exec true ); echo "code $?"
( exec cat <<< "with input" )
( exec sort -r > sorted < <(seq 3) ); paste -sd' ' sorted
f() { exec echo "from a function"; }; ( f; echo never )

echo "-- what does not exist"
( exec ./missing ) 2>/dev/null; echo "code $?"
( exec missing-command ) 2>/dev/null; echo "code $?"
( shopt -s execfail; exec ./missing 2>/dev/null; echo "goes on with $?" ); echo "code $?"
mkdir folder; ( exec ./folder ) 2>/dev/null; echo "code $?"

echo "-- without a command"
exec 3>&1 1> out 2>&1
echo "into the file"; echo "this too" >&2; ls missing-file > /dev/null 2>&1 || echo "and from a program: $?"
exec 1>&3 2>&1 3>&-
cat out
printf '%s\n' a b c > in
exec 5<&0 < in; read -r x; read -r y; exec 0<&5 5<&-; echo "$x $y"; read -r z; echo "old input: $?"
exec 4< in; cat <&4; cat <&4; exec 4<&-

echo "-- for all that follows"
( exec > upper; echo text; echo more; bash -c 'echo child' ); tr a-z A-Z < upper
( exec > >(tr a-z A-Z > up2); echo piped; exec >&-; wait $! ); cat up2
exec 8> eight; for i in 1 2 3; do echo "$i" >&8; ( echo "sub $i" >&8 ); bash -c "echo prog $i >&8"; done
exec 8>&-; paste -sd, eight

echo "-- a chain"
export depth=0
cat > chain <<'END'
depth=$((depth + 1))
if (( depth < 20 )); then exec bash ./chain; fi
echo "depth $depth"
exit "$depth"
END
bash ./chain; echo "code $?"
exec bash -c 'echo "the end of this script"; exit 21'
echo never
