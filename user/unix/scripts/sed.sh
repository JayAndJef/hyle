# sed: addresses, all common commands, regular expressions, the hold space, scripts in files, -i, -n, -E, -s and -z.

printf '%s\n' 'alpha one' 'beta two' '# a comment' '' 'gamma three' 'delta four' > f
echo "-- addresses"
sed -n 2p f; sed -n '$p' f; sed -n '2,3p' f; sed -n '/beta/,/^$/p' f; sed -n '1~3p' f; sed -n '/beta/,+1p' f
sed -n '5,$p;' f; sed '2,$d' f; sed '/^#/d;/^$/d' f; sed -n '/a/!p' f; sed -n '0,/a/p' f; sed -n '$=' f
sed 2q f; sed -n '/two/{s//2/;p}' f
echo "-- s"
echo "a.b.c" | sed 's/\./-/'; echo "a.b.c" | sed 's/\./-/g'; echo "a.b.c" | sed 's/\./-/2'
echo "x=1" | sed 's/\(.*\)=\(.*\)/\2=\1/'; echo "x=1" | sed -E 's/(\w+)=(\w+)/\2=\1/'
echo path/to/x | sed 's|/|:|g'
echo "hello world" | sed 's/o/[&]/g;s/h/\U&/;s/world/\u&/'; echo Word | sed 's/WORD/found/I'
echo "a b" | sed 's/ /\n/'; echo aaa | sed 's/a/b/3'; echo aaaa | sed 's/a/b/2g'; echo "x" | sed -n 's/y/z/p'
echo abc | sed 's/b*/X/g'; echo foo | sed 's/o\{2\}/0/'
echo "äöü" | sed 's/./x/g'; echo "a1b22" | sed -E 's/[0-9]+/<&>/g'; echo "one two" | sed -E 's/\b(.)/\u\1/g'
echo "aXbX" | sed 's/X$//'; echo ab | sed -E 's/(a|b)(a|b)?/[\1\2]/g'; echo "abab" | sed -E 's/(ab)\1/twice/'
echo "-- other commands"
sed -e '1i before' -e '1a after' -e '2c changed' -e '3,$d' f; echo abc | sed 'y/abc/xyz/'
printf 'a\tb\n' | sed -n l; seq 3 | sed '2{h;d};${G}'; seq 4 | sed 'N;s/\n/+/'; seq 3 | sed -n '2{=;p}'
seq 5 | sed '3Q'; seq 3 | sed '2r '<(echo inserted); echo x | sed 's/x/&&/;w out' > /dev/null; cat out
echo "-- hold space and loops"
seq 4 | sed -n '1!G;h;$p'; echo hello | sed '/\n/!G;s/\(.\)\(.*\n\)/&\2\1/;//D;s/.//'
seq 5 | sed ':a;N;$!ba;s/\n/,/g'; echo 1234567 | sed ':a;s/\B[0-9]\{3\}\>/,&/;ta'
printf 'a\\\nb\nc\n' | sed ':x;/\\$/{N;s/\\\n//;bx}'; seq 4 | sed '$!N;P;D' | paste -sd' '
seq 6 | sed 'n;d' | paste -sd' '; echo ok | sed 's/ok/yes/;T;s/yes/YES/'
echo "-- a script in a file"
cat > script.sed <<'END'
# Turns "name: value" into a line of a table.
/^#/d
s/^\([a-z]*\): *\(.*\)$/| \1 | \2 |/
t done
s/.*/| ? | & |/
:done
1i\
| name | value |
END
printf 'color: red\nodd line\n# gone\nsize: 5 cm\n' | sed -f script.sed
printf '#!/usr/bin/sed -f\ns/a/b/\n' > prog; chmod 755 prog; echo aaa | ./prog
echo "-- files"
cp f g; sed -i 's/alpha/ALPHA/' g; head -n 1 g; sed -i.bak '1d' g; wc -l < g; wc -l < g.bak
sed -i -e '$a last' f g; tail -qn 1 f g; sed -n '1p' f g; sed -s -n '1p' f g; sed -n '$p' f g
sed -s -n '$=' f g; sed -i '/./d' g; wc -l < g; ls
printf 'a\0b\0' | sed -z 's/^/>/' | tr '\0' '\n'; printf 'no end' | sed 's/n/N/'; echo; printf 'x' | sed p
echo; sed -n 's/one/1/w changes' f; cat changes; sed '1!d;s/.*/exit/;q7' f; echo "code $?"
