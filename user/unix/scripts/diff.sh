# diff, cmp, diff3 and sdiff, and scripts of diff that turn one file into the other. There is no patch in Hyle.

seq 1 12 > a; sed -e '3d' -e '6s/$/ changed/' -e '9a new' a > b
echo "-- formats"
diff a b; echo "code $?"; diff -u --label a --label b a b; diff -c --label a --label b a b | tail -n 8
diff -U0 --label a --label b a b | grep '^@@'; diff -y -W 30 a b | expand
diff --suppress-common-lines -y -W 30 a b | expand; diff -q a b; diff -s a a
diff --unchanged-line-format= --old-line-format='- %L' --new-line-format='+ %L' a b
diff -D NEW a b | grep -c '^#'
echo "-- options"
printf 'A  b\n\nc\n' > x; printf 'a b\nc\n' > y; diff -iwB x y; echo "code $?"; diff -i x y | wc -l
diff -b <(echo 'a  b') <(echo 'a b'); echo "code $?"; diff -I '^#' <(printf '#1\na\n') <(printf '#2\na\n')
echo "code $?"; diff <(printf 'a') <(printf 'a\n'); diff bin1 bin2 2>/dev/null; echo "code $?"
printf 'a\0' > bin1; printf 'b\0' > bin2; diff bin1 bin2; echo "code $?"
echo "-- cmp"
# In some locales it says "char" for "byte", as POSIX has it. Both are right.
word() { local code; "$@" > said; code=$?; sed 's/ char / byte /' said; return $code; }
cmp a a; echo "code $?"; word cmp a b; echo "code $?"; cmp -s a b; echo "code $?"; cmp -l <(echo abc) <(echo axc)
word cmp -n 3 a b; echo "code $?"; cmp -i 1 <(echo xab) <(echo yab); echo "code $?"
echo "-- applying what diff says"
# The format -n of diff: "dLINE COUNT" deletes, "aLINE COUNT" adds the lines that follow. All numbers are those of the old file.
apply() { awk 'NR == FNR { if (left) { add[at] = add[at] $0 "\n"; left--; next } n = substr($1, 2); if ($1 ~ /^d/) for (i = 0; i < $2; i++) gone[n + i]; else { at = n; left = $2 } next } FNR == 1 { printf "%s", add[0] } !(FNR in gone) { print } { printf "%s", add[FNR] }' "$2" "$1"; }
diff -n a b | tee a-to-b; apply a a-to-b | cmp - b && echo "a became b"; diff -n b a > b-to-a
apply b b-to-a | cmp - a && echo "b became a"
seq 1 5000 > old
awk 'NR % 7 == 0 { next } NR % 11 == 0 { print "changed", $0; next } { print } NR % 13 == 0 { print "added after", $0 }' old > new
diff -n old new > script; wc -l < script; apply old script | cmp - new && echo "large ones too"
diff old new | grep -c '^[<>]'; diff old new | cksum; diff -u --label o --label n old new | cksum
diff -d old new | wc -l
# The format -e is a script for ed, which works for sed too if a line with "." alone is taken off and the text gets its marks.
diff -e a b | paste -sd' '
echo "-- folders"
mkdir -p one/sub two/sub; echo same | tee one/s > two/s; echo 1 > one/sub/d; echo 2 > two/sub/d
echo only > one/o; echo only > two/t; diff -r one two; echo "code $?"; diff -rq one two
diff -rN one two | grep -c '^[<>]'; diff -r -x o -x t -x d one two; echo "code $?"
echo "-- three files"
printf '%s\n' 1 2 3 4 5 > base; sed 's/2/two of mine/' base > mine; sed 's/4/four of yours/' base > yours
diff3 mine base yours; diff3 -m mine base yours; echo "code $?"
sed 's/2/two of theirs/' base > theirs; diff3 -m -L mine -L base -L theirs mine base theirs; echo "code $?"
diff3 -e mine base yours; sdiff -s -w 30 mine base | expand
