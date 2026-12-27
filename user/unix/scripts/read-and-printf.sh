# The builtins read and printf: options, separators, formats, and what they return.

echo "-- read"
read -r a b c <<< "one two  three four "; echo "<$a><$b><$c>"
read a <<< 'back\slash\ and'; echo "<$a>"; read -r a <<< 'back\slash\ and'; echo "<$a>"
read a <<< $'joined \\\nlines'; echo "<$a>"
read -r <<< "  whole line  "; echo "<$REPLY>"
IFS= read -r a <<< "  kept  "; echo "<$a>"; read -r a <<< "  cut  "; echo "<$a>"
IFS=: read -r user _ id _ <<< "root:x:0:0:root"; echo "$user $id"
IFS=, read -r a b c <<< "1,,3"; echo "<$a><$b><$c>"
read -r -n 3 a <<< "abcdef"; echo "$a"; read -r -N 5 a <<< $'ab\ncd'; echo "${a@Q}"
read -r -d ';' a <<< "up to; here"; echo "$a"
{ read -r -n 2 a; read -r b; } <<< "xyz"; echo "$a $b"
read -r -n 2 a <<< "äöü"; echo "$a"
printf 'a\0b\0' | while IFS= read -r -d '' x; do echo "zero-ended $x"; done
printf 'no newline' | { read -r x; echo "$? <$x>"; }
read -r x < /dev/null; echo "end of file: $?"
sleep 1 | { read -r -t 0.1 x; echo "too late: $(( $? > 128 ))"; }
echo data | { sleep 0.1; read -t 0; echo "something is there: $?"; read -r x; echo "$x"; }
printf '%s\n' 1 2 3 | { read -r x; cat; }
exec 3<<< "from 3"; read -r -u 3 x; exec 3<&-; echo "$x"

echo "-- printf: numbers"
printf '%d %i %5d|%-5d|%05d %+d % d\n' 1 -2 3 4 5 6 7
printf '%x %X %#x %o %#o %u\n' 255 255 255 8 8 42
printf '%d %d %d %d\n' 0x1f 010 "'A" '"ä'
printf '%.2f %8.3f|%-8.1f|%e %g %G\n' 3.14159 2.71828 1.55 12345.678 0.0001 1e20
printf '%*d|%-*d|%.*f\n' 6 42 6 42 1 2.25
printf '%d\n' 9223372036854775807 -9223372036854775808

echo "-- printf: text"
printf '%s|%10s|%-10s|%.3s\n' text right left cut-here
printf '%b %s\n' 'a\tb\x41' 'a\tb'; printf '%q ' "a b" 'it'"'"'s' '$x' "" $'\n'; echo
printf '%c%c%c\n' abc def ghi; printf '%%\n'; printf 'tab\tnew\\n \101 \x42 \u00e4\n'
printf '%s-%s\n' a b c; printf '%s\n'; printf '<%s>' one two three; echo
printf '%s %d\n' x 1 y 2 z; printf -v v '%04d' 42; echo "$v"
printf '%(%Y-%m-%d %H:%M:%S)T\n' 0 86399 1000000000
printf '%d\n' abc 2>/dev/null; echo "code $?"
printf -v line '%*s' 20 ''; echo "${line// /=}"

echo "-- a table"
while IFS=, read -r name amount price; do
    printf '%-8s %4d %8.2f %10.2f\n' "$name" "$amount" "$price" "$(awk "BEGIN { print $amount * $price }")"
done <<< $'bolts,120,0.15\nnuts,80,0.10\nplates,3,12.50'
