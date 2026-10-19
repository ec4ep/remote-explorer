#!/usr/bin/env bash
# The Android app (D57): the agent's library for arm64-v8a, then a release APK signed with the
# local release key, made once in tools/.platforms (never committed; keep a copy of it: an
# update must be signed with the same key, and reinstalling loses the phone's device key).
# Output: target/android-app/cpfs.apk and its SHA-256.
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/platform-env.sh

cargo ndk -t arm64-v8a -o android/app/src/main/jniLibs build -p cpfs-core-ffi --release

keys=tools/.platforms/android-release.properties
if [ ! -f "$keys" ]; then
  password=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
  ( umask 077
    "$JAVA_HOME/bin/keytool" -genkeypair -keystore tools/.platforms/android-release.jks \
      -storetype PKCS12 -alias cpfs -keyalg EC -groupname secp256r1 -validity 10000 \
      -dname "CN=cpfs personal" -storepass "$password" -keypass "$password" >/dev/null
    printf 'storeFile=../tools/.platforms/android-release.jks\nstorePassword=%s\nkeyAlias=cpfs\nkeyPassword=%s\n' \
      "$password" "$password" > "$keys" )
fi

(cd android && ./gradlew --no-daemon -q assembleRelease)
mkdir -p target/android-app
cp android/app/build/outputs/apk/release/app-release.apk target/android-app/cpfs.apk
sha256sum target/android-app/cpfs.apk
