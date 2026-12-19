#!/usr/bin/env bash
prefix=$HOME/gtk
export PATH="$prefix/bin:$PATH" PKG_CONFIG_PATH="$prefix/lib/pkgconfig:$prefix/share/pkgconfig"
export LIBRARY_PATH="$prefix/lib" LD_LIBRARY_PATH="$prefix/lib" LDFLAGS="-L$prefix/lib -Wl,-rpath-link,$prefix/lib"
