param([string]$Distribution = "")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $wslArgs = @()
    if ($Distribution) { $wslArgs += @("-d", $Distribution) }
    $image = Join-Path $root "target/thumbv7m-none-eabi/release/axia-qemu-mps2-watchdog"
    $script = Join-Path $root "scripts/qemu-mps2-watchdog-smoke.py"
    $recoveryScript = Join-Path $root "scripts/qemu-mps2-recovery-smoke.py"
    $linuxImage = & wsl.exe @wslArgs -e wslpath -a $image
    if ($LASTEXITCODE -ne 0 -or -not $linuxImage) { throw "Falha ao converter caminho da imagem." }
    $linuxScript = & wsl.exe @wslArgs -e wslpath -a $script
    if ($LASTEXITCODE -ne 0 -or -not $linuxScript) { throw "Falha ao converter caminho do teste." }
    $linuxRecoveryScript = & wsl.exe @wslArgs -e wslpath -a $recoveryScript
    if ($LASTEXITCODE -ne 0 -or -not $linuxRecoveryScript) { throw "Falha ao converter caminho do teste de recuperação." }
    foreach ($scenario in @("watchdog-smoke", "watchdog-hang", "watchdog-retry-success")) {
        & cargo build -p axia-boot --features $scenario --bin axia-qemu-mps2-watchdog --target thumbv7m-none-eabi --release
        if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar cenário $scenario." }
        $testArgs = @($linuxScript, $linuxImage)
        if ($scenario -eq "watchdog-hang") { $testArgs += "--hang" }
        & wsl.exe @wslArgs -e timeout 45s python3 @testArgs
        if ($LASTEXITCODE -ne 0) { throw "Falha no cenário $scenario (código $LASTEXITCODE)." }
        $recoveryArgs = @($linuxRecoveryScript, $linuxImage)
        if ($scenario -eq "watchdog-retry-success") { $recoveryArgs += "--retry-success" }
        & wsl.exe @wslArgs -e timeout 60s python3 @recoveryArgs
        if ($LASTEXITCODE -ne 0) { throw "Falha no teste de recuperação $scenario (código $LASTEXITCODE)." }
    }
} finally {
    Pop-Location
}
