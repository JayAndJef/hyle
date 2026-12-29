#!/usr/bin/env bash
# Builds QEMU for the browser: WebAssembly that runs a computer inside a web page.
#
# Usage: web/qemu/build.sh FOLDER
# The result is FOLDER/out. `cargo xtask web` starts this when it is needed.
#
# It needs git, curl, a C compiler, python3 with venv, ninja, autoconf, automake,
# libtool, pkg-config, and the tools of glib (glib-mkenums and others).
# About 2 GB of room, and the network for the first run.
#
# qemu-wasm is a version of QEMU by Kohei Tokunaga that translates the code of the
# virtual computer to WebAssembly while it runs. The official QEMU can only interpret
# that code in a browser, which is far slower.
set -euo pipefail

QEMU_COMMIT=0ef7b4e2814b231705d8371dd7997f5b72e70baf
EMSDK_COMMIT=8a318c8b9a41a21936328f0fdff3498d46b7b518
EMSCRIPTEN=3.1.50 # The version that qemu-wasm asks for.
LIBFFI_COMMIT=adbcf2b247696dde2667ab552cb93e0c79455c84
SEABIOS_COMMIT=a6ed6b701f0a57db0569ab98b0661c12a6ec3ff8 # That of the BIOS in qemu-wasm.

here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
work=$(cd "$1" && pwd)
target=$work/target
cd "$work"

# Checks out one commit, without the history.
fetch_commit() { # folder, address, commit
    [ "$(git -C "$1" rev-parse HEAD 2>/dev/null)" = "$3" ] && [ -e "$1/.git" ] && return
    rm -rf "$1"
    git init -q "$1"
    git -C "$1" fetch -q --depth=1 "$2" "$3"
    git -C "$1" -c advice.detachedHead=false checkout -q FETCH_HEAD
}

fetch_file() { # address, SHA-256
    local file=downloads/${1##*/}
    mkdir -p downloads
    [ -e "$file" ] || curl -fsSL --retry 3 -o "$file.part" "$1"
    [ -e "$file" ] || mv "$file.part" "$file"
    echo "$2  $file" | sha256sum --check --quiet
}

# The compiler.
fetch_commit emsdk https://github.com/emscripten-core/emsdk $EMSDK_COMMIT
./emsdk/emsdk install $EMSCRIPTEN
./emsdk/emsdk activate $EMSCRIPTEN
export EMSDK_QUIET=1
# shellcheck source=/dev/null
source ./emsdk/emsdk_env.sh

# The sources.
fetch_file https://zlib.net/fossils/zlib-1.3.1.tar.gz \
    9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23
fetch_file https://download.gnome.org/sources/glib/2.75/glib-2.75.0.tar.xz \
    6dde8e55cc4a2c83d96797120b08bcffb5f645b2e212164ae22d63c40e0e6360
fetch_file https://www.cairographics.org/releases/pixman-0.42.2.tar.gz \
    ea1480efada2fd948bc75366f7c349e1c96d3297d09a3fe62626e38e234a625e
fetch_commit libffi https://github.com/libffi/libffi $LIBFFI_COMMIT
fetch_commit seabios https://gitlab.com/qemu-project/seabios.git $SEABIOS_COMMIT
fetch_commit qemu https://github.com/ktock/qemu-wasm $QEMU_COMMIT
git -C qemu checkout -q --force .
git -C qemu clean -qfd
for change in x2apic screen; do
    git -C qemu apply "$here/$change.patch"
done

# The libraries.
export CPATH=$target/include
export PKG_CONFIG_LIBDIR=$target/lib/pkgconfig PKG_CONFIG_PATH=$target/lib/pkgconfig
export EM_PKG_CONFIG_PATH=$PKG_CONFIG_PATH
export CFLAGS="-O2 -matomics -mbulk-memory -DNDEBUG -pthread -sWASM_BIGINT -DWASM_BIGINT -sMALLOC=mimalloc -sASYNCIFY=1"
export CXXFLAGS=$CFLAGS LDFLAGS="-L$target/lib -O2"
jobs=$(nproc)
rm -rf "$target" build
mkdir -p "$target/lib/pkgconfig" "$target/include" build

(
    cd build
    tar xf ../downloads/zlib-1.3.1.tar.gz
    cd zlib-1.3.1
    emconfigure ./configure --prefix="$target" --static
    emmake make -j"$jobs" libz.a
    cp libz.a "$target/lib"
    cp zlib.h zconf.h "$target/include"
    cp zlib.pc "$target/lib/pkgconfig"
)
(
    cp -r libffi build/libffi
    cd build/libffi
    autoreconf -fi
    LDFLAGS="$LDFLAGS -sEXPORTED_RUNTIME_METHODS=getTempRet0,setTempRet0" \
        emconfigure ./configure --host=wasm32-unknown-linux --prefix="$target" --enable-static \
        --disable-shared --disable-dependency-tracking --disable-builddir \
        --disable-multi-os-directory --disable-raw-api --disable-structs --disable-docs
    emmake make -j"$jobs" install SUBDIRS=include
)
(
    cd build
    tar xf ../downloads/pixman-0.42.2.tar.gz
    cd pixman-0.42.2
    emconfigure ./configure --prefix="$target" --enable-static --disable-shared \
        --disable-gtk --disable-libpng
    emmake make -j"$jobs" -C pixman install
    emmake make install-pkgconfigDATA
)
(
    # glib asks for this function, but nobody looks up names here.
    cat > build/no-names.c <<'C'
#include <netdb.h>
int res_query(const char *name, int class, int type, unsigned char *answer, int size)
{
    h_errno = HOST_NOT_FOUND;
    return -1;
}
C
    emcc $CFLAGS -c build/no-names.c -o build/no-names.o
    emar rcs "$target/lib/libresolv.a" build/no-names.o

    # Emscripten warns about settings that only the linker uses, and the checks of Meson
    # take each warning for a failure.
    cat > build/compile <<'C'
#!/usr/bin/env bash
compiler=$1
shift
exec "$compiler" "${@//-Werror=unused-command-line-argument/-Wno-error=unused-command-line-argument}"
C
    chmod +x build/compile
    cat > build/cross.meson <<C
[host_machine]
system = 'emscripten'
cpu_family = 'wasm32'
cpu = 'wasm32'
endian = 'little'
[binaries]
c = ['$work/build/compile', 'emcc']
cpp = ['$work/build/compile', 'em++']
ar = 'emar'
ranlib = 'emranlib'
pkgconfig = ['pkg-config', '--static']
C
    cd build
    tar xf ../downloads/glib-2.75.0.tar.xz
    cd glib-2.75.0
    # The Meson that comes with QEMU, so that there is only one.
    PYTHONPATH=$(echo "$work"/qemu/python/wheels/meson-*.whl)
    export PYTHONPATH CFLAGS="$CFLAGS -Wno-error=incompatible-function-pointer-types" CXXFLAGS=$CFLAGS
    python3 -m mesonbuild.mesonmain setup _build --prefix="$target" --libdir=lib \
        --cross-file=../cross.meson --default-library=static --buildtype=release \
        --force-fallback-for=pcre2,gvdb -Dselinux=disabled -Dxattr=false -Dlibmount=disabled \
        -Dnls=disabled -Dtests=false -Dglib_assert=false -Dglib_checks=false
    # Emscripten has these functions, but they do nothing.
    sed -i -E '/#define HAVE_(CLOSE_RANGE|EPOLL_CREATE|KQUEUE|POSIX_SPAWN|FALLOCATE) 1/d' _build/config.h
    ninja -C _build
    python3 -m mesonbuild.mesonmain install -C _build --no-rebuild --quiet
)

# QEMU. The size of the memory cannot change while it runs. It holds the RAM of the
# virtual computer (up to 1 GiB), the translated code (up to 512 MiB) and QEMU's own data.
unset CFLAGS CXXFLAGS LDFLAGS
flags="-O3 -Wno-error=unused-command-line-argument -matomics -mbulk-memory -DNDEBUG \
-DG_DISABLE_ASSERT -D_GNU_SOURCE -pthread -sASYNCIFY=1 -sASYNCIFY_IMPORTS=ffi_call_js \
-sPROXY_TO_PTHREAD=1 -sFORCE_FILESYSTEM -sALLOW_TABLE_GROWTH -sTOTAL_MEMORY=2GB \
-sWASM_BIGINT -sMALLOC=mimalloc -sEXPORT_ES6=1 -sENVIRONMENT=web,worker"
mkdir -p build/qemu
(
    cd build/qemu
    # Meson puts longer commands into a file. This one names files itself, and Emscripten
    # cannot read them from within another one. Linux allows 128 KiB, and it has about 65.
    export MESON_RSP_THRESHOLD=130000
    emconfigure ../../qemu/configure --static --target-list=x86_64-softmmu --cpu=wasm32 \
        --cross-prefix= --without-default-features --enable-system --enable-pixman \
        --with-coroutine=fiber --extra-cflags="$flags" --extra-cxxflags="$flags" \
        --extra-ldflags="-sEXPORTED_RUNTIME_METHODS=getTempRet0,setTempRet0,addFunction,removeFunction,FS,ccall"
    emmake ninja -j"$jobs" qemu-system-x86_64
)

rm -rf out
mkdir out
cp build/qemu/qemu-system-x86_64 out/qemu.js
cp build/qemu/qemu-system-x86_64.wasm build/qemu/qemu-system-x86_64.worker.js out
cp qemu/pc-bios/{bios-256k.bin,vgabios-stdvga.bin,kvmvapic.bin} out

# Everything that went into it, as the GPL and the LGPL ask for. Left out are only parts of
# QEMU that this does not use: firmware for other computers, and tests.
mkdir build/source
cp -r "$here" build/source/changes
rm -rf build/glib-2.75.0/_build
tar cJf out/source.tar.xz --exclude=.git --exclude='qemu/pc-bios/*.fd.bz2' \
    --exclude='qemu/pc-bios/*.img' --exclude='qemu/pc-bios/*.bin' --exclude='qemu/pc-bios/*.rom' \
    --exclude='qemu/pc-bios/*.elf' --exclude=qemu/tests/data --exclude=qemu/tests/tcg \
    downloads libffi seabios qemu -C build source glib-2.75.0/subprojects
ls -l out
