# The library does what POSIX says about links, and `configure` cannot try it here.
gl_cv_func_fchmodat_works=yes \
    ./configure $CONFIGURE --disable-nls --disable-acl --without-selinux --without-xattrs
make -j"$JOBS"
install -D src/tar "$OUT/usr/bin/tar"
