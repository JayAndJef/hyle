# awk: fields, patterns, arrays, functions, printf, strings, getline, pipes, several files, and small programs.

printf '%s\n' 'ada 36 london' 'bob 25 paris' 'cy 41 rome' 'dan 25 london' > p
echo "-- fields and patterns"
awk '{ print $2, $1 }' p; awk '$2 > 30' p; awk '/on$/ { n++ } END { print n+0 }' p
awk 'NR == 2, NR == 3 { print NR ": " $0 }' p; awk '$3 ~ /^[lr]/ && !($1 == "ada")' p
awk '{ $2 = ""; print; print NF }' p | head -n 2; awk 'END { print $1, NR, NF }' p
echo 'a:b::c' | awk -F: '{ print NF, $4; OFS="-"; $1 = $1; print }'
echo 'a1b22c' | awk -F'[0-9]+' '{ print $1 $2 $3 }'; echo abc | awk 'BEGIN { FS = "" } { print $2, NF }'
printf 'a b\nc\n\nd\n' | awk 'BEGIN { RS = ""; FS = "\n" } { print NR, $1 "|" $2 }'
printf 'a;b;c' | awk 'BEGIN { RS = ";" } { printf "%s.", $0 } END { print "" }'
echo "x y z" | awk '{ NF = 2; print; $5 = "e"; print; print $NF, $(NF - 4) }'
echo aabbb12 | awk 'BEGIN { FIELDWIDTHS = "2 3 2" } { print $1, $2, $3 }'
echo "-- arrays"
awk '{ sum[$3] += $2; n[$3]++ } END { for (c in sum) print c, sum[c], sum[c] / n[c] }' p | sort
awk 'BEGIN { a["x"]; print ("x" in a), ("y" in a), length(a); delete a["x"]; print length(a); m[1, 2] = 3; for (k in m) { split(k, q, SUBSEP); print q[1], q[2] } }'
awk '{ a[$1] = $2 } END { PROCINFO["sorted_in"] = "@val_num_desc"; for (k in a) printf "%s ", a[k]; PROCINFO["sorted_in"] = "@ind_str_asc"; for (k in a) printf "%s ", k; print "" }' p
awk 'BEGIN { n = split("c a b", x); asort(x); for (i = 1; i <= n; i++) printf "%s", x[i]; print ""; a[1][2] = 5; print a[1][2] }'
echo "-- strings"
awk 'BEGIN { s = "hello world"; print length(s), index(s, "wor"), substr(s, 7), substr(s, 2, 3), toupper(s), match(s, /o w/), RSTART, RLENGTH; sub(/o/, "0", s); print s; print gsub(/o/, "[&]", s), s; print gensub(/(h)(e)/, "\\2\\1", 1, s) }'
awk 'BEGIN { print length("äö"), toupper("äö"), substr("äöü", 2, 1); print "a" < "b", 10 < 9, "10" < "9", 1 == 1.0, "a" "b" == "ab"; print 1 " " -1; x = "3x"; print x + 4, -"2", !x, !"" }'
echo "-- numbers"
awk 'BEGIN { print 7 / 2, int(-7 / 2), 7 % 3, 2 ^ 10, 2 ** 3, 1e6, 1e20, 0.1 + 0.2, 1 / 3, 100000 * 100000, 123456789.123; printf "%d %5.2f|%-5s|%05d|%x|%c%c|%e|%s%%\n", 3.9, 2.345, "ab", 42, 255, 65, "BC", 12345.678, 5; print sqrt(16), exp(0), log(1), sin(0), atan2(0, -1), int("12abc"); OFMT = "%.2f"; print 3.14159; CONVFMT = "%.3g"; a = 3.14159; print (a "") }'
awk 'BEGIN { srand(5); a = rand(); srand(5); print (a == rand()), (a >= 0 && a < 1); print and(12, 10), or(12, 10), xor(12, 10), lshift(1, 4), strtonum("0x1F") }'
echo "-- control and functions"
awk 'function fact(n) { return n <= 1 ? 1 : n * fact(n - 1) } function fill(a, i) { for (i = 0; i < 3; i++) a[i] = i * i } BEGIN { print fact(10); fill(v); print v[0], v[1], v[2]; i = 5; while (i --> 0) { if (i == 3) continue; if (i == 1) break; printf "%d ", i }; do { i++ } while (i < 10); print i; switch ("b") { case /a/: print "a"; break; case "b": print "is b"; break; default: print "none" } }'
awk 'NR == 1 { next } { print FILENAME, FNR, NR; nextfile }' p p
awk 'BEGIN { exit 3 } END { print "END runs" }'; echo "code $?"
awk -v x='a\tb' -v n=5 'BEGIN { print x, n * 2 }'; awk '{ print v, $1 }' v=1 <(echo a) v=2 <(echo b)
V=env awk 'BEGIN { print ENVIRON["V"], ARGC, ARGV[1] }' word
echo "-- files and programs"
awk '{ print $1 > ($3 ".txt") } END { close("london.txt"); while ((getline l < "london.txt") > 0) print "read", l; print (getline l < "missing") }' p
paste -sd' ' london.txt
awk 'BEGIN { "echo from a command" | getline x; print x; while (("seq 3" | getline y) > 0) s += y; close("seq 3"); print s; print "b\na" | "sort"; close("sort"); print "after sort"; r = system("exit 4"); print r; printf "to stderr\n" > "/dev/stderr"; fflush(); print "x" | "cat 1>&2" }' 2>&1
awk 'BEGIN { c = "sort -r"; print "1\n2" |& c; close(c, "to"); while ((c |& getline l) > 0) print l }'
seq 5 | awk 'NR == 1 { getline; print "next is", $0; getline v; print v, $0 }'
awk '{ print NR ": " $0 >> "log" }' p; awk 'END { print NR }' log
echo "-- programs"
awk 'NR == FNR { age[$1] = $2; next } $1 in age { print $1, age[$1], $2 }' p <(printf 'bob baker\neve spy\ncy clerk\n')
cat > prog.awk <<'END'
#!/usr/bin/awk -f
# Prints how often each word comes, the most frequent first.
{ $0 = tolower($0); gsub(/[^a-z ]/, " "); for (i = 1; i <= NF; i++) count[$i]++ }
END { for (w in count) printf "%d %s\n", count[w], w | "sort -k1,1nr -k2 | head -n 4" }
END
echo "The cat and the dog. The end, and THE cat again; the end" > t; awk -f prog.awk t; chmod 755 prog.awk
./prog.awk t | tail -n 1
awk 'BEGIN { for (y = -5; y <= 5; y++) { l = ""; for (x = -12; x <= 6; x++) { a = b = 0; for (n = 0; n < 30 && a * a + b * b < 4; n++) { t = a * a - b * b + x / 6; b = 2 * a * b + y / 5; a = t } l = l (n == 30 ? "#" : ".") } print l } }'
awk 'BEGIN { n = 8; q(1); print c " solutions" } function q(r, i, j, ok) { if (r > n) { c++; return } for (i = 1; i <= n; i++) { ok = 1; for (j = 1; j < r; j++) if (p[j] == i || p[j] - i == r - j || i - p[j] == r - j) { ok = 0; break } if (ok) { p[r] = i; q(r + 1) } } }'
