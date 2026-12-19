# shellcheck shell=bash
yadigar_runtime() {
  if [[ ! -v GSK_RENDERER && ! -v GDK_DISABLE ]]; then
    export GSK_RENDERER=cairo GDK_DISABLE="$2" YADIGAR_SOFTWARE_RENDERING=1
  fi
  if [[ $1 == glibc && ! -v MALLOC_ARENA_MAX && ! -v MALLOC_MMAP_THRESHOLD_ && ${GLIBC_TUNABLES-} != *glibc.malloc.* ]]; then
    export MALLOC_ARENA_MAX=2 MALLOC_MMAP_THRESHOLD_=2097152 YADIGAR_MALLOC_DEFAULTS=1
  fi
}
