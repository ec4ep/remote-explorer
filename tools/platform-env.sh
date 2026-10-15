#!/usr/bin/env bash
# Source this file for local pinned tools. No shell startup or system files change.
cpfs_repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd) || return 1
export ANDROID_HOME="$cpfs_repo/tools/.platforms/sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
export PATH="$cpfs_repo/tools/.platforms/llvm-mingw/bin:$ANDROID_HOME/platform-tools:$HOME/.cargo/bin:$PATH"
export CC_x86_64_pc_windows_gnu="$cpfs_repo/tools/.platforms/llvm-mingw/bin/x86_64-w64-mingw32-clang"
export CXX_x86_64_pc_windows_gnu="$cpfs_repo/tools/.platforms/llvm-mingw/bin/x86_64-w64-mingw32-clang++"
export AR_x86_64_pc_windows_gnu="$cpfs_repo/tools/.platforms/llvm-mingw/bin/llvm-ar"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$CC_x86_64_pc_windows_gnu"
