# Expansion of variables, braces, words and quotes.

v=/usr/share/file.tar.gz; unset u; e=
echo "-- instead of nothing"
echo "${u-minus} ${u:-colon} ${e-minus} ${e:-colon} ${v:+plus} [${e:+plus}] [${e+plus}]"
echo "${u=assigned} $u"; unset u
bash -c 'echo "${1?no word}"; echo never' t; echo "code $?"
bash -c 'x=; echo "${x:?is empty}"' t; echo "code $?"

echo "-- parts"
echo "${#v} ${v##*/} ${v%/*} ${v%%.*} ${v#*.} ${v##*.} ${v%.*}"
echo "${v:5} ${v:5:5} ${v: -6} ${v: -6:3} ${v:0:-7}"
echo "${v/r/R} ${v//r/R} ${v/#\/usr/home} ${v/%gz/xz} ${v//[aeiou]} ${v//\//:}"
w="hello big world"; echo "${w^} ${w^^} ${w^^[aeiou]} ${w/big /}"; W=LOUD; echo "${W,} ${W,,}"
echo "${w@Q} ${w@U} ${w@u} ${W@L}"; printf '%s\n' "${w//o/&&}"
q="it's \$5"; echo "${q@Q}"; x=$'tab\there\n'; echo "${x@Q}"; y='a\tb'; echo "${y@E}"

echo "-- with letters of several bytes"
t="Grüne €5 日本"; echo "${#t} ${t:0:4} ${t:9} ${t^^}"
[[ é == ? ]] && echo "one character"; printf '%s\n' "${t//[^[:ascii:]]/_}"

echo "-- names"
name=v; echo "${!name}"; prefix_a=1 prefix_b=2; echo "${!prefix_@}"
echo "$((2#1011)) $((16#ff)) $((0x1F)) $((010))"

echo "-- braces"
echo {a,b,c}{1,2} x{,y,z} {1..5} {5..1} {01..10..3} {a..e} {e..a..2} {a,{b,c}}d
echo {single} {} a{b "{a,b}" \{a,b} {1..3}{,}

echo "-- tilde"
HOME=/some/home; echo ~ ~/x "~" a~ ; p=~/bin:~/lib; echo "$p"

echo "-- splitting"
s="  a  b c "; set -- $s; echo "$#"; set -- "$s"; echo "$#"
IFS=,; s="a,,b,c,"; set -- $s; echo "$#: <$1> <$2> <$3>"; IFS=' ,'; s=" a , b,c  d "; set -- $s; echo "$#"
unset IFS
set -- "a b" c; for x in $*; do echo -n "<$x>"; done; for x in "$@"; do echo -n "($x)"; done
for x in "$*"; do echo -n "[$x]"; done; echo
set --; echo "$# <$*>"; printf '<%s>' "$@" "x$@y"; echo
set -- 1 2 3 4 5 6 7 8 9 10 11; echo "$10 ${10} ${@:10} ${*:2:3} ${!#}"; shift 9; echo "$1"

echo "-- quotes"
echo 'a\b"c$d' "a\\b\"c\$d'e" a\ b\'c $'\x41\u00e9\101\\\'' "a
new line" 'it'\''s'
echo "$(echo "inner \"quotes\"")" "`echo \"old\"`"
echo -e 'a\tb\\n\x42\0103'; echo -n; echo -E 'a\tb'; echo -- -n

echo "-- order and side effects"
i=1; echo "$((i++)) $((i++)) $i"; a=1; a=2 eval 'echo $a'; echo "$a"
a=x b=$a$a; echo "$b"; unset z; echo "${z:=$(echo default)}$z"
eval "dyn_$i=yes"; echo "$dyn_3"; cmd='echo "a  b" | tr a A'; eval "$cmd"; $cmd
set -- "$v" "${v%/*}"; echo "$# $2"; set -o noglob; echo *; set +o noglob
printf '%s ' "${v:$((1 + 1)):$(echo 3)}" "${v:${#v}-2}"; echo
