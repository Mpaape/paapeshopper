# `paapeshopper-aparelho`: an Android beside the shop

Runs on the computer the Android is joined to: Windows for a virtual device,
Linux for a telephone on the USB of a server. It calls the shop over HTTPS; no
port is opened. See ADR 0012.

The steps for a person, in Portuguese, from a telephone in a drawer to its first
search, are in [GUIA.md](GUIA.md). The artifact of the workflow `device` has the
program, that guide, and `instalar-windows.ps1` or `paapeshopper-aparelho.service`.
`cargo build --release -p shopper-device` builds it too.

`parear` spends the code only after `adb` shows the Android ready, and finds
`adb` by itself when it is on the path or in the usual folder of the SDK
(`--adb` tells another place). `rodar` serves every paired device of the
computer; `--registro FILE` keeps its log in a file.

The pairing is kept in `aparelhos.json`, in the folder of local data of the
person (`%LOCALAPPDATA%\PaapeShopper\data` or `~/.local/share/paapeshopper`). It has a
secret: do not copy it. "Retirar" in the shop ends it at once.

## Behind a proxy with sign-in

`/api/v1/devices/` must reach the shop without the sign-in of the proxy. Only a
device token is accepted there, except on `/pair`, which takes the code and
refuses after 20 wrong ones in a minute.

## Another application

1. Copy a file of `crates/shopper-device/apps/` and add it to `SHIPPED`.
2. `paapeshopper-aparelho tela --serial NOME --pasta telas` shows the names on
   the screen that is open and keeps the tree and the picture. It touches
   nothing. The files may have a name and an address: delete them afterwards.
3. `paapeshopper-aparelho conferir --aplicativo ID --telas telas --saida precos.html`
   reads them without a device and puts each price beside its picture. The file
   names give the order.
4. Only then `proven: true`, a manifest in `sources/`, and the terms in
   `crates/shopper-domain/src/device_terms.rs`.
