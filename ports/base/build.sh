# What programs look for in `/etc` on other systems.
install -D --mode=644 /port/passwd "$OUT/usr/etc/passwd"
install -D --mode=644 /port/group "$OUT/usr/etc/group"
