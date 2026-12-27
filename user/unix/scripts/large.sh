# A few MiB through pipelines of several programs, with checksums at the end. Nothing is larger than 5 MiB.

echo "-- numbers through eleven programs"
seq 1 400000 | tee numbers | awk '{ print $1 * 7 % 400009, $1 }' | sort -n | cut -d' ' -f2 | tr 0-9 a-j | gzip -1 | gzip -d | tr a-j 0-9 | tee mixed | sha256sum
wc -c < numbers; sort -n mixed | cmp - numbers && echo "sorted back"; rm mixed
echo "-- bytes of all values"
awk 'BEGIN { x = 1; for (i = 0; i < 400000; i++) { x = (x * 16807) % 2147483647; printf "%06x", x % 16777216 } }' | tr 0-9a-f 0-9A-F | basenc -d --base16 > bytes
wc -c < bytes; sha256sum < bytes; md5sum < bytes; od -An -v -tu1 -w1 bytes | sort -n | uniq -c | wc -l
base64 bytes | tee text | wc; base64 -d text | cmp - bytes && echo "base64: the same"
gzip -c bytes | gzip -d | cmp - bytes && echo "gzip: the same"; rm text
xxd() { od -An -v -tx1 | tr -d ' \n'; }
head -c 1000000 bytes | xxd | tr a-f A-F | basenc -d --base16 | cmp - <(head -c 1000000 bytes) && echo "od: the same"
echo "-- pieces"
split -b 200000 -d bytes piece.; ls piece.* | wc -l; cat piece.* | sha256sum
# In Hyle, what a shell has started with "&" ends with it, so this one has to wait for them.
{ for f in piece.*; do cksum < "$f" & done; wait; } | wc -l; rm piece.*
for bs in 1 7 4096 65536 65537 1000000; do head -c 3000000 bytes | head -c $((bs == 1 ? 20000 : 1200000)) | dd bs=$bs iflag=fullblock status=none | cksum; done
echo "-- through the shell"
{ while IFS= read -r x; do printf '%s\n' "${x/7/seven}"; done; } < <(head -n 30000 numbers) | cksum
x=$(< numbers); echo "${#x}"; printf '%s\n' "$x" | cmp - numbers && echo "a variable of 2.6 MB"; unset x
echo "-- several at the same time"
for i in 1 2 3 4; do { head -c 1200000 bytes | gzip -1 | gzip -d | sha256sum | cut -c1-16 > "sum$i"; } & done
wait; sort -u sum? | tee /dev/null | wc -l; cat sum1
{ head -c 500000 bytes; head -c 500000 /dev/zero; } | tee >(wc -c > c1) >(cksum > c2) | sha256sum
while [[ ! -s c1 || ! -s c2 ]]; do sleep 0.05; done; cat c1 c2
echo "-- text"
awk 'BEGIN { split("alpha beta gamma delta epsilon zeta eta theta iota kappa", w); x = 7; for (i = 0; i < 60000; i++) { l = ""; for (j = 0; j < 8; j++) { x = (x * 16807) % 2147483647; l = l w[x % 10 + 1] " " } print l } }' > words
wc words
tr ' ' '\n' < words | grep . | sort | uniq -c | sort -k1,1nr | sed 's/^ *//' | head -n 3
grep -c 'alpha beta' words; sed 's/eta/ETA/g;y/abc/ABC/' words | cksum; sort -u words | wc -l
awk '{ $1 = $1; n += length } END { print n }' words; tac words | tac | cmp - words && echo "tac twice"
paste -d' ' words words | cut -d' ' -f1-8 | cksum; diff words <(sed 's/^zeta/ZETA/' words) | grep -c '^>'
rm words bytes numbers sum? c1 c2; ls
