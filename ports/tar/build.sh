./configure $CONFIGURE --disable-nls --disable-acl --without-selinux --without-xattrs
make -j"$JOBS"
install -D src/tar "$OUT/usr/bin/tar"
