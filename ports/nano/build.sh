# Without checking the spelling and the like, for which it starts programs that Hyle does not have.
./configure $CONFIGURE --sysconfdir=/usr/etc --enable-utf8 --disable-nls --disable-libmagic \
    --disable-speller --disable-linter --disable-formatter --disable-mouse \
    NCURSESW_CFLAGS=-I/needs/ncurses/include NCURSESW_LIBS="-L/needs/ncurses/lib -lncursesw"
make -j"$JOBS" -C lib
make -j"$JOBS" -C src nano
install -D src/nano "$OUT/usr/bin/nano"
# Colours for the languages that people write in Hyle.
for language in c makefile markdown nanorc rust sh; do
    install -D --mode=644 "syntax/$language.nanorc" "$OUT/usr/share/nano/$language.nanorc"
done
mkdir -p "$OUT/usr/etc"
echo 'include "/usr/share/nano/*.nanorc"' > "$OUT/usr/etc/nanorc"
