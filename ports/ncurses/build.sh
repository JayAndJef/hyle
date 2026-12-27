# A library that draws on the terminal. `$OUT/for-others` is for the recipes that need it, and
# does not become a part of Hyle. Hyle gets only the description of its own terminal.
./configure $CONFIGURE --enable-widec --enable-overwrite --enable-ext-colors \
    --with-default-terminfo-dir=/usr/share/terminfo --with-terminfo-dirs=/usr/share/terminfo \
    --disable-db-install --disable-home-terminfo --disable-stripping --without-ada \
    --without-cxx --without-cxx-binding --without-debug --without-manpages --without-progs \
    --without-shared --without-tests --without-gpm --without-dlsym --with-build-cc=/usr/bin/gcc
make -j"$JOBS" libs
make install.libs install.includes DESTDIR="$PWD/finished"
mkdir "$OUT/for-others"
cp -r finished/usr/include finished/usr/lib "$OUT/for-others"
# Other programs look for it under these names too.
for name in ncurses curses tinfo; do
    ln -s libncursesw.a "$OUT/for-others/lib/lib$name.a"
done
mkdir -p "$OUT/usr/share/terminfo"
/usr/bin/tic -x -o "$OUT/usr/share/terminfo" /port/hyle.terminfo
