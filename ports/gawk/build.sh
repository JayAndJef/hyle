# Extensions are libraries that are loaded while it runs, and memory that stays needs fixed
# addresses. Hyle has neither.
./configure $CONFIGURE --disable-nls --disable-mpfr --disable-extensions --disable-pma \
    --without-readline
make -j"$JOBS" -C support
make -j"$JOBS" gawk
install -D gawk "$OUT/usr/bin/gawk"
ln -s gawk "$OUT/usr/bin/awk"
