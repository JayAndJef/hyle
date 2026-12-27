# Files and folders: mkdir, cp, mv, rm, ln -s, test, touch -d, stat, realpath, mktemp and install.

echo "-- folders"
mkdir a; mkdir -p b/c/d; mkdir a 2>/dev/null; echo "$?"; mkdir x/y 2>/dev/null; echo "$?"; rmdir b 2>/dev/null
echo "not empty: $?"; rmdir -p b/c/d; ls; mkdir -v z; rmdir z; mkdir -- -m; ls; rmdir ./-m
( cd a || exit; pwd | sed 's|.*/||'; cd ..; cd - > /dev/null; echo "${PWD##*/}" )
(cd -P a/../a && echo "${PWD##*/}"); pushd a > /dev/null; popd > /dev/null; ls -d a
echo "-- cp"
echo text > f; cp f g; cmp f g; cp f a; cp f g a; ls a; cp a b 2>/dev/null; echo "$?"; cp -r a b; ls b
cp -r a b; ls b b/a; cp -r a/. c; ls c; mkdir -p t/u; cp -t t f g; ls t; cp f missing/x 2>/dev/null; echo "$?"
cp f f 2>/dev/null; echo "itself: $?"; cp -v f h; echo new > n; cp -n n f; cat f; cp -b n h; cat h h~
cp --parents b/a/f t; ls t/b/a; head -c 300000 /dev/zero | tr '\0' x > big; cp big big2
cmp big big2 && wc -c < big2
echo "-- mv"
mv g g2; ls g 2>/dev/null; cat g2; mv g2 a; ls a; mv a/f a/g c; ls c; mv c c2; ls c2; mkdir d; mv c2 d; ls d
mv f n; cat n; mv d d2; ls d2/c2; mv -t t n h; ls t; mv d2 d2/x 2>/dev/null; echo "into itself: $?"
echo 1 > m1; echo 2 > m2; mv -n m1 m2; cat m2; mv m1 m2; cat m2; mv -v m2 m3; mv missing x 2>/dev/null
echo "$?"; mkdir e1 e2 e3; echo > e3/f; mv -T e1 e2; ls -d e?; mv -T e2 e3 2>/dev/null; echo "not empty: $?"
echo "-- ln -s"
echo target > file; ln -s file l; cat l; readlink l; echo through > l; cat file; ln -s missing broken
cat broken 2>/dev/null; echo "$?"; echo made > broken; cat missing; ln -s file l 2>/dev/null
echo "exists: $?"; ln -sf missing l; readlink l; ln -sfn t dl; ls dl | head -n 1; ln -sfn d2 dl; readlink dl
ls dl/; ln -s loop2 loop1; ln -s loop1 loop2; cat loop1 2>/dev/null; echo "loop: $?"; ln -s ../file t/up
cat t/up; cp l l2; [[ -L l2 ]] || echo "a copy of the file"; cp -P l l3; readlink l3; cp -r t t2
readlink t2/up; ln -sr t/u/none rel; readlink rel; rm l; ls -d missing l 2>/dev/null; rm dl; ls -d d2
readlink file; echo "no link: $?"; realpath --relative-to=. t/up t/../t; readlink -f t/up | sed 's|.*/||'
readlink -e loop1; echo "$?"
echo "-- test"
for o in e f d L h r w p S b c; do r=; for x in file t t/up loop1 none /dev/null; do [ -$o $x ] && r+="$x "; done; echo "-$o: $r"; done
: > zero; [ -s zero ] || echo "zero is empty"; [ -s file ] && echo "file is not"
[ file -ef ./file ] && echo same; [ file -ef t/up ] && echo "same through a link"
[ file -ef zero ] || echo other
echo "-- times"
touch -d '2020-01-02 03:04:05' o; touch -d '2021-01-01' w; [[ o -ot w && w -nt o ]] && echo older
[[ o -nt none ]] && echo "newer than nothing"; date -r o '+%F %T'; stat -c '%Y %s %F' o; touch -r o w
[[ o -ot w || o -nt w ]] || echo "same time"; ls -l --time-style=+%F o | awk '{ print $5, $6, $7 }'
touch -d @86400.5 o; stat -c %.1Y o; touch -c none; ls none 2>/dev/null; echo "$?"; touch -t 199912312359.58 o
date -r o +%s; touch -d '2020-01-02 +1 day' o; date -r o +%F; cp -p o keep; date -r keep +%F
touch -d 2001-01-01 1; touch -d 2002-01-01 2; touch -d 2003-01-01 3; ls -t 1 2 3; ls -tr 1 2 3 | head -n 1
cp -u 1 3; date -r 3 +%Y; touch -hd 2005-01-01 t/up; stat -c %y t/up | cut -c1-10
echo "-- ls and others"
mkdir s
( cd s || exit; printf 12345 > five; printf 1 > one; mkdir d; ln -s one lo; : > .hid; ls; ls -a; ls -A; ls -S five one; ls -r; ls -p; ls -m; ls -R .. | grep -c five; ls -Q five; ls -d .* | paste -sd' '; dir -1 )
stat -c '%n %s %F' s/five s/d s/lo | sed 's/ [0-9]* directory/ directory/'
du --apparent-size -b s/five | cut -f1; basename /x/y.c .c; dirname /x/y.c z; basename -a a/b c/d
[[ $(mktemp -d tmp.XXXX) == tmp.???? ]] && ls -d tmp.* | wc -l; x=$(mktemp)
[[ -f $x && ! -s $x ]] && echo "made"; rm "$x"; install -D file in/st/all; cat in/st/all
pathchk -p 'a b' 2>/dev/null; echo "$?"
echo "-- rm"
rm missing2 2>/dev/null; echo "$?"; rm -f missing2; echo "$?"; rm s 2>/dev/null; echo "a folder: $?"
rm -d s 2>/dev/null; echo "not empty: $?"; rm -r s; ls s 2>/dev/null; echo "$?"; rm -rv b/a | wc -l
echo x > -f; rm ./-f; rm -- file; ls file 2>/dev/null; mkdir -p deep/{1..5}/{1..5}/{1..4}
touch deep/{1..5}/{1..5}/{1..4}/f; find deep | wc -l; rm -r deep; ls -d deep 2>/dev/null; echo "$?"
echo open > op; exec 3< op; rm op; cat <&3; exec 3<&-; mkdir all; touch all/{1..9}; rm all/*; ls all | wc -l
