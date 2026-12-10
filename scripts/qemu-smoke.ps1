param([string]$Distribution = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    & cargo build -p axia-boot --features smoke --target thumbv7m-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar a imagem ARM." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/thumbv7m-none-eabi/release/axia-qemu-mps2"
    $linuxPath = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxPath) { throw "Falha ao converter o caminho da imagem para WSL." }
    & wsl.exe @wslArgs -e timeout 60s qemu-system-arm -M mps2-an385 -nographic -semihosting-config enable=on,target=native -kernel $linuxPath
    if ($LASTEXITCODE -ne 0) { throw "O teste QEMU falhou ou excedeu 60 segundos (código $LASTEXITCODE)." }
} finally {
    Pop-Location
}
