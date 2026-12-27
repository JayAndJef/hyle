# One file for all, with a link for each command, because files in `/usr` stay in RAM.
#
# Left out is what Hyle cannot have: users who are logged in, other owners and rights, programs that
# outlive their parent, named pipes, and libraries that are loaded at the start.
without=arch,chcon,chgrp,chown,chroot,df,hostid,hostname,kill,logname,mkfifo,mknod,nohup,pinky
without=$without,runcon,stdbuf,uptime,users,who
# What `configure` cannot try here: the library does what POSIX says about links, and there are no
# timers from `timer_create`, so that `timeout` takes `setitimer`.
gl_cv_func_fchmodat_works=yes ac_cv_func_timer_settime=no \
    ./configure $CONFIGURE --disable-nls --disable-acl --disable-xattr --disable-libcap \
    --without-selinux --without-libgmp --enable-single-binary=symlinks \
    --enable-no-install-program=$without
# The headers that it writes itself come first. Only `make all` would do that by itself.
printf 'include Makefile\nheaders: $(BUILT_SOURCES)\n' > headers.mk
make -j"$JOBS" -f headers.mk headers
make -j"$JOBS" src/coreutils
make install-exec DESTDIR="$OUT"
