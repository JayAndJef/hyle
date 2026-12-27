./configure $CONFIGURE --disable-nls --disable-perl-regexp
# Without its tests, which are for the computer that builds it.
make -j"$JOBS" -C lib
make -j"$JOBS" -C src
make -C src install-exec DESTDIR="$OUT"
