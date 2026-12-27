./configure $CONFIGURE
make -j"$JOBS"
make install-exec DESTDIR="$OUT"
