# Arrays, with numbers and with names as keys: changing, slicing, copying, sorting, mapfile.

echo "-- with numbers"
a=(zero "one 1" two); a[5]=five; a+=(six)
echo "${#a[@]} values, keys ${!a[*]}, last ${a[-1]}, length of [1] ${#a[1]}"
printf '<%s>' "${a[@]}"; echo
printf '<%s>' "${a[*]}"; echo
printf '<%s>' ${a[@]}; echo
unset 'a[1]'; echo "${!a[*]}"
echo "[${a[1]}] [${a[1]-unset}] [${a[2]:+set}]"
echo "${a[@]:2:2} | ${a[@]: -1}"
a[0]+=+; a[2]=${a[2]^^}; echo "${a[*]}"
i=2; echo "${a[i]} ${a[i + 3]} ${a[$((i * 3))]}"
declare -a empty=(); echo "${#empty[@]} [${empty[*]}]"; for x in "${empty[@]}"; do echo never; done
b=("${a[@]}"); echo "${!b[*]}"
c=([3]=x y [1]=z); echo "${!c[*]}: ${c[*]}"
echo "${a[@]/f/F}"; echo "${a[@]#s}"
IFS=,; echo "${a[*]}"; unset IFS
declare -p b c

echo "-- with names"
declare -A m=([red]=1 [green]=2 ["two words"]=3)
m[blue]=4; m[red]+=0
for k in "${!m[@]}"; do echo "$k=${m[$k]}"; done | sort
echo "${#m[@]} ${m["two words"]} ${m[none]-missing}"
unset 'm[red]'; [[ -v m[green] ]] && echo "green is there"; [[ -v m[red] ]] || echo "red is gone"
key='a]b$c'; m[$key]=odd; echo "${m[$key]}"

echo "-- counting words"
declare -A count
for w in to be or not to be that is the question to be; do count[$w]=$(( ${count[$w]:-0} + 1 )); done
for w in "${!count[@]}"; do echo "${count[$w]} $w"; done | sort -k1,1nr -k2

echo "-- from text"
read -ra words <<< "  some words   here "; echo "${#words[@]}: ${words[*]}"
IFS=: read -ra parts <<< "a::b:c d:"; echo "${#parts[@]}"; printf '<%s>' "${parts[@]}"; echo
mapfile -t lines <<< $'l1\n\nl3'; echo "${#lines[@]}"
mapfile -t -s 1 -n 2 some < <(seq 10); echo "${some[*]}"
mapfile -d , -t fields < <(printf 'x,y,z'); echo "${fields[*]}"
show() { echo "row $1: ${2%$'\n'}"; }
mapfile -c 2 -C show rows < <(seq 4)
chars=(); word=hello; for ((i = 0; i < ${#word}; i++)); do chars+=("${word:i:1}"); done; echo "${chars[@]}"

echo "-- sorting in the shell"
list=(9 3 7 1 8 2 5)
for ((i = 0; i < ${#list[@]}; i++)); do
    for ((j = i + 1; j < ${#list[@]}; j++)); do
        if (( list[i] > list[j] )); then t=${list[i]}; list[i]=${list[j]}; list[j]=$t; fi
    done
done
echo "${list[*]}"
readarray -t sorted < <(printf '%s\n' "${list[@]}" | sort -nr); echo "${sorted[*]}"

echo "-- a stack and a queue"
stack=(); stack+=(1); stack+=(2); stack+=(3); echo "${stack[-1]}"; unset 'stack[-1]'; echo "${stack[*]}"
queue=(a b c); queue=("${queue[@]:1}"); echo "${queue[*]}"

echo "-- tables"
declare -A cell
for ((y = 1; y <= 4; y++)); do for ((x = 1; x <= 4; x++)); do cell[$x,$y]=$((x * y)); done; done
for ((y = 1; y <= 4; y++)); do for ((x = 1; x <= 4; x++)); do printf '%4d' "${cell[$x,$y]}"; done; echo; done

echo "-- as words of functions"
total() { local -n l=$1; local s=0 v; for v in "${l[@]}"; do s=$((s + v)); done; echo "$s"; }; total list
join() { local IFS=$1; shift; echo "$*"; }; join + "${list[@]}"
f() { echo "$#"; }; f "${list[@]}"; f "${list[*]}"; f "${empty[@]}"
declare -r fixed=(1 2); { fixed+=(3); } 2>/dev/null; echo "${fixed[*]}"

echo "-- large"
big=({1..20000}); echo "${#big[@]} ${big[19999]}"
s=0; for v in "${big[@]}"; do ((s += v)); done; echo "$s"
