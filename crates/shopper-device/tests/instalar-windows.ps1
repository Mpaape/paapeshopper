# Installs from the folder a person downloads, on a computer without an Android,
# and looks at what stays.
param([string]$Baixado)
$ErrorActionPreference = "Stop"
$instalar = Join-Path (Resolve-Path $Baixado) "instalar-windows.ps1"
$programa = Join-Path $env:LOCALAPPDATA "PaapeShopper\aparelho\paapeshopper-aparelho.exe"

# Without an Android nothing is paired, and the message says why.
$saida = Join-Path $env:RUNNER_TEMP "saida.txt"
$pedido = "-NoProfile -ExecutionPolicy Bypass -File `"$instalar`" -Loja https://shopper.example.invalid -Codigo ABCD-EFGH"
# Not -Wait: it would wait for the server that adb leaves running as well.
$fim = Start-Process powershell $pedido -PassThru -NoNewWindow -RedirectStandardError $saida
$null = $fim.Handle
if (-not $fim.WaitForExit(90000)) { throw "the installation does not end: $(Get-Content -Raw $saida)" }
if ($fim.ExitCode -eq 0) { throw "it paired nothing and said it did" }
# Not ReadAllText: the server of adb still holds the file open.
$disse = Get-Content -Raw $saida
if ($disse -notmatch "nenhum Android|encontrei o adb") { throw "it did not say what is missing: $disse" }
if (Get-ScheduledTask -TaskName "PaapeShopper aparelho" -ErrorAction SilentlyContinue) { throw "installed without a device" }

# Without a code it only puts the program in place and starts it.
& powershell -NoProfile -ExecutionPolicy Bypass -File $instalar
if ($LASTEXITCODE -ne 0) { throw "the installation failed" }
$tarefa = Get-ScheduledTask -TaskName "PaapeShopper aparelho"
if ($tarefa.Settings.ExecutionTimeLimit -ne "PT0S") { throw "the task ends by itself: $($tarefa.Settings.ExecutionTimeLimit)" }
if (-not (Test-Path $programa)) { throw "the program is not in its place" }
& $programa listar
if ($LASTEXITCODE -ne 0) { throw "the program does not run" }
# With nothing paired it ends and says so in its file.
$registro = Join-Path $env:LOCALAPPDATA "PaapeShopper\aparelho\aparelho.log"
$disse = ""
foreach ($vez in 1..20) {
    if (Test-Path $registro) { $disse = Get-Content -Raw -Encoding UTF8 $registro }
    if ($disse -match "nenhum aparelho pareado") { break }
    Start-Sleep 1
}
if (-not (Test-Path $registro)) { throw "the task did not start the program" }
if ($disse -notmatch "nenhum aparelho pareado") { throw "its file does not say why it ended: $disse" }
Unregister-ScheduledTask "PaapeShopper aparelho" -Confirm:$false
Write-Output "installed, started and removed"
