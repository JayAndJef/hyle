# Command substitution $( ) and process substitution <( ) and >( ).

echo "-- what is left of the output"
x=$(printf 'a\n\nb\n\n\n'); echo "[$x]"
x=$(printf '  spaces  '); echo "[$x]"; echo $x
x=$(true); echo "[${x}]"
x=$(printf '\n\n'); echo "${#x}"
echo "$(echo "$(echo "$(echo deep)")")" `echo \`echo old\``
echo "a $(echo '"' "'" ')') b"

echo "-- codes"
x=$(exit 5); echo "$?"
echo "$(exit 5)" > /dev/null; echo "$?"
local_code() { local x=$(exit 5); echo "$?"; local y; y=$(exit 5); echo "$?"; }; local_code
x=$(echo out; echo err >&2) 2>/dev/null; echo "$x"
x=$( { echo out; echo err >&2; } 2>&1 ); echo "$x"

echo "-- files"
echo "content of a file" > f; echo "$(< f)"
x=$(cat f f | wc -l); echo $((x))
echo $(ls | wc -l)

echo "-- words"
set -- $(echo "a b   c"); echo $#
set -- "$(echo "a b   c")"; echo $#
IFS=:; set -- $(echo "a b:c d"); echo "$#: $1"; unset IFS
mkdir g; touch g/1 g/2; echo $(echo 'g/*')

echo "-- in the same shell"
v=old
x=${ v=new; echo "output"; }; echo "$x $v"
x=${| REPLY="by REPLY"; v=newer; }; echo "$x $v"

echo "-- large"
x=$(seq 1 60000); echo "${#x}"
x=$(head -c 1000000 /dev/zero | tr '\0' z); echo "${#x}"
n=0; for i in {1..60}; do n=$((n + $(echo "$i"))); done; echo "$n"

echo "-- reading from a process"
cat <(echo one) <(echo two)
diff <(printf 'a\nb\n') <(printf 'a\nc\n'); echo "code $?"
paste -d+ <(seq 3) <(seq 4 6) <(seq 7 9)
comm -12 <(printf '%s\n' a b c) <(printf '%s\n' b c d)
n=0; while read -r x; do n=$((n + x)); done < <(seq 10); echo "the loop runs here: $n"
mapfile -t lines < <(printf 'x\ny z\n'); echo "${#lines[@]} ${lines[1]}"
cat < <(cat < <(echo nested))
wc -c < <(head -c 300000 /dev/zero)
head -n 1 <(seq 1 100000)

echo "-- the code of a process"
cat <(echo text; exit 3); wait $!; echo "code $?"

echo "-- writing to a process"
echo "to upper case" > >(tr a-z A-Z > up); wait $!; cat up
seq 5 | tee >(awk '{s += $1} END {print s}' > sum) > copy
# Only the child that became tee knows awk, so nobody here can wait for it.
until [[ -s sum ]]; do sleep 0.02; done; cat sum; wc -l < copy
exec 4> >(sort > sorted); p=$!
echo c >&4; echo a >&4; echo b >&4
exec 4>&-; wait "$p"; paste -sd' ' sorted

echo "-- as a word"
f() { local x; read -r x < "$1"; echo "f reads $x"; }; f <(echo hello)
[[ -p <(:) ]] && echo "it is a pipe"
