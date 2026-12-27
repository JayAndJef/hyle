./configure $CONFIGURE --disable-nls --disable-acl --disable-i18n --without-selinux
# Without its tests, which are for the computer that builds it.
make -j"$JOBS" sed/sed
install -D sed/sed "$OUT/usr/bin/sed"
