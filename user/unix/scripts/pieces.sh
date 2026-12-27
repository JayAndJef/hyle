# Parts of files: head, tail, split, csplit, tee, dd, od, wc, checksums, and readers that stop early.

seq 1 1000 > n
echo "-- head and tail"
head -n 2 n; tail -n 2 n; head -c 6 n; tail -c 5 n; head -n -998 n; tail -n +999 n; tail -c +3890 n
head -n 3 n | tail -n 1; head -qn1 n n; head -n1 n n; tail -n1 n n; head -n 0 n; wc -l < <(tail -n 2000 n)
{ head -n 1 > /dev/null; echo "rest: $(wc -l)"; } < <(printf 'a\nb\n'); { head -n 1; head -n 1; } < n
echo "-- a reader that stops early"
seq 1 100000 | tee copy | head -n 1; echo "${PIPESTATUS[0]} ${PIPESTATUS[1]}"
seq 1 100000 | tee -p all | head -n 1; echo "${PIPESTATUS[1]}"; wc -l < all
yes "a line" | head -n 100000 | wc -c; yes | sed 5q | wc -l; yes | awk 'NR == 3 { exit 4 }'
echo "${PIPESTATUS[*]}"; seq 1 100000 | grep -m 2 9; echo "${PIPESTATUS[*]}"; seq 1 100000 | grep -q 5
echo "${PIPESTATUS[*]}"
echo "-- tail that follows"
echo start > log
{ sleep 0.4; echo one >> log; sleep 0.2; echo two >> log; echo end >> log; } & tail -n +1 -s 0.05 -f log | sed '/end/q' 
wait
echo "-- tee"
echo x | tee t1 t2 | tr x y; cat t1 t2; echo z | tee -a t1 > /dev/null; paste -sd' ' t1
echo "-- split"
split -l 300 n p.; wc -l p.*; cat p.* | cmp - n && echo "same"; split -b 1K -d -a 3 n b; echo b0*
cat b0* | cmp - n && echo "same"; split -n 3 n c; wc -c c?? | tail -n 1
seq 10 | split -l 4 --filter='paste -sd+ > $FILE' - g; cat ga?; split -n l/2/4 n | head -n 1
printf '%s\n' a b == c == d > m; csplit -s m '/==/' '{*}'
for f in xx*; do echo "$f: $(paste -sd' ' "$f")"; done
echo "-- dd"
dd if=n bs=4 skip=2 count=2 status=none | od -An -c
printf 'XY' | dd of=t1 bs=1 seek=1 conv=notrunc status=none; od -An -c t1
dd if=/dev/zero bs=1K count=3 status=none | wc -c; echo abc | dd conv=ucase status=none; truncate -s 5 t2
od -An -tx1 t2; truncate -s 1 t2; cat t2; echo; truncate -s 100K hole; tail -c 3 hole | od -An -tu1
echo "-- od and others"
printf '\001\177\200\377AB' > bin; od -An -tx1 bin; od -An -tu1 bin; od -An -td2 -N4 bin; od -c bin
od -An -tx4 -v <(printf 'abcdefgh'); base64 bin; base64 -d <<< SGVsbG8K; base32 bin
printf 'a\tb\r\n' | cat -A; printf '1\n\n\n2\n' | cat -sn
echo "-- wc and checksums"
wc n; wc -L n; printf 'äö\n' | wc -m; printf 'äö\n' | wc -c; printf 'no end' | wc -l; cksum n; sum n; md5sum n
sha1sum n; sha256sum n; b2sum -l 128 n; sha256sum n t1 > sums; sha256sum -c sums; echo change >> t1
sha256sum -c sums 2>/dev/null; echo "code $?"
