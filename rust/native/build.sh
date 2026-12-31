#!/bin/bash
# Builds the C libraries of the engine as static archives: FFmpeg with everything that reads films, Chromaprint, and what they need.
# FFmpeg gets no protocols: it reads what the engine hands it, and no file can make it open another one.
# Runs on Debian or Ubuntu and builds for Windows, or for Linux with TARGET=linux. The result goes to rust/native/out:
#
#   docker run --rm -v "$PWD/rust/native:/native" debian:trixie bash /native/build.sh
#
# WORK is the folder it builds in, OUT the one for the result, JOBS how much is done at a time. Every source is checked against its known
# sha256. OUT/licenses goes to everybody who gets the engine.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
target=${TARGET:-windows}
out=${OUT:-$here/out}
work=${WORK:-/tmp/skipmark-native}
prefix=$work/made
jobs=${JOBS:-$(nproc)}

sources='
d1406dea139dba8b99409d78222272fe25fe30cc5dad7e11c70874f45e4ed17f ffmpeg https://ffmpeg.org/releases/ffmpeg-7.1.6.tar.xz
a1aad8fa3b8b18b78d3755b3767faff9abb67242e01b478ec9a64e190f335e1c chromaprint https://github.com/acoustid/chromaprint/releases/download/v1.5.1/chromaprint-1.5.1.tar.gz
56c932549852cddcfafdab3820b0200c7742675be92179e59e6215b340e26467 fftw https://fftw.org/fftw-3.3.10.tar.gz
401813f1f89fa8fd4295805aa5284d9aed9bc7fc1fdbe554af4292f64cbabe21 dav1d https://downloads.videolan.org/pub/videolan/dav1d/1.5.1/dav1d-1.5.1.tar.xz
343e789069fc7afbcdfe44dbba7dbbf45afa98a15150e079a38e60e44578865d jpeg https://github.com/libjpeg-turbo/libjpeg-turbo/releases/download/3.0.3/libjpeg-turbo-3.0.3.tar.gz
9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23 zlib https://github.com/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz
'

# What the engine needs to call ONNX Runtime, which it loads when it runs.
onnx=https://raw.githubusercontent.com/microsoft/onnxruntime/v1.24.4/include/onnxruntime/core
headers="
9ed0d7054a4e74249467365b25b415d36f51a44a6349e2a994a1812e4723d1e2 $onnx/session/onnxruntime_c_api.h
e94ac3490697bdb107844fa9d403952ee7136134132a057eae5c1207b57ce352 $onnx/session/onnxruntime_ep_c_api.h
893ddb645545bddad8c3f24bb768e97651c9ce45ec22076b435439889e4228c8 $onnx/providers/dml/dml_provider_factory.h
"

case $target in
windows)
  host=x86_64-w64-mingw32
  tool=$host-
  cc=$host-gcc-posix cxx=$host-g++-posix
  packages='gcc-mingw-w64-x86-64-posix g++-mingw-w64-x86-64-posix'
  # The processor is faster than any card for all but HEVC.
  own='--enable-cross-compile --cross-prefix=x86_64-w64-mingw32- --target-os=mingw32 --enable-w32threads --enable-d3d11va --enable-hwaccel=hevc_d3d11va,hevc_d3d11va2'
  parts='HEVC_D3D11VA_HWACCEL HEVC_D3D11VA2_HWACCEL'
  runtime=/usr/share/doc/mingw-w64-x86-64-dev/copyright
  ;;
linux)
  host=x86_64-linux-gnu
  tool=
  cc=gcc cxx=g++
  packages='gcc g++'
  own='--enable-pthreads --enable-pic'
  parts=
  runtime=
  ;;
*)
  echo "TARGET is windows or linux, not $target" >&2
  exit 2
  ;;
esac

say() { printf '== %s\n' "$*"; }

# Runs a command and shows what it said only when it fails.
quiet() {
  "$@" >"$work/log" 2>&1 || {
    tail -n 60 "$work/log" >&2
    say "failed: $*" >&2
    exit 1
  }
}

if [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null; then
  say packages
  mkdir -p "$work"
  quiet apt-get update
  # shellcheck disable=SC2086
  quiet env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $packages gcc libc6-dev nasm cmake ninja-build meson make pkg-config \
    patch xz-utils bzip2 curl ca-certificates
fi

# Downloads a file unless it is there already, and checks that it is the one we know.
fetch() {
  echo "$1  $2" | sha256sum -c --status 2>/dev/null && return
  say "download ${3##*/}"
  curl -fsSL --retry 3 -o "$2" "$3"
  echo "$1  $2" | sha256sum -c --status || {
    echo "$3 is not the file it was" >&2
    exit 1
  }
}

rm -rf "$prefix"
mkdir -p "$prefix/include/onnxruntime" "$prefix/lib" "$work/src"
while read -r sum url; do
  [ -z "$sum" ] || fetch "$sum" "$prefix/include/onnxruntime/${url##*/}" "$url"
done <<<"$headers"
while read -r sum name url; do
  [ -n "$sum" ] || continue
  archive=$work/src/$name-${url##*/}
  fetch "$sum" "$archive" "$url"
  rm -rf "${work:?}/$name"
  mkdir "$work/$name"
  tar xf "$archive" -C "$work/$name" --strip-components=1
done <<<"$sources"

export PKG_CONFIG_LIBDIR=$prefix/lib/pkgconfig
cat >"$work/tools.cmake" <<X
$([ "$target" = linux ] || echo 'set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR AMD64)')
set(CMAKE_C_COMPILER $cc)
set(CMAKE_CXX_COMPILER $cxx)
$([ "$target" = linux ] || echo "set(CMAKE_RC_COMPILER ${tool}windres)")
set(CMAKE_FIND_ROOT_PATH $prefix)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE BOTH)
X
cat >"$work/tools.meson" <<X
[binaries]
c = '$cc'
ar = '${tool}ar'
strip = '${tool}strip'
$([ "$target" = linux ] || echo "windres = '${tool}windres'")
[host_machine]
system = '$target'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
X
made() { cmake -G Ninja -DCMAKE_TOOLCHAIN_FILE="$work/tools.cmake" -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_POSITION_INDEPENDENT_CODE=ON -B made "$@"; }

say zlib
cd "$work/zlib"
quiet env CHOST=$host CC=$cc AR=${tool}ar RANLIB=${tool}ranlib ./configure --static --prefix="$prefix"
quiet make -j"$jobs"
quiet make install

say dav1d
cd "$work/dav1d"
quiet meson setup made --cross-file "$work/tools.meson" --prefix="$prefix" --libdir=lib --default-library=static --buildtype=release -Denable_tools=false -Denable_tests=false
quiet ninja -C made install

say libjpeg-turbo
cd "$work/jpeg"
quiet made -DENABLE_SHARED=0 -DWITH_TURBOJPEG=0
quiet ninja -C made jpeg-static
cp made/libjpeg.a "$prefix/lib/"
cp jpeglib.h jmorecfg.h jerror.h made/jconfig.h "$prefix/include/"

say fftw
cd "$work/fftw"
quiet ./configure --host=$host --prefix="$prefix" --enable-static --disable-shared --enable-float --enable-sse2 --enable-avx --enable-avx2 --disable-fortran --disable-doc \
  --with-pic $([ "$target" = linux ] || echo --with-our-malloc) CC=$cc
quiet make -j"$jobs"
quiet make install

say chromaprint
cd "$work/chromaprint"
quiet made -DBUILD_SHARED_LIBS=OFF -DBUILD_TOOLS=OFF -DBUILD_TESTS=OFF -DFFT_LIB=fftw3f -DFFTW3_DIR="$prefix" -DCMAKE_POLICY_VERSION_MINIMUM=3.5
quiet ninja -C made chromaprint
cp "$(find made -name 'libchromaprint*.a')" "$prefix/lib/libchromaprint.a"
cp src/chromaprint.h "$prefix/include/"

say ffmpeg
quiet patch -p1 -d "$work/ffmpeg" <"$here/ffmpeg.patch"
mkdir -p "$work/ffmpeg/made"
cd "$work/ffmpeg/made"
# The later options win: what we want comes after what switches everything off.
# shellcheck disable=SC2086
quiet ../configure --prefix="$prefix" --cc=$cc --arch=x86_64 \
  --pkg-config=pkg-config --pkg-config-flags=--static --extra-cflags="-I$prefix/include" --extra-ldflags="-L$prefix/lib" \
  --disable-autodetect --disable-everything --disable-programs --disable-doc --disable-debug --disable-network --disable-avdevice --disable-postproc \
  --enable-static --disable-shared --enable-zlib --enable-libdav1d \
  --enable-filter=buffer,buffersink,abuffer,abuffersink,null,anull,trim,atrim,fps,scale,pad,format,aformat,aresample,transpose,hflip,vflip,rotate,crop,split \
  --enable-demuxers --enable-decoders --enable-parsers --enable-bsf=extract_extradata --enable-encoder=mjpeg $own
# FFmpeg only warns when it leaves something out, and the engine would go on without it: slower, or blind for some films.
for want in $parts H264_DECODER HEVC_DECODER LIBDAV1D_DECODER VP9_DECODER MPEG2VIDEO_DECODER VC1_DECODER AAC_DECODER AC3_DECODER EAC3_DECODER DCA_DECODER \
  TRUEHD_DECODER FLAC_DECODER OPUS_DECODER MATROSKA_DEMUXER MOV_DEMUXER MPEGTS_DEMUXER AVI_DEMUXER ASF_DEMUXER MJPEG_ENCODER EXTRACT_EXTRADATA_BSF \
  SCALE_FILTER PAD_FILTER FPS_FILTER TRIM_FILTER ATRIM_FILTER ARESAMPLE_FILTER TRANSPOSE_FILTER; do
  grep -q "^#define CONFIG_$want 1\$" config_components.h || {
    say "FFmpeg was made without $want" >&2
    exit 1
  }
done
quiet make -j"$jobs"
quiet make install

mkdir -p "$out"
rm -rf "$out/lib" "$out/include" "$out/licenses"
cp -r "$prefix/lib" "$prefix/include" "$out/"
mkdir "$out/licenses"
license() { (cd "$work/$1" && shift && cat "$@") >"$out/licenses/$1.txt"; }
license ffmpeg LICENSE.md COPYING.LGPLv2.1
license chromaprint LICENSE.md
license fftw COPYRIGHT COPYING
license dav1d COPYING
license jpeg LICENSE.md README.ijg
license zlib LICENSE
[ -z "$runtime" ] || cp "$runtime" "$out/licenses/mingw-w64.txt"
cp "$here/ffmpeg.patch" "$out/licenses/"
{
  echo "The engine contains these libraries. This is their source, with its sha256. rust/native/build.sh in the same version of SkipMark"
  echo "(https://github.com/3bdALR7mann/skipmark) builds them."
  echo "FFmpeg is not quite the one from there: ffmpeg.patch says what is different."
  echo "$sources"
} >"$out/licenses/sources.txt"
rm -rf "$out/lib/cmake" "$out/lib/pkgconfig" "$out/lib/"*.la
say "done: $out"
ls -l "$out/lib" "$out/licenses"
