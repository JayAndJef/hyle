# The C library. Its own `configure` finds out which files must not check the stack, because the
# program is not ready for it yet. So nothing here may be written by hand.
CFLAGS="-O2 -fno-pie -fcf-protection=none -ffunction-sections -fdata-sections" ./configure \
    --prefix= --disable-shared --target=x86_64 CC=gcc AR=ar RANLIB=ranlib CROSS_COMPILE=
make -j"$JOBS"
make install DESTDIR="$OUT"
