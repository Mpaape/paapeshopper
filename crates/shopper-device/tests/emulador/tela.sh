#!/usr/bin/env bash
# What a clean Android had in front when a test failed: in words to the log, and
# the picture, the tree and the log of the Android to target/conferir.
set -u
cd "$(dirname "$0")/../../../.."
export ANDROID_SERIAL="${ANDROID_SERIAL:-emulator-5554}"
folder=target/conferir/falha
mkdir -p "$folder"
ask() { timeout 30 adb "$@" 2>&1; }

echo "---- on the screen, $(date -u +%T)"
ask exec-out screencap -p >"$folder/tela.png"
ask shell dumpsys window | grep -E 'mCurrentFocus|mFocusedApp|isKeyguardShowing=' || echo "nothing in front"
ask shell dumpsys activity activities | grep -E 'ResumedActivity'
ask shell dumpsys connectivity | grep 'Active default network:' || echo "no word about a network"
echo "this computer from there: $(ask shell 'echo | nc -w 3 10.0.2.2 8099 >/dev/null && echo answers || echo no answer')"
ask exec-out 'uiautomator dump /dev/tty' >"$folder/tela.xml"
if grep -q '<hierarchy' "$folder/tela.xml"; then
  grep -oE '(text|content-desc)="[^"]+"' "$folder/tela.xml" | cut -c1-300 | head -60
else
  echo "no tree: $(head -c 300 "$folder/tela.xml")"
fi
ask logcat -d >"$folder/logcat.txt"
grep -aE 'START u0|ANR in|FATAL EXCEPTION|Force stopping|Switching to new default network|chromium' "$folder/logcat.txt" |
  cut -c1-260 | tail -40
echo "---- the rest is in $folder"
