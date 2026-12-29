# A C compiler, and what it needs to build programs in Hyle: the headers, the library and the start
# of a program. It always links everything into one file, because Hyle loads no libraries.
#
# First comes one for this computer, which compiles its small library of functions. Its own
# `configure` finds nothing out for another system, so the one for Hyle is compiled by hand.
./configure --prefix=/usr --cc=gcc --extra-cflags="-O2 -DTARGETOS_Hyle=1" --config-musl \
    --config-bcheck=no --config-backtrace=no --config-predefs=yes --triplet= \
    --sysincludepaths="{B}/include:/usr/include" --libpaths="{B}:/usr/lib" --crtprefix="/usr/lib"
echo '#define CONFIG_TCC_SWITCHES "-static"' >> config.h
make -j"$JOBS" tcc
# Without this, it would take the headers of this computer, which belong to another C library.
make libtcc1.a 'XFLAGS-unx=-B$(TOPSRC) -I/hyle/include'
hyle-cc -O2 -I. -DTARGETOS_Hyle=1 -o tcc-for-hyle tcc.c

install -D tcc-for-hyle "$OUT/usr/bin/tcc"
ln -s tcc "$OUT/usr/bin/cc"
printf '#!/bin/sh\nexec tcc -ar "$@"\n' > "$OUT/usr/bin/ar"
chmod 755 "$OUT/usr/bin/ar"
mkdir -p "$OUT/usr/lib/tcc/include"
cp include/*.h "$OUT/usr/lib/tcc/include"
install --mode=644 libtcc1.a "$OUT/usr/lib/tcc"
cp -r /hyle/include "$OUT/usr/include"
for file in crt1.o crti.o crtn.o libc.a; do
    install --mode=644 "/hyle/lib/$file" "$OUT/usr/lib/$file"
done
# `musl` has these in `libc.a`. The empty files are for programs that ask for them by name.
for name in m pthread rt util dl; do
    install --mode=644 "/hyle/lib/lib$name.a" "$OUT/usr/lib/lib$name.a"
done
