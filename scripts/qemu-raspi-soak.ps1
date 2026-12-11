param(
    [string]$Distribution = "",
    [ValidateRange(15, 86400)][int]$Duration = 60
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    & cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-display-probe --bin axia-qemu-raspi-display --target armv6-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar o painel QEMU de teste." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/armv6-none-eabi/release/axia-qemu-raspi-display"
    $script = Join-Path $root "scripts/qemu-raspi-soak.py"
    $linuxImage = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxImage) { throw "Falha ao converter o caminho da imagem." }
    $linuxScript = & wsl.exe @wslArgs -e wslpath -a $script
    if ($LASTEXITCODE -ne 0 -or -not $linuxScript) { throw "Falha ao converter o caminho do teste." }
    $limit = $Duration + 90
    & wsl.exe @wslArgs -e timeout "${limit}s" python3 $linuxScript $linuxImage --duration $Duration
    if ($LASTEXITCODE -ne 0) { throw "O teste prolongado falhou (código $LASTEXITCODE)." }
} finally {
    Pop-Location
}
