#!/usr/bin/env bash
# The way of an owner, on a clean Android: what the page says is done as it is
# written there, with the programs a person installs.
set -euo pipefail
cd "$(dirname "$0")/../../../.."
bin="$PWD/target/debug"
export PATH="$bin:$PATH"
folder=$(mktemp -d)
export PAAPESHOPPER_APARELHOS="$folder/aparelhos.json"
loja=http://127.0.0.1:8787

over() {
  [ "$1" = 0 ] || bash crates/shopper-device/tests/emulador/tela.sh || true
  kill $(jobs -p) 2>/dev/null || true
}
trap 'over $?' EXIT
db="$folder/shopper.db"
token=$(paapeshopperd --db "$db" token create --person ana --label teste --scopes all | sed -n 's/^token: *//p')
paapeshopperd --db "$db" serve --sources sources --web-base-url "$loja" >"$folder/loja.log" 2>&1 &

page() { curl -sf -b "shopper_session=$token" "$loja/sources"; }
until page >/dev/null; do sleep 1; done
# Waits until the page says something; what it says instead goes to the log.
says() {
  for _ in $(seq "${2:-30}"); do
    now=$(page || true)
    if grep -qF "$1" <<<"$now"; then echo "page: $1"; return; fi
    sleep 2
  done
  echo "the page never said: $1"
  page | grep -o '<section[^>]*id="aparelhos".*' | sed 's/<\/section>.*//; s/<[^>]*>/ /g'
  cat "$folder"/*.log
  exit 1
}
# A picture of the part about devices, wide and as on a telephone, for a person.
photo() {
  mkdir -p target/conferir
  page | sed "s#<head>#<head><base href=\"$loja/\">#" >"$folder/$1.html"
  for wide in 1280 500; do
    google-chrome --headless --no-sandbox --disable-gpu --hide-scrollbars --window-size="$wide,1500" \
      --screenshot="target/conferir/$1-$wide.png" "file://$folder/$1.html" 2>/dev/null || true
  done
}
command_of_page() {
  csrf=$(page | sed -n 's/.*name="_csrf" value="\([^"]*\)".*/\1/p' | sed -n 1p)
  curl -sf -b "shopper_session=$token" --data-urlencode "_csrf=$csrf" -d action=code "$loja/ui/devices"
  page | sed -n 's/.*\(paapeshopper-aparelho parear --loja [^<]*\).*/\1/p' | sed 's/&quot;/"/g'
}

says "Adicionar aparelho"
pair=$(command_of_page)
photo codigo
echo "$pair" | sed 's/--codigo [^ ]*/--codigo .../'
eval "$pair"
again=$(eval "$pair" 2>&1 || true)
grep -q "já foi usado" <<<"$again" || { echo "$again"; exit 1; }
stat -c %a "$PAAPESHOPPER_APARELHOS" | grep -qx 600

paapeshopper-aparelho --registro "$folder/aparelho.log" rodar &
says "Ligado e livre"
# A clean Android has no application of a store.
says "Instale neste aparelho: Mercado Livre"
photo pareado

# The Android stops answering: the page says so, and it comes back by itself.
adb emu avd pause
says "O programa responde, mas o Android não" 60
adb emu avd resume
says "Ligado e livre" 60

# A restart may be over between two calls of the program: it only has to go on.
adb reboot
sleep 10
timeout 180 adb wait-for-device shell 'while [ "$(getprop sys.boot_completed)" != 1 ]; do sleep 1; done'
sleep 30
says "Ligado e livre" 60
grep -qe "$token" -e dvt_ "$folder"/*.log && { echo "a secret in the log"; exit 1; }
echo "from the page to the device: done"
