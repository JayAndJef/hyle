# sort, uniq, comm, join, cut, paste, tr and nl on small files.

printf '%s\n' '3 pear 1.5 May' '1 apple 10 Jan' '2 Banana 9 Dec' '10 cherry 1e2 Feb' '1 apple 2 Mar' '2 fig -3 Apr' > f
echo "-- sort"
for o in "" -r -n -nr -u "-k2" "-k2f" "-k3n" "-k3g" "-k4M" "-k1,1n -k3,3nr" "-k2.2,2.3" "-s -k1,1n"; do echo "$o: $(sort $o f | cut -d' ' -f1,3 | paste -sd,)"; done
printf '%s\n' v1.10 v1.9 v1.2.1 v1.2 | sort -V | paste -sd' '
printf '%s\n' 2K 1M 512 1G | sort -h | paste -sd' '
printf 'b:2\na:3\nc:1\n' | sort -t: -k2 | paste -sd' '; printf '%s\n' b A a B ä Z | sort | paste -sd' '
printf '%s\n' b A a B | sort -f | paste -sd' '
printf '%s\n' " b" "a" "  c" | sort -b | tr -d '\n'; echo; printf 'b\0a\0' | sort -z | tr '\0' ' '; echo
sort -c f 2>/dev/null; echo "-c: $?"; sort f > s; sort -c s; echo "-c: $?"; sort -o f f
cmp f s && echo "in place"; sort -m <(printf 'a\nc\n') <(printf 'b\nd\n') | paste -sd' '
echo "-- uniq"
printf '%s\n' a a b a A c c c > u; uniq u | paste -sd' '; uniq -c u | awk '{print $1 $2}' | paste -sd' '
uniq -d u | paste -sd' '; uniq -u u | paste -sd' '; uniq -i u | paste -sd' '
printf '%s\n' '1 x' '2 x' '3 y' | uniq -f1; printf '%s\n' abx aby acz | uniq -w2
sort u | uniq -c | sort -k1,1nr -k2 | sed 's/^ *//'
echo "-- comm and join"
printf '%s\n' a b c e > l; printf '%s\n' b c d e > r; comm l r; comm -3 l r | tr '\t' '>'; comm -23 l r
printf '1 one\n2 two\n4 four\n' > n; printf '1 uno\n2 due\n2 dos\n3 tre\n' > i; join n i; echo
join -a1 -a2 -e- -o0,1.2,2.2 n i; echo; join -v1 n i
join -t: -1 2 -2 1 <(printf 'x:k1\ny:k2\n') <(printf 'k1:p\nk2:q\n')
echo "-- cut and paste"
echo "a:b:c:d" | cut -d: -f2; echo "a:b:c:d" | cut -d: -f1,3-
echo "a:b:c:d" | cut -d: -f-2 --output-delimiter=' '; echo abcdef | cut -c2-4,6; echo abcdef | cut -b1,3
echo "none" | cut -d: -f2; echo "none" | cut -s -d: -f2; echo a:b:c | cut -d: --complement -f2
paste l r; paste -d, l r n; paste -s l r; seq 6 | paste - - -; seq 4 | paste -d'+=' - -
echo "-- tr"
echo "Hello World" | tr 'a-zA-Z' 'n-za-mN-ZA-M'; echo "aabbcc" | tr -s a-b; echo "a1b2" | tr -d 0-9
echo "a1 b2" | tr -cd '0-9\n'; echo "a  b" | tr -s ' ' '\n'; echo abc | tr abc x-z
echo "tab" | tr ab '\t\101'; echo abcd | tr a-d '[x*]'; echo 'low' | tr '[:lower:]' '[:upper:]'
echo "-- nl, tac, rev order and columns"
printf 'a\n\nb\n' | nl -ba -w2 -s') '; printf 'a\n\nb\n' | nl -w3; tac l | paste -sd' '
seq 10 | pr -3 -t -w 30 | expand; echo "a b c d e f g h" | fmt -w 7; echo "a long line to fold" | fold -s -w 8
printf 'a\tb\n' | expand -t4; echo "        x" | unexpand | cat -A
seq 5 | shuf | sort | paste -sd' '; seq 1 0.5 3 | paste -sd' '; seq -w 8 11 | paste -sd' '; seq -s, 10 -3 1
seq -f 'n%03g' 2; printf '%s\n' 'a b' 'c a' 'b d' | tsort | paste -sd' '; numfmt --to=iec 2048 1000000
numfmt --from=si 3K; factor 360 97
