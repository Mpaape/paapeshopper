# Um celular guardado procurando nas suas lojas

Este guia vai de "tenho um celular sobrando" até a primeira busca. Serve também
para um Android virtual do Android Studio.

O que você vai ter: quando você busca na página do PaapeShopper, o aparelho abre
o aplicativo da loja, com a sua conta, lê a lista e a mostra só para você. Ele
não compra, não escreve a ninguém e não procura sozinho.

## Antes de começar

- **Leia o risco.** A maioria das lojas proíbe leitura automática com uma conta
  e pode suspender a sua. Nada é lido até você decidir, loja por loja, na página.
- Um aparelho em que o aplicativo da loja funcione e que possa ficar na tomada.
- Um computador que fique ligado, com Windows ou Linux, e um cabo USB de dados.
  Cabo que só carrega não serve.
- Hoje só o **Mercado Livre** é lido. O AliExpress aparece como "em prova".

## 1. No aparelho

1. Instale o aplicativo da loja pela Play Store e entre na sua conta. A senha
   fica no aparelho; o PaapeShopper nunca a vê.
2. Abra uma busca qualquer no aplicativo e feche os avisos da primeira vez, como
   o de localização e o de notificações.
3. Em Configurações, Sobre o telefone, toque sete vezes em **Número da versão**.
   Em alguns aparelhos o nome é Número de compilação, dentro de Informações do
   software. Num Xiaomi, toque na versão do sistema.
4. Em Opções do desenvolvedor, ligue:
   - **Depuração USB**;
   - **Permanecer ativo**, para a tela não apagar na tomada;
   - num Xiaomi, também **Depuração USB (configurações de segurança)**. Sem ela
     o aparelho abre a busca, mas não rola a lista.
5. Em Segurança, Bloqueio de tela, escolha **Deslizar** ou **Nenhum**. Com senha,
   o aparelho espera você depois de cada reinício. Sem senha, quem pegar o
   aparelho abre as contas dele: deixe-o num lugar seu e só com as contas de que
   precisa.

## 2. O programa e o adb

Baixe o programa em
[Actions, device](https://github.com/Mpaape/paapeshopper/actions/workflows/device.yml?query=branch%3Amain):
abra a execução mais recente com sinal verde e, no fim da página, em Artifacts,
baixe `paapeshopper-aparelho-Windows` ou `paapeshopper-aparelho-Linux`. É preciso
estar com uma conta do GitHub aberta. Se a lista estiver vazia, os arquivos
venceram (duram 90 dias): use "Run workflow" para gerar outros.

O `adb` é o programa do Google que conversa com o aparelho. Quem tem o Android
Studio já o tem. Os outros:

- Windows: baixe o
  [SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools)
  e extraia em `%LOCALAPPDATA%\Android\Sdk`, para existir
  `%LOCALAPPDATA%\Android\Sdk\platform-tools\adb.exe`. Se o Windows não
  reconhecer o aparelho, instale o driver USB do fabricante.
- Debian ou Ubuntu: `sudo apt install adb`.

## 3. O código

Na página do PaapeShopper, abra **Lojas, Aparelhos** e toque em **Adicionar
aparelho**. O código vale uma vez, por dez minutos. Se vencer, gere outro.

Ligue o aparelho no computador e toque em **Permitir** na tela dele, com
**Sempre permitir** marcado. Se a pergunta só aparecer no próximo passo, responda
e repita o comando: o código ainda vale.

## 4a. Windows

Extraia o arquivo baixado numa pasta, abra o PowerShell nela e rode, com o
endereço da sua loja e o seu código:

```powershell
powershell -ExecutionPolicy Bypass -File .\instalar-windows.ps1 -Loja https://shopper.example.org -Codigo ABCD-EFGH -Nome "Sala"
```

Para um **Android virtual**, inicie-o antes e diga o nome e a porta dele. O nome
está em `emulator -list-avds`. A porta é o número em `adb devices`: `5560` em
`emulator-5560`.

```powershell
powershell -ExecutionPolicy Bypass -File .\instalar-windows.ps1 -Loja https://shopper.example.org -Codigo ABCD-EFGH -Nome "Virtual" -Virtual NOME_DO_ANDROID -Porta 5560
```

O programa fica em `%LOCALAPPDATA%\PaapeShopper\aparelho` e inicia quando você entra no
Windows. Se outra coisa já inicia o Android virtual, use `-Serial emulator-5560`
no lugar de `-Virtual` e `-Porta`. O computador não pode suspender.

## 4b. Linux

Serve qualquer distribuição com glibc 2.35 ou mais nova, como Debian 12 e Ubuntu
22.04. Rode com o usuário que vai ficar com o aparelho, sem `sudo`, na pasta do
arquivo baixado e extraído:

```sh
sudo usermod -aG plugdev "$USER"     # acesso ao USB; saia e entre de novo
install -Dm755 paapeshopper-aparelho ~/.local/bin/paapeshopper-aparelho
adb devices                          # o aparelho deve aparecer como "device"
~/.local/bin/paapeshopper-aparelho parear --loja https://shopper.example.org --codigo ABCD-EFGH --nome "Sala"
install -Dm644 paapeshopper-aparelho.service ~/.config/systemd/user/paapeshopper-aparelho.service
systemctl --user daemon-reload
systemctl --user enable --now paapeshopper-aparelho
sudo loginctl enable-linger "$USER"  # continua sem ninguém na sessão
```

O andamento fica em `journalctl --user -u paapeshopper-aparelho`.

## 5. A decisão e a primeira busca

1. Em **Lojas, Aparelhos**, o aparelho aparece como **Ligado e livre**.
2. Em "Lojas lidas por aparelho", abra **Ler os termos da loja e decidir**. Só
   ligue se a conta é sua e você aceita o risco. "Desligar" volta atrás na hora.
3. Busque na página. Os primeiros anúncios aparecem em cerca de meio minuto e o
   resto chega aos poucos, com a loja escrita em cada um.

## Quando algo não anda

| A página ou o programa diz | O que fazer |
|---|---|
| o adb não vê nenhum Android | Troque o cabo ou a porta e confira a Depuração USB |
| ainda não aceita este computador | Toque em Permitir, na tela do aparelho |
| há mais de um Android | Repita com `--serial` e um dos nomes mostrados (`-Serial` no Windows) |
| o código está errado, já foi usado ou venceu | Gere outro na página |
| algo na frente da loja pediu identificação | O proxy precisa deixar passar `/api/v1/devices/` (veja o README) |
| a loja não respondeu ... certificate | A loja tem certificado próprio: use `--certificado arquivo.pem` (`-Certificado`) |
| Desligado | O programa parou ou o computador suspendeu |
| O programa responde, mas o Android não | Confira o cabo, ou espere o aparelho reiniciar |
| A tela está bloqueada | Desbloqueie e veja o item 5 do primeiro passo |
| Parada, espera você | A loja pediu uma verificação, a conta saiu ou a tela mudou. Resolva no aparelho e toque em "Já resolvi no aparelho" |
| no registro, o Android está sem rede | Ligue o Wi-Fi do aparelho: sem rede ele não abre a loja |
| no registro, `INJECT_EVENTS` | Falta a Depuração USB (configurações de segurança), num Xiaomi |

Não use o aparelho enquanto ele busca: outra tela no meio da lista faz a loja
parar e esperar você.

## Mais aparelhos

Repita com outro código e outro nome. Dois aparelhos fazem duas buscas ao mesmo
tempo, e um continua o trabalho do outro que cair. Um programa atende todos os
aparelhos do mesmo computador; reinicie-o depois de parear outro
(`systemctl --user restart paapeshopper-aparelho`; no Windows, o instalador já
faz isso).

## Tirar

"Retirar", na página, corta o aparelho na hora. No computador:

- Windows: `Unregister-ScheduledTask "PaapeShopper aparelho"` e apague
  as pastas `aparelho` e `data` em `%LOCALAPPDATA%\PaapeShopper`. Com Android virtual, também
  `Unregister-ScheduledTask "PaapeShopper Android virtual"`.
- Linux: `systemctl --user disable --now paapeshopper-aparelho` e apague
  `~/.local/bin/paapeshopper-aparelho` e `~/.local/share/paapeshopper`.
