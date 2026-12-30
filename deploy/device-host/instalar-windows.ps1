<#
Instala o paapeshopper-aparelho para esta pessoa e o inicia com o Windows.

  .\instalar-windows.ps1 -Loja https://shopper.example.org -Codigo ABCD-EFGH -Nome "Sala"

Com um Android virtual, diga também qual é, e ele passa a iniciar junto:

  ... -Virtual NOME_DO_ANDROID -Porta 5554

Sem -Codigo, só troca o programa por este e o inicia de novo.
#>
param(
    [string]$Loja,
    [string]$Codigo,
    [string]$Nome = "Sala",
    [string]$Serial,
    [string]$Certificado,
    [string]$Virtual,
    [int]$Porta = 5554
)
$ErrorActionPreference = "Stop"
$tarefa = "PaapeShopper aparelho"
$pasta = Join-Path $env:LOCALAPPDATA "PaapeShopper\aparelho"
$programa = Join-Path $pasta "paapeshopper-aparelho.exe"
$registro = Join-Path $pasta "aparelho.log"
$sdk = Join-Path $env:LOCALAPPDATA "Android\Sdk"

# A janela não aparece, nada tem prazo para terminar, e um erro inicia de novo.
function Register-AtLogon([string]$Name, [string]$Command) {
    $oculto = "-NoProfile -WindowStyle Hidden -Command `"$Command; exit `$LASTEXITCODE`""
    $acao = New-ScheduledTaskAction -Execute "powershell.exe" -Argument $oculto
    $quando = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
    $como = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 999 `
        -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -StartWhenAvailable -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $Name -Action $acao -Trigger $quando -Settings $como -Force | Out-Null
}

New-Item -ItemType Directory -Force $pasta | Out-Null
if (Get-ScheduledTask -TaskName $tarefa -ErrorAction SilentlyContinue) {
    Stop-ScheduledTask -TaskName $tarefa
}
Get-Process paapeshopper-aparelho -ErrorAction SilentlyContinue | Where-Object Path -eq $programa | Stop-Process -Force
Start-Sleep -Milliseconds 500
Copy-Item (Join-Path $PSScriptRoot "paapeshopper-aparelho.exe") $programa -Force

if ($Virtual) {
    $emulador = Join-Path $sdk "emulator\emulator.exe"
    if (-not (Test-Path $emulador)) { throw "Não encontrei o emulador do Android Studio em $emulador" }
    Register-AtLogon "PaapeShopper Android virtual" "& '$emulador' -avd '$Virtual' -port $Porta -no-window -no-boot-anim"
    if (-not $Serial) { $Serial = "emulator-$Porta" }
}
if ($Codigo) {
    $pedido = @("parear", "--loja", $Loja, "--codigo", $Codigo, "--nome", $Nome)
    if ($Serial) { $pedido += @("--serial", $Serial) }
    if ($Certificado) { $pedido += @("--certificado", (Resolve-Path $Certificado).Path) }
    & $programa @pedido
    if ($LASTEXITCODE -ne 0) { throw "O aparelho não foi pareado. Veja a mensagem acima." }
}
Register-AtLogon $tarefa "& '$programa' --registro '$registro' rodar"
Start-ScheduledTask -TaskName $tarefa
Write-Output "Instalado em $pasta e iniciado. Andamento em $registro"
