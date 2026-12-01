#!/usr/bin/env bash
# Сборка Android через Gradle (Б-14): Rust собирает cargo-ndk из задачи Gradle.
#   ./platforms/android/build.sh            — debug APK
#   ./platforms/android/build.sh --release  — release APK и AAB (подпись — переменные ISTOK_KEYSTORE…)
#   ./platforms/android/build.sh --run      — собрать, установить и запустить на устройстве/эмуляторе
# Требуется: Android SDK (platform 36), NDK, cargo-ndk, JDK 17+. Gradle скачивает wrapper.
set -euo pipefail

ANDROID_DIR="$(cd "$(dirname "$0")" && pwd)"
PACKAGE=com.istok.sandbox
VARIANT=debug
RUN=0

for arg in "$@"; do
  case "$arg" in
    --release) VARIANT=release ;;
    --run) RUN=1 ;;
    *) echo "Неизвестный аргумент: $arg" >&2; exit 1 ;;
  esac
done

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
# Последний установленный NDK, если не задан явно (его ищет cargo-ndk)
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/$(ls "$ANDROID_HOME/ndk" | sort -V | tail -1)}"

cd "$ANDROID_DIR"
if [[ $VARIANT == release ]]; then
  ./gradlew --console=plain assembleRelease bundleRelease
  echo "Готово: $ANDROID_DIR/app/build/outputs/apk/release/ и bundle/release/"
else
  ./gradlew --console=plain assembleDebug
  echo "Готово: $ANDROID_DIR/app/build/outputs/apk/debug/app-debug.apk"
fi

if [[ $RUN -eq 1 ]]; then
  ADB="$ANDROID_HOME/platform-tools/adb"
  APK="$(ls "$ANDROID_DIR"/app/build/outputs/apk/$VARIANT/*.apk | head -1)"
  "$ADB" install -r "$APK"
  "$ADB" shell am start -n "$PACKAGE/.MainActivity"
  echo "Логи: $ADB logcat -s engine"
fi
