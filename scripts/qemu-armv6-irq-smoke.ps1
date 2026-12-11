param([string]$Distribution = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    & cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-irq --bin axia-qemu-raspi-irq --target armv6-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar a bancada de IRQ ARMv6." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/armv6-none-eabi/release/axia-qemu-raspi-irq"
    $linuxPath = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxPath) { throw "Falha ao converter o caminho da imagem para WSL." }
    & wsl.exe @wslArgs -e timeout 60s qemu-system-arm -M raspi0 -nographic -semihosting-config enable=on,target=native -kernel $linuxPath
    if ($LASTEXITCODE -ne 0) { throw "O teste de IRQ ARMv6 falhou ou excedeu 60 segundos (código $LASTEXITCODE)." }
} finally {
    Pop-Location
}
