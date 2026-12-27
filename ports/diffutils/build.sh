# `configure` cannot run programs for Hyle here, so it is told what it would find out.
gl_cv_func_strcasecmp_works=yes ./configure $CONFIGURE --disable-nls
# Without its tests, which are for the computer that builds it.
make -j"$JOBS" -C lib
make -j"$JOBS" -C src
make -C src install-exec DESTDIR="$OUT"
