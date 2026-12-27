# Names of files from patterns: *, ?, [ ], hidden files, **, extended patterns, and none at all.

mkdir -p tree/a/b tree/.hidden "tree/with space" && cd tree || exit
touch 1.txt 2.txt 10.txt A.txt b.TXT ä.txt .dot a/x.c a/b/y.c a/b/z.h .hidden/h "with space/f g" -- -dash '[x]' 'a*b' "it's"
echo "-- simple"
printf '%s\n' *
echo *.txt; echo ?.txt; echo [12].txt; echo [!12].txt; echo [[:digit:]]*.txt; echo [[:upper:]]*
echo a/*; echo */*.c; echo */b/*.[ch]; echo .[!.]*; echo with\ space/*; echo "with space"/f*
echo \*; echo '*.txt'; echo "*"; echo a\**; echo \[x\]; echo [[]x]; echo ./-*
echo "-- folders"
echo */; echo */b/
echo "-- nothing fits"
echo *.none; echo "x"*.none
shopt -s nullglob; echo *.none end; set -- *.none; echo $#; shopt -u nullglob
( shopt -s failglob; echo *.none; echo never ) 2>/dev/null; echo "code $?"
echo "-- options"
shopt -s dotglob; echo .*; echo *t; shopt -u dotglob
shopt -s nocaseglob; echo *.txt; shopt -u nocaseglob
shopt -s globstar; echo **/*.c; echo **/; printf '%s\n' a/**; shopt -u globstar; echo **/*.c
GLOBIGNORE='*.txt'; echo *t; unset GLOBIGNORE
echo "-- extended patterns"
shopt -s extglob
echo !(*.txt|*b*|with*|-*|\[*|it*); echo @(1|2).txt; echo +([0-9]).txt; echo ?(1)0.txt 1?(0).txt; echo *(1|0).txt
x=000120; echo "${x##+(0)}"; y="a   b"; echo "${y//+( )/ }"
echo "-- only one level of meaning"
p='*.txt'; echo $p; echo "$p"; q='[12].txt'; for f in $q; do echo "<$f>"; done
for f in *' '*/*; do echo "[$f]"; done
echo "-- in case and [["
for f in 1.txt b.TXT .dot ä.txt "[x]"; do case $f in [0-9]*) echo "$f digit";; *.TXT) echo "$f upper";; .*) echo "$f hidden";; \[*) echo "$f bracket";; ?.txt) echo "$f one letter";; esac; done
echo "-- 300 files"
mkdir ../many; cd ../many || exit; for i in {1..300}; do : > "f$i"; done
set -- *; echo "$# $1 ${300}"; set -- f1?; echo $#; set -- f[1-3]*[05]; echo $#
rm ../many/f1*; set -- *; echo $#; rm ../many/f*; echo *
