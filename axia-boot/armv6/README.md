# Bancada experimental ARMv6

Esta imagem `no_std` é exclusiva do QEMU `raspi0` (ARM1176/ARMv6). O mapa de RAM, a inicialização e o semihosting são da bancada; ela não é um firmware para o GP-430 e não prova que o aparelho usa ARMv6. A imagem inicializa pilha e BSS, renderiza em um framebuffer em RAM, verifica navegação e exercita o cálculo de viagem. Não há display virtual conectado, interrupções ou drivers de hardware.

O alvo `armv6-none-eabi` exige `core` compilado a partir das fontes com nightly e `rust-src`. Com Rust nightly, `rust-src` e `qemu-system-arm` instalados, na raiz:

```sh
cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-armv6 --target armv6-none-eabi --release
timeout 60s qemu-system-arm -M raspi0 -nographic -semihosting-config enable=on,target=native -kernel target/armv6-none-eabi/release/axia-qemu-armv6
```

Espera-se `AXIA: ARMv6 clipped primitives OK`, `AXIA: ARMv6 touch mapping OK`, `AXIA: ARMv6 invalid calendar rejected`, `AXIA: ARMv6 counter wrap and expiry OK`, `AXIA: ARMv6 boot OK; BSS OK; render OK; navigation OK; trip OK` e saída bem-sucedida. No Windows com QEMU no WSL, use `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-armv6-smoke.ps1 -Distribution FedoraLinux-44`; omita `-Distribution` para usar a distribuição padrão. Semihosting pode conceder acesso ao hospedeiro e deve ser usado apenas com imagens confiáveis.

O alvo e a construção de `core` são experimentais: atualizações do compilador podem exigir adaptações. O teste não valida o boot, a MMU, os periféricos ou o comportamento elétrico do aparelho real.
