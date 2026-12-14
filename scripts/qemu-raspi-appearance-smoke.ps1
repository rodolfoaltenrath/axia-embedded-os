param([string]$Distribution = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    & cargo +nightly build --locked -Z build-std=core -p axia-boot-armv6 --features qemu-display-probe,qemu-display-appearance --bin axia-qemu-raspi-display --target armv6-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar o painel QEMU com preferências." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/armv6-none-eabi/release/axia-qemu-raspi-display"
    $script = Join-Path $root "scripts/qemu-raspi-appearance-smoke.py"
    $linuxImage = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxImage) { throw "Falha ao converter o caminho da imagem." }
    $linuxScript = & wsl.exe @wslArgs -e wslpath -a $script
    if ($LASTEXITCODE -ne 0 -or -not $linuxScript) { throw "Falha ao converter o caminho do teste." }
    & wsl.exe @wslArgs -e timeout 90s python3 $linuxScript $linuxImage
    if ($LASTEXITCODE -ne 0) { throw "O teste compartilhado QEMU falhou (código $LASTEXITCODE)." }
} finally {
    Pop-Location
}
