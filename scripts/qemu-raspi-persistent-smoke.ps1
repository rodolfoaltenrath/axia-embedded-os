param([string]$Distribution = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    & cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-display-storage --bin axia-qemu-raspi-display --target armv6-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar o painel persistente QEMU." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/armv6-none-eabi/release/axia-qemu-raspi-display"
    $script = Join-Path $root "scripts/qemu-raspi-persistent-smoke.py"
    $linuxImage = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxImage) { throw "Falha ao converter o caminho da imagem." }
    $linuxScript = & wsl.exe @wslArgs -e wslpath -a $script
    if ($LASTEXITCODE -ne 0 -or -not $linuxScript) { throw "Falha ao converter o caminho do teste." }
    & wsl.exe @wslArgs -e python3 $linuxScript $linuxImage
    if ($LASTEXITCODE -ne 0) { throw "O teste de persistência do painel falhou (código $LASTEXITCODE)." }
} finally {
    Pop-Location
}
