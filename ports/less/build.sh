./configure $CONFIGURE --with-regex=posix --with-editor=nano \
    CPPFLAGS=-I/needs/ncurses/include LDFLAGS=-L/needs/ncurses/lib
make -j"$JOBS" less
install -D less "$OUT/usr/bin/less"
ln -s less "$OUT/usr/bin/more"
