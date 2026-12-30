# `paapeshopper-aparelho`: an Android beside the shop

Runs on the computer the Android is joined to: Windows for a virtual device,
Linux for a telephone on the USB of a server. It calls the shop over HTTPS; no
port is opened. See ADR 0012.

## Before

- Read the terms of the store. Most forbid automatic reading with an account,
  and the account may be suspended. Each store stays off until the owner of the
  account turns it on in Lojas, Aparelhos.
- `adb` installed, and the Android listed by `adb devices` as `device`.
- The application of the store installed and signed in by the person, on the
  device. The shop never sees the password.
- No lock with a secret on the screen, or the device will ask for you.

## Pair and run

The program for Windows and Linux is an artifact of the workflow `device`, or
`cargo build --release -p shopper-device`.

1. In the shop: Lojas, Aparelhos, "Adicionar aparelho". The code lasts ten
   minutes.
2. On the computer:

   ```sh
   paapeshopper-aparelho parear --loja https://shopper.example.org --codigo ABCD-EFGH --serial emulator-5554 --nome "Sala"
   paapeshopper-aparelho rodar
   ```

   `--adb` tells where `adb` is, and `--certificado` gives the PEM of a shop
   whose authority the system does not know.
3. In the shop: "Ler os termos da loja e decidir".

`rodar` serves every paired device of the computer. Pair another one with its
own `--serial`.

The pairing is kept in `aparelhos.json`, in the folder of local data of the
person (`%LOCALAPPDATA%` or `~/.local/share`). It has a secret: do not copy it.
"Retirar" in the shop ends it at once.

### Start with the computer

Linux, as `~/.config/systemd/user/paapeshopper-aparelho.service`:

```ini
[Unit]
After=network-online.target

[Service]
ExecStart=%h/.local/bin/paapeshopper-aparelho rodar
Restart=always
RestartSec=10

[Install]
WantedBy=default.target
```

```sh
systemctl --user enable --now paapeshopper-aparelho
loginctl enable-linger "$USER"
```

Windows: a task of the Task Scheduler, "At log on", that runs
`paapeshopper-aparelho.exe rodar`.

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
