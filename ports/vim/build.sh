# `configure` cannot run programs for Hyle here, so it is told what it would find out.
cd src
vim_cv_toupper_broken=no vim_cv_terminfo=yes vim_cv_tgetent=zero vim_cv_getcwd_broken=no \
    vim_cv_stat_ignores_slash=no vim_cv_memmove_handles_overlap=yes \
    vim_cv_timer_create=no vim_cv_timer_create_with_lrt=no \
    ./configure $CONFIGURE --with-features=normal --with-tlib=ncursesw --with-compiledby=Hyle \
    --without-x --without-wayland --without-local-dir --enable-gui=no --disable-nls \
    --disable-netbeans --disable-channel --disable-gpm --disable-sysmouse --disable-selinux \
    --disable-smack --disable-xattr --disable-acl --disable-xsmp --disable-canberra \
    --disable-libsodium --disable-rightleft --disable-arabic \
    --disable-darwin \
    CPPFLAGS=-I/needs/ncurses/include LDFLAGS=-L/needs/ncurses/lib
make -j"$JOBS" vim
install -D vim "$OUT/usr/bin/vim"
for name in vi view ex vimdiff; do
    ln -s vim "$OUT/usr/bin/$name"
done

# All its files together have 51 MiB, and files in `/usr` stay in RAM. So these are only what it
# needs itself, and the languages that people write in Hyle. The help is missing.
cd ../runtime
to=$OUT/usr/share/vim/vim92
mkdir -p "$to"
cp defaults.vim filetype.vim ftoff.vim ftplugin.vim ftplugof.vim indent.vim indoff.vim \
    scripts.vim "$to"
for name in plugin/matchparen autoload/ccomplete colors/default colors/lists/default syntax/syntax syntax/synload \
    syntax/syncolor syntax/nosyntax; do
    install -D --mode=644 "$name.vim" "$to/$name.vim"
done
mkdir -p "$to/autoload"
cp -r autoload/dist "$to/autoload"
for language in awk c conf config cpp diff gitcommit json make markdown rust sh toml vim; do
    for part in syntax ftplugin indent; do
        [ ! -f "$part/$language.vim" ] ||
            install -D --mode=644 "$part/$language.vim" "$to/$part/$language.vim"
    done
done
