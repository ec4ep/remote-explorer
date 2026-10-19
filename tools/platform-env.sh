#!/usr/bin/env bash
# Source this file for local pinned tools. No shell startup or system files change.
cpfs_repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || return 1
export ANDROID_HOME="$cpfs_repo/tools/.platforms/sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
# The JDK of the Android build (Gradle, AGP): the system one may be a runtime without javac.
if [ -x "$cpfs_repo/tools/.platforms/jdk-21/bin/javac" ]; then
  export JAVA_HOME="$cpfs_repo/tools/.platforms/jdk-21"
fi
export PATH="$cpfs_repo/tools/.platforms/llvm-mingw/bin:$ANDROID_HOME/platform-tools:$HOME/.cargo/bin:$PATH"
export CC_x86_64_pc_windows_gnu="$cpfs_repo/tools/.platforms/llvm-mingw/bin/x86_64-w64-mingw32-clang"
export CXX_x86_64_pc_windows_gnu="$cpfs_repo/tools/.platforms/llvm-mingw/bin/x86_64-w64-mingw32-clang++"
export AR_x86_64_pc_windows_gnu="$cpfs_repo/tools/.platforms/llvm-mingw/bin/llvm-ar"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$CC_x86_64_pc_windows_gnu"
# llvm-mingw ships libunwind and compiler-rt, not the libgcc_eh/libgcc that the windows-gnu
# target links: a local shim maps them (needed to link, not to check).
cpfs_shim="$cpfs_repo/tools/.platforms/mingw-shim"
if { [ ! -e "$cpfs_shim/libgcc.a" ] || [ ! -e "$cpfs_shim/libgcc_eh.a" ]; } && [ -d "$cpfs_repo/tools/.platforms/llvm-mingw" ]; then
  mkdir -p "$cpfs_shim" &&
    ln -sf ../llvm-mingw/x86_64-w64-mingw32/lib/libunwind.a "$cpfs_shim/libgcc_eh.a" &&
    "$cpfs_repo/tools/.platforms/llvm-mingw/bin/llvm-ar" rcs "$cpfs_shim/libgcc.a"
fi
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-L native=$cpfs_shim"
