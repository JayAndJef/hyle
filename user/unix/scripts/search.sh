# grep, find and xargs in a tree of files.

mkdir -p src/lib src/empty doc "doc/two words"
printf 'main calls help\nTODO: more\nend\n' > src/main.c
printf 'help\n// todo later\nhelper help\n' > src/lib/help.c; printf '#define HELP 1\n' > src/lib/help.h
printf 'Read me\nhelp is here\n' > doc/readme; printf 'nothing\n' > "doc/two words/a file"
printf 'bin\0help\n' > data.bin; : > zero; head -c 5000 /dev/zero > big
echo "-- grep"
grep -r help src doc | sort; grep -rl TODO . | sort; grep -rli todo src | sort
grep -rn --include='*.c' help src | sort; grep -rL help src doc | sort; grep -rc help src | sort
grep -rh '^help' src | sort; grep -r help --exclude-dir=lib src
grep -n end src/main.c; grep -v help src/main.c; grep -c help src/lib/help.c; grep -i HELP src/lib/help.c
grep -w help src/lib/help.c; grep -x help src/lib/help.c; grep -o 'help[a-z]*' src/lib/help.c
grep -on he src/lib/help.c | tail -n 1; grep -b end src/main.c
grep -A1 calls src/main.c; grep -B1 end src/main.c; seq 20 | grep -C1 '5$'; seq 5 | grep -m2 .
grep -e main -e end src/main.c; printf 'main\nend\n' | grep -f - src/main.c; grep -F '// ' src/lib/help.c
grep -q help data.bin; echo "in a binary file: $?"; grep -ac help data.bin; grep -s x missing; echo "code $?"
echo "-- regular expressions"
printf '%s\n' ab aab abab a.b 'a+b' '' 'x1y22' äb 'foo(bar)' > r; grep 'a\+b' r; grep 'a+b' r
grep -E '^(ab){2}$' r; grep -E 'a+b' r | wc -l; grep '^$' r | wc -l; grep '^.b$' r; grep -oE '[0-9]+' r
grep -E '\(.*\)' r; grep '\(ab\)\1' r; grep '[[:digit:]]' r; grep -c '' r; grep -E 'a\.b|\+' r
grep '\<foo\>' r; grep -vE '[a-z]|^$' r; echo "code $?"
echo "-- find"
find . | sort; find src -type f | sort; find . -type d -name '*w*'; find . -name '*.[ch]' ! -name 'help.*'
find . -empty | sort; find . -size +4k; find . -maxdepth 1 -type f | sort; find . -mindepth 3 | sort
find src -path '*lib*' -name '*.h'; find . -iname README
find . \( -name zero -o -name big \) -printf '%f %s %y\n' | sort; find . -regex '.*/h.*\.c'
find . -name lib -prune -o -name '*.c' -print; find doc -depth | tail -n 1
touch -d '2001-01-01' zero; touch -d '2020-01-01' big; find . -newer big -name '*.c' | wc -l
find . ! -newer big -type f | sort; find . -newermt 2019-01-01 ! -newermt 2021-01-01
find zero -printf '%TY-%Tm-%Td %P %h %p\n'; find . -mtime +1000 -name 'z*'
echo "-- find with programs"
find src -name '*.c' -exec wc -l {} \; | sort; find src doc -type f -exec cat {} + | wc -l
find . -name '*.c' -exec grep -q TODO {} \; -print; find doc -type f -execdir sh -c 'echo "$1"' _ {} \; | sort
find . -name '*.h' -exec sh -c 'for f; do echo "${f##*/} in ${f%/*}"; done' _ {} +
cp -r src copy; find copy -name '*.h' -delete; find copy -type f | sort; find copy -type d -empty -delete
ls copy; find copy -depth -delete; ls -d copy 2>/dev/null || echo "copy is gone"
echo "-- xargs"
seq 10 | xargs; seq 7 | xargs -n 3; seq 3 | xargs -I{} echo "<{}>"; printf 'a b\0c\0' | xargs -0 printf '[%s]'
echo; echo "'x y' \"z\" a\\ b" | xargs -n1; seq 6 | xargs -L2 echo l; echo a,b,c | xargs -d, -n1 echo -n
xargs < /dev/null echo "runs once"; xargs -r < /dev/null echo never
find doc -type f -print0 | sort -z | xargs -0 wc -c
seq 8 | xargs -P4 -n1 sh -c 'echo "$(( $1 * $1 ))"' _ | sort -n | paste -sd' '
seq 1 20000 | xargs -n 5000 | wc -l; seq 1 60000 | xargs -s 100000 echo | wc -w
seq 3 | xargs -n1 sh -c 'exit $(( $1 == 2 ))' _; echo "code $?"
find . -name '*.c' | sort | xargs sed -i 's/help/HELP/'; grep -rc HELP src | sort
find src -type f | sort | xargs cat | cksum
