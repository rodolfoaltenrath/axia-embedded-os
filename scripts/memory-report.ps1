param([switch]$Build)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if ($Build) {
        & cargo build -p axia-boot --features smoke --target thumbv7m-none-eabi --release
        if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar Cortex-M3." }
        & cargo build -p axia-boot-virt --features smoke --target armv7a-none-eabi --release
        if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar ARMv7-A." }
        & cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-armv6 --target armv6-none-eabi --release
        if ($LASTEXITCODE -ne 0) { throw "Falha ao compilar ARMv6." }
    }
    $hostLine = & rustc -vV | Where-Object { $_ -like 'host: *' }
    if ($LASTEXITCODE -ne 0 -or -not $hostLine) { throw "Não foi possível identificar o host Rust." }
    $hostTriple = $hostLine.Substring(6).Trim()
    $sysroot = & rustc --print sysroot
    if ($LASTEXITCODE -ne 0) { throw "Não foi possível localizar o toolchain Rust." }
    $size = Join-Path $sysroot "lib/rustlib/$hostTriple/bin/llvm-size.exe"
    if (-not (Test-Path -LiteralPath $size -PathType Leaf)) { throw "llvm-size ausente; instale o componente llvm-tools para o toolchain ativo." }
    $images = @(
        "target/thumbv7m-none-eabi/release/axia-qemu-mps2",
        "target/armv7a-none-eabi/release/axia-qemu-virt",
        "target/armv6-none-eabi/release/axia-qemu-armv6"
    )
    foreach ($image in $images) {
        if (-not (Test-Path -LiteralPath $image -PathType Leaf)) { throw "Imagem ausente: $image. Execute novamente com -Build." }
    }
    Write-Host "Tamanhos das secoes ELF em bytes; .stack e espaco reservado, nao uso medido."
    & $size --format=sysv @images
    if ($LASTEXITCODE -ne 0) { throw "Falha ao analisar imagens ELF." }
} finally {
    Pop-Location
}
