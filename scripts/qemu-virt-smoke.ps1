param([string]$Distribution = "", [switch]$Functional)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $features = if ($Functional) { "functional-smoke" } else { "smoke" }
    & cargo build -p axia-boot-virt --features $features --target armv7a-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar a imagem ARMv7-A." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/armv7a-none-eabi/release/axia-qemu-virt"
    $linuxPath = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxPath) { throw "Falha ao converter o caminho da imagem para WSL." }
    foreach ($cpu in @("cortex-a15", "cortex-a7")) {
        & wsl.exe @wslArgs -e timeout 60s qemu-system-arm -M virt -cpu $cpu -m 128M -smp 1 -nic none -nographic -semihosting-config enable=on,target=native -kernel $linuxPath
        if ($LASTEXITCODE -ne 0) { throw "O teste QEMU para $cpu falhou ou excedeu 60 segundos (código $LASTEXITCODE)." }
    }
} finally {
    Pop-Location
}
