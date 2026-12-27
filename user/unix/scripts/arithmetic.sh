# Arithmetic: operators and their order, bases, assignments, limits, errors, let, (( )) and for (( )).

echo "-- operators"
echo $((1 + 2 * 3)) $(((1 + 2) * 3)) $((7 / 2)) $((-7 / 2)) $((7 % 3)) $((-7 % 3)) $((2 ** 10)) $((2 ** 3 ** 2)) $((-2 ** 2))
echo $((5 & 3)) $((5 | 3)) $((5 ^ 3)) $((~5)) $((1 << 10)) $((1024 >> 3)) $((-8 >> 1))
echo $((3 > 2)) $((3 < 2)) $((3 >= 3)) $((3 == 3)) $((3 != 3)) $((!3)) $((!0)) $((1 && 0)) $((1 || 0))
echo $((3 > 2 ? 10 : 20)) $((0 ? 1 : 0 ? 2 : 3)) $((1, 2, 3))
echo "-- variables"
x=5; echo $((x++)) $((++x)) $((x--)) $((--x)) $x
echo $((x += 3)) $((x *= 2)) $((x -= 1)) $((x /= 4)) $((x %= 2)) $((x <<= 4)) $((x |= 1)) $((x ^= 3))
y=x; echo $((y + 1)); unset n; echo $((n + 1)); z='1 + 2'; echo $((z * 2)); a=(4 5 6)
echo $((a[1] * a[a[0] - 2]))
echo "-- bases"
echo $((0x10)) $((010)) $((2#101)) $((36#z)) $((64#_)) $((16#AbC)); printf '%x %o\n' 48879 493
echo "-- limits"
echo $((9223372036854775807)) $((9223372036854775807 + 1)) $((-9223372036854775807 - 2)) $((4294967296 * 4294967296))
echo $(((-9223372036854775807 - 1) / -1)) $((1 << 63)) $((1 << 64))
echo "-- (( )) and let"
((0)); echo $?; ((5)); echo $?; ((x = 0)); echo "$? $x"; let 'x = 4' 'x *= 2'; echo "$? $x"; let 0; echo $?
declare -i i=3; i+=4; echo $i; i="i * 2"; echo $i; i=text; echo $i
echo "-- errors"
for e in '1 / 0' '1 % 0' '1 +' '2 ** -1' '08' '1 = 2' '3#5'; do ( : $((e)) ) 2>/dev/null; echo "$e: code $?"; done
bash -c 'echo $((1 / 0)); echo never' t; echo "code $?"; bash -c '((1 / 0)); echo "goes on: $?"' t
echo "-- loops"
for ((i = 0, j = 10; i < j; i += 3, j--)); do echo -n "$i,$j "; done; echo
for ((;;)); do ((++k == 5)) && break; done; echo "$k"
n=27 s=0; while ((n != 1)); do ((n = n % 2 ? 3 * n + 1 : n / 2, s++)); done; echo "$s steps"
i=3; until ((i-- == 0)); do echo -n "$i "; done; echo
for i in 1 2 3; do for j in 1 2 3; do ((j == 2)) && continue 2; ((i == 3)) && break 2; echo -n "$i$j "; done; done
echo
echo "-- programs"
gcd() { local a=$1 b=$2; while ((b)); do ((t = a % b, a = b, b = t)); done; echo "$a"; }; gcd 1071 462
gcd 1000000007 998244353
primes=()
for ((i = 2; i < 100; i++)); do for ((p = 2; p * p <= i; p++)); do ((i % p == 0)) && continue 2; done; primes+=("$i"); done
echo "${primes[*]}"
root() { local n=$1 r=$1; while ((r * r > n)); do ((r = (r + n / r) / 2)); done; echo "$r"; }; root 1000000
root 2000000000000
bits() { local n=$1 b=; while ((n)); do b=$((n & 1))$b; ((n >>= 1)); done; echo "${b:-0}"; }; bits 0
bits 1000
h=5381; s="hash of a text"
for ((i = 0; i < ${#s}; i++)); do printf -v c %d "'${s:i:1}"; ((h = (h * 33 + c) & 0xffffffff)); done
echo "$h"
RANDOM=42; a=$RANDOM; RANDOM=42
((a == RANDOM && a >= 0 && a < 32768)) && echo "the same seed gives the same number"
