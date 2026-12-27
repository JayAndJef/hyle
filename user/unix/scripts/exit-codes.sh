# Exit codes: 0 to 255, 126, 127 and 128+n, of programs, scripts, builtins and programs that a signal ends.

c() { "$@" > /dev/null 2>&1; echo "$?: $*"; }
echo "-- numbers"
for n in 0 1 2 42 127 128 255 256 257 -1; do bash -c "exit $n"; echo -n "$n:$? "; done; echo
bash -c 'exit x' 2>/dev/null; echo "no number: $?"; bash -c 'false; exit'; echo "of the last command: $?"
bash -c 'exit 1 2; echo "goes on"' 2>/dev/null; echo "two words: $?"
echo "-- 126 and 127"
mkdir folder; echo text > file
c missing-program; c ./missing; c ./folder; c /usr/bin/missing; c file/x; c bash missing-script
c env missing-program; c timeout 5 missing-program; c command missing-program
missing-program 2>/dev/null | cat; echo "in a pipeline: ${PIPESTATUS[0]}"
command_not_found_handle() { echo "handler for $1 with $2"; return 99; }; missing-program word; echo "$?"
unset -f command_not_found_handle
echo "-- signals"
for s in HUP INT QUIT ILL ABRT KILL USR1 SEGV USR2 PIPE ALRM TERM; do
    ( ulimit -c 0; bash -c "kill -$s \$\$"; echo "$s $?" ) 2>/dev/null
done
bash -c 'kill -TERM $$' & wait $!; echo "in the background: $?"
{ bash -c 'bash -c "kill -KILL \$\$"; exit $?'; } 2>/dev/null; echo "passed on: $?"
kill -l 137; kill -l 15; kill -l TERM; kill -0 $$; echo "kill -0: $?"
echo "-- tools"
printf 'a\n' > a; printf 'b\n' > b
c true; c false; c test a = b; c test a = b c; c grep a a; c grep x a; c grep a missing; c cmp a a; c cmp a b
c cmp a missing
c diff a a; c diff a b; c diff a missing; c sort missing; c cat a missing b; c ls missing; c rm missing
c rm -f missing; c mkdir folder; c mkdir -p folder
c expr 1 + 1; c expr 1 - 1; c expr 1 +; c timeout 0.1 sleep 5; c timeout 5 bash -c 'exit 3'
c timeout --preserve-status 0.1 sleep 5
{ timeout -s KILL 0.1 sleep 5; } 2>/dev/null; echo "timeout with KILL: $?"
c xargs -a a false; c xargs -a a bash -c 'exit 255'; c xargs -a a missing-program; c find missing
c find . -name none; c awk 'BEGIN { exit 9 }'; c sed 's/x' a; c sed q5 a; c gzip -t a; c tar tf a
echo "-- builtins"
c cd missing; c cd folder; c type missing-program; c shift 5; c unset 1x; c eval 'exit_code_of_nothing=1'
c eval '(exit 6)'; c source missing; c let 0; c read -r x; c wait 999999; c kill -0 2147483647; c [ a -eq 1 ]
c readonly HOMELESS=1; c builtin missing
echo "-- syntax"
bash -c 'if' 2>/dev/null; echo "$?"; bash -c 'echo "' 2>/dev/null; echo "$?"
bash -c 'eval "if"; echo "eval: $?"' 2>/dev/null
echo "-- scripts"
printf '#!/usr/bin/env bash\nexit 11\n' > s1; printf 'exit 12\n' > s2; printf '#!/usr/bin/missing\n' > s3
printf '#!/bin/sh\necho "$0 $*"; exit 13\n' > s4; chmod 755 s1 s2 s3 s4
./s1; echo "$?"; ./s2; echo "with no first line: $?"; ./s4 a "b c"; echo "$?"; . ./s1 | cat; ( . ./s2 )
echo "$?"
