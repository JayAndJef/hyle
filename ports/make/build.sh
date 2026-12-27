# Its copy of `fnmatch` is older than C23. For `-j`, it would like a named pipe, which Hyle does
# not have, so it takes an ordinary one.
./configure $CONFIGURE --disable-nls --disable-load --without-guile \
    CFLAGS="-O2 -std=gnu17" CPPFLAGS=-DJOBSERVER_USE_FIFO=0
make -j"$JOBS"
install -D make "$OUT/usr/bin/make"
