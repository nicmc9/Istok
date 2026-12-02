#!/usr/bin/env bash
# Проверка кода под Windows с Mac или Linux, без Windows и без MSVC: cargo clippy для
# x86_64-pc-windows-msvc. Ловит ошибки компиляции и предупреждения в ветках `cfg(windows)`.
# Собрать и запустить .exe так нельзя — это делают CI (задание Windows) и машина с Windows.
#   ./platforms/windows/check.sh                 — clippy всего workspace
#   ./platforms/windows/check.sh -p engine_render — свои аргументы для cargo clippy
#
# Часть зависимостей собирает C-код (ring для TLS, alloca у criterion). Для `check` объектные
# файлы не линкуются, поэтому хватает заглушек вместо заголовков CRT и архиватора lib.exe —
# они создаются в target/windows-check. Профилирование (Tracy, C++) так не проверить.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET=x86_64-pc-windows-msvc
STUB="$ROOT/target/windows-check"

rustup target add "$TARGET" > /dev/null

mkdir -p "$STUB/include"
cat > "$STUB/include/assert.h" <<'EOF'
#pragma once
#define assert(x) ((void)0)
EOF
cat > "$STUB/include/string.h" <<'EOF'
#pragma once
#include <stddef.h>
void *memcpy(void *, const void *, size_t);
void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t);
int memcmp(const void *, const void *, size_t);
size_t strlen(const char *);
EOF
cat > "$STUB/include/stdlib.h" <<'EOF'
#pragma once
#include <stddef.h>
void abort(void);
void *malloc(size_t);
void free(void *);
EOF
cat > "$STUB/include/malloc.h" <<'EOF'
#pragma once
#include <stddef.h>
#define alloca __builtin_alloca
#define _alloca __builtin_alloca
EOF
# Аргументы lib.exe (-out:файл -nologo объекты...) → ar
cat > "$STUB/lib-ar" <<'EOF'
#!/bin/sh
out=""; files=""
for a in "$@"; do
  case "$a" in -out:*) out="${a#-out:}" ;; -nologo) ;; *) files="$files $a" ;; esac
done
exec ar crs "$out" $files
EOF
chmod +x "$STUB/lib-ar"

export CFLAGS_x86_64_pc_windows_msvc="-isystem $STUB/include"
export AR_x86_64_pc_windows_msvc="$STUB/lib-ar"

cd "$ROOT"
if [[ $# -eq 0 ]]; then
  set -- --workspace --all-targets
fi
cargo clippy --target "$TARGET" "$@" -- -D warnings
