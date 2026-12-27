# `configure` cannot run programs for Hyle here, so it is told what it would find out.
bash_cv_getcwd_malloc=yes bash_cv_func_sigsetjmp=present bash_cv_printf_a_format=yes \
    bash_cv_job_control_missing=present bash_cv_func_snprintf=yes bash_cv_func_vsnprintf=yes \
    bash_cv_getenv_redef=no ac_cv_func_working_mktime=yes ac_cv_func_strcoll_works=yes \
    bash_cv_unusable_rtsigs=no bash_cv_wexitstatus_offset=8 CFLAGS="-O2 -fcommon" \
    ./configure $CONFIGURE --disable-nls --without-bash-malloc
make -j"$JOBS" bash
install -D bash "$OUT/usr/bin/bash"
mkdir "$OUT/bin"
ln -s /usr/bin/bash "$OUT/bin/bash"
ln -s /usr/bin/bash "$OUT/bin/sh"
