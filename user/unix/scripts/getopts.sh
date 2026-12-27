# getopts: single and joined options, options with a word, errors in both styles, and several rounds.

parse() {
    local OPTIND=1 OPTARG o verbose=0 out=none list=()
    while getopts ':vo:l:' o; do
        case $o in
            v) verbose=$((verbose + 1)) ;;
            o) out=$OPTARG ;;
            l) list+=("$OPTARG") ;;
            :) echo "-$OPTARG needs a word"; return 1 ;;
            \?) echo "-$OPTARG is unknown"; return 2 ;;
        esac
    done
    shift $((OPTIND - 1))
    echo "verbose=$verbose out=$out list=${list[*]} rest=$# [$*]"
}
echo "-- good ones"
parse; parse -v; parse -vvv a b; parse -o file x; parse -ofile x; parse -vofile -v x
parse -l 1 -l 2 -l "3 4" -- -v; parse a -v; parse - -v; parse -o -v; parse -o ''
echo "-- wrong ones"
parse -x; echo "code $?"; parse -o; echo "code $?"; parse -vx; echo "code $?"; parse -v -l; echo "code $?"

echo "-- with messages"
bash -c 'while getopts "ab:" o; do echo "$o [${OPTARG-unset}] $OPTIND"; done; echo "end $OPTIND"' prog -a -z -b
bash -c 'OPTERR=0; while getopts "ab:" o; do echo "$o"; done' prog -z

echo "-- step by step"
set -- -ab -c word rest
while getopts abc: o; do echo "$o OPTIND=$OPTIND ${OPTARG-}"; done; echo "code $? next is ${!OPTIND}"
OPTIND=1; getopts abc: o; echo "again $o"
OPTIND=1; while getopts xy: o -y 5 -x; do echo "own words: $o ${OPTARG-}"; done

echo "-- a small program"
cat > greet <<'END'
usage() { echo "usage: greet [-n times] [-u] name" >&2; exit 64; }
times=1 upper=
while getopts n:uh o 2>/dev/null; do
    case $o in n) times=$OPTARG ;; u) upper=1 ;; *) usage ;; esac
done
shift $((OPTIND - 1)); (( $# == 1 )) || usage
for ((i = 0; i < times; i++)); do t="hello $1"; echo "${upper:+${t^^}}${upper:-$t}"; done | sed 's/1$//'
END
bash greet Ada; bash greet -un2 Bob; bash greet; echo "code $?"; bash greet -q x; echo "code $?"
