# Here documents and here strings: expansion, quoting, tabs, several at once, and long ones.

name=world
echo "-- with and without expansion"
cat <<END
hello $name, 1 + 2 is $((1 + 2)), $(echo from a command)
a \$name, a \\ and a "quote" stay, a line \
goes on
END
cat <<'END'
hello $name, $((1 + 2)), $(echo nothing) \$ \\ \
END
cat <<"E N D"
quoted $name
E N D
cat <<END
${name:+set} ${none:-default "with quotes"} `echo old style`
END

echo "-- tabs"
	cat <<-END
	one tab
		two tabs
	  spaces after a tab
	END

echo "-- empty"
cat <<END
END
wc -c <<END
END

echo "-- several"
cat - /dev/fd/3 <<A 3<<B
to 0
A
to 3
B
while read -r x <&3; do read -r y <&4; echo "$x-$y"; done 3<<A 4<<B
1
2
A
one
two
B

echo "-- in pipelines, loops and functions"
cat <<END | tr a-z A-Z | sed 's/^/> /'
pipe
line
END
f() {
    cat <<END
function of $1
END
}
f x; f y
while read -r a b; do echo "$b $a"; done <<END
1 one
2 two
END
if grep -q needle <<END
hay needle hay
END
then echo "found"; fi
x=$(cat <<END
in a substitution: ( ' "
END
)
echo "$x"
( cat; echo "end" ) <<END
in a subshell
END

echo "-- one in the other"
bash <<OUTER
echo "outer $name"
cat <<INNER
inner \$((2 * 3)) $((2 * 3))
INNER
OUTER

echo "-- here strings"
cat <<< "one line"
cat <<< $name$name
cat <<< "$(printf 'a\nb\n\n')"
read -r a b <<< "first second third"; echo "$b|$a"
wc -c <<< ""
tr ' ' '\n' <<< "x y z" | sort -r

echo "-- long: 200,000 bytes do not fit into a pipe"
long=$(seq 1 40000 | head -c 200000)
cat <<END | cksum
$long
END
cksum <<< "$long"
printf '%s\n' "$long" | cksum
{ read -r x; echo "first $x"; tail -n 1; } <<< "$long"

echo "-- nobody reads it"
: <<END
$(echo "still runs" >&2)
END
true <<< "$long"; echo "code $?"
