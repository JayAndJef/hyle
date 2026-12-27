# compare NAME SCRIPTS OUT: runs SCRIPTS/NAME.sh in an empty folder. Its output goes to
# OUT/NAME.expected on Linux, which is OUT = SCRIPTS, and otherwise to OUT/NAME.out.
#
# The first row says how it ended. If there is an output of Linux, differences follow.
name=$1 scripts=$2 out=$2/$1.expected
[ "$2" = "$3" ] || out=$3/$1.out
folder=$(mktemp -d "/tmp/$name.XXXXXX") && cd "$folder" || exit
env -i LC_ALL=C.UTF-8 TZ=UTC0 PATH=/usr/bin:/bin bash "$scripts/$name.sh" < /dev/null 2>&1 |
    cat > "$out"
code=${PIPESTATUS[0]}
read -r sum _ < <(sha256sum < "$out")
echo "code $code, $(wc -c < "$out") bytes, $sum"
[ "$2" = "$3" ] || diff "$scripts/$name.expected" "$out" | cut -c 1-150 | head -n 30
cd /
rm -r "$folder"
