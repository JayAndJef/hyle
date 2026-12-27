./configure $CONFIGURE --disable-nls --without-selinux
# Without `locate`, which needs a list that a program makes every night.
for folder in gl lib find xargs; do
    make -j"$JOBS" -C "$folder"
done
install -D find/find "$OUT/usr/bin/find"
install -D xargs/xargs "$OUT/usr/bin/xargs"
