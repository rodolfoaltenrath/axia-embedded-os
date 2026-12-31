param([string]$Distribution = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    & cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-display-probe --bin axia-qemu-raspi-display --target armv6-none-eabi --release
    if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar a imagem de display ARMv6." }
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/armv6-none-eabi/release/axia-qemu-raspi-display"
    $script = Join-Path $root "scripts/qemu-raspi-display-smoke.py"
    $linuxImage = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxImage) { throw "Falha ao converter o caminho da imagem." }
    $linuxScript = & wsl.exe @wslArgs -e wslpath -a $script
    if ($LASTEXITCODE -ne 0 -or -not $linuxScript) { throw "Falha ao converter o caminho do teste." }
    & wsl.exe @wslArgs -e python3 $linuxScript $linuxImage --probe
    if ($LASTEXITCODE -ne 0) { throw "O teste de display no QEMU falhou (código $LASTEXITCODE)." }
    $faultScript = Join-Path $root "scripts/qemu-raspi-fault-smoke.py"
    $linuxFaultScript = & wsl.exe @wslArgs -e wslpath -a $faultScript
    if ($LASTEXITCODE -ne 0 -or -not $linuxFaultScript) { throw "Falha ao converter o caminho do teste de exceções." }
    & wsl.exe @wslArgs -e python3 $linuxFaultScript $linuxImage
    if ($LASTEXITCODE -ne 0) { throw "O teste de exceções no QEMU falhou (código $LASTEXITCODE)." }
    $supervisorScript = Join-Path $root "scripts/qemu-raspi-supervisor-smoke.rs"
    $linuxSupervisorScript = & wsl.exe @wslArgs -e wslpath -a $supervisorScript
    if ($LASTEXITCODE -ne 0 -or -not $linuxSupervisorScript) { throw "Falha ao converter o caminho do teste de supervisão." }
    & wsl.exe @wslArgs -e sh -c 'set -eu; exe=$(mktemp /tmp/axia-supervisor-XXXXXX); trap "rm -f $exe" EXIT; rustc --edition 2021 -D warnings "$1" -o "$exe"; "$exe" "$2"' sh $linuxSupervisorScript $linuxImage
    if ($LASTEXITCODE -ne 0) { throw "O teste de supervisão no QEMU falhou (código $LASTEXITCODE)." }
    $recoveryScript = Join-Path $root "scripts/qemu-raspi-recovery-smoke.py"
    $linuxRecoveryScript = & wsl.exe @wslArgs -e wslpath -a $recoveryScript
    if ($LASTEXITCODE -ne 0 -or -not $linuxRecoveryScript) { throw "Falha ao converter o caminho do teste de recuperação." }
    & wsl.exe @wslArgs -e python3 $linuxRecoveryScript $linuxImage
    if ($LASTEXITCODE -ne 0) { throw "O teste de recuperação no QEMU falhou (código $LASTEXITCODE)." }
    & wsl.exe @wslArgs -e python3 $linuxRecoveryScript $linuxImage --stall
    if ($LASTEXITCODE -ne 0) { throw "O teste de inicialização interrompida no QEMU falhou (código $LASTEXITCODE)." }
} finally {
    Pop-Location
}
