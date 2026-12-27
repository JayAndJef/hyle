# tar and gzip: packing a tree of files, listing, unpacking, and comparing with the first tree.

mkdir -p tree/a/b/c tree/empty; echo one > tree/one; seq 5000 > tree/a/numbers; : > tree/a/b/zero
printf '\0\1\2' > tree/a/b/c/bin; echo spaces > "tree/a file"; ln -s one tree/link; ln -s a/b tree/dirlink
ln -s nowhere tree/broken; echo ä > tree/größe
n=long; for i in {1..9}; do n+=-and-longer; done; echo long > "tree/a/$n-$n"
find tree -exec touch -h -d '2020-02-02 02:02:02' {} +
names() { ( cd "$1" && find . -printf '%P %y %l\n' | sort ); }
same() { diff -r --no-dereference "$1" "$2" && cmp <(names "$1") <(names "$2") && echo "$3: the same"; }
echo "-- out and in"
tar cf t.tar tree; tar tf t.tar | sort | cut -c1-40; mkdir u; tar xf t.tar -C u; same tree u/tree plain
readlink u/tree/link u/tree/dirlink u/tree/broken; stat -c %y u/tree/one | cut -d. -f1
tar czf t.tgz tree; gzip -t t.tgz; echo "gzip -t $?"; rm -r u; mkdir u; tar xzf t.tgz -C u
same tree u/tree "with -z"; rm -r u; mkdir u; tar xf t.tgz -C u; same tree u/tree "found out itself"
tar cf - tree | gzip -9 | gzip -dc | ( mkdir p; cd p || exit; tar xf - ); same tree p/tree "through pipes"
(( $(wc -c < t.tgz) * 3 < $(wc -c < t.tar) )) && echo "smaller"
tar cf - -C tree . | tar xf - -C u/tree; same tree u/tree "over it"
tar --format=ustar -cf f.tar tree 2>/dev/null; echo "a name too long for ustar: $?"
for f in pax gnu; do tar --format=$f -cf f.tar tree; echo "$f $?"; rm -rf q; mkdir q; tar xf f.tar -C q; same tree q/tree $f; done
echo "-- parts"
tar tf t.tar tree/a/b | sort; tar xOf t.tar tree/one; mkdir v; tar xf t.tar -C v --strip-components=2 tree/a/b
find v | sort; tar xf t.tar -C v --wildcards '*/one'; cat v/tree/one
tar cf x.tar --exclude='*.o' --exclude=b -C tree a; tar tf x.tar | wc -l
printf 'tree/one\ntree/a file\n' > list; tar cf l.tar -T list; tar tf l.tar
tar cf s.tar --sort=name --owner=0 --group=0 --numeric-owner --mode=644 --mtime='2001-01-01 00:00:00' tree/one tree/a/numbers
cksum s.tar; tar tvf s.tar
tar cf m.tar --transform='s/^tree/other/' tree/one; tar tf m.tar
echo "-- changing an archive"
echo two > tree/two; tar rf l.tar tree/two; tar tf l.tar | paste -sd,; echo "new one" > tree/one
touch -d 2021-01-01 tree/one; tar uf l.tar tree/one tree/two; tar tf l.tar | wc -l; tar xOf l.tar tree/one
tar --delete -f l.tar tree/two; tar tf l.tar | paste -sd,; tar df t.tar tree/one > /dev/null 2>&1
echo "tar -d: $?"; tar df t.tar tree/a/numbers; echo "tar -d: $?"
head -c 20000 t.tar | tar tf - > /dev/null 2>&1; echo "cut off: $?"; tar xf missing.tar 2>/dev/null
echo "missing: $?"
echo "-- gzip"
seq 20000 > s; cp s keep; gzip s; ls s*; gzip -d s.gz; cmp s keep && echo same; gzip -k s
gzip -l s.gz | awk 'NR == 2 { print $2, $4 }'; zcat s.gz | cksum; gunzip -c s.gz | cmp - s && echo same
gzip -1c s > 1.gz; gzip -9c s > 9.gz; (( $(wc -c < 9.gz) <= $(wc -c < 1.gz) )) && echo "-9 is smaller"
cat 1.gz 9.gz | gzip -d | wc -l
echo text | gzip -n | od -An -tx1 | cut -c1-30; echo text | gzip -d 2>/dev/null; echo "no gzip: $?"
head -c 1000 s.gz | gzip -dc 2>/dev/null | head -n 1; gzip -k s < /dev/null 2>/dev/null; echo "exists: $?"
head -c 300000 /dev/zero | gzip | gzip -d | wc -c
