# Bancada ARMv7-A no QEMU

Este programa `no_std` é uma imagem ELF para a máquina virtual QEMU `virt`, com um núcleo Cortex-A15 ou Cortex-A7 e 128 MiB de RAM. O Windows CE informou Cortex-A7 no GPS, mas a placa virtual, sua inicialização e seus periféricos não representam o MSB2531: **esta não é uma imagem para o aparelho**.

O carregador ELF do QEMU coloca a imagem na RAM. O ponto de entrada em assembly A32 desabilita interrupções, define a pilha e limpa `.bss`, antes de chamar o Rust. O núcleo renderiza em RGB565 para memória, permanece ocioso e processa um comando de navegação. O teste valida um campo `.bss` deliberadamente preenchido antes da limpeza e verifica a alteração do framebuffer. As seções `.text`, `.data`, `.bss` e pilha são definidas em `virt.ld` somente para essa máquina virtual.

O framebuffer em RAM tem 480 × 272 pixels RGB565, oito bytes de padding entre linhas e nenhum padding após a última linha. A bancada verifica que o padding existente continua intacto durante a renderização e a navegação. Essas características exercitam o contrato de memória do Axia e não foram identificadas no display físico.

Com `smoke`, uma parte do quadro renderizado também é copiada para outra área de RAM com eixos transpostos e passo horizontal negativo; a prova confere os pixels e os bytes de preenchimento. Os passos e o formato são sintéticos, e a cópia não apresenta nada em uma tela física.

A variante `functional-smoke` reserva uma segunda área de RAM para uma cópia integral de cada uma das três telas. Amostras de toque sintéticas passam pelo mapeamento e pelo reconhecedor de gesto, e os comandos resultantes navegam entre as telas; a prova confere cada pixel e o preenchimento da área transposta. A calibração, os gestos e o armazenamento de vídeo são simulados: não há entrada ou vídeo físicos. No Windows, execute:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-virt-smoke.ps1 -Distribution FedoraLinux-44 -Functional
```

Omitir `-Distribution` usa a distribuição WSL padrão. A variante funcional imprime `AXIA: full frames and touch navigation OK` em cada CPU testada; a mensagem final comum continua igual à de `smoke`.

Com `smoke`, a inicialização também marca a pilha e a saída inclui `AXIA: ARMv7-A observed stack: ... bytes`. Essa profundidade reflete apenas os caminhos executados até a leitura; regiões reservadas sem escrita, marcas iguais ao padrão e trabalho posterior podem não aparecer. Não é limite máximo nem detecção completa de estouro. A imagem sem `smoke` não executa a marcação.

```sh
rustup target add armv7a-none-eabi
cargo build -p axia-boot-virt --features smoke --target armv7a-none-eabi --release
qemu-system-arm -M virt -cpu cortex-a15 -m 128M -smp 1 -nic none -nographic -semihosting-config enable=on,target=native -kernel target/armv7a-none-eabi/release/axia-qemu-virt
qemu-system-arm -M virt -cpu cortex-a7 -m 128M -smp 1 -nic none -nographic -semihosting-config enable=on,target=native -kernel target/armv7a-none-eabi/release/axia-qemu-virt
```

A saída esperada em cada CPU é `AXIA: ARMv7-A boot OK; BSS OK; render OK; navigation OK`, seguida de código zero. No Windows com QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-virt-smoke.ps1 -Distribution FedoraLinux-44` ou omita o parâmetro para a distribuição padrão.

O semihosting serve apenas para mensagens e término do teste e permite acesso ao hospedeiro: execute somente imagens confiáveis. Sem a feature `smoke`, após a validação inicial a imagem permanece em espera; não existem interrupções, relógio, display ou entrada virtual funcionais nessa bancada. A saída gráfica é apenas em memória. Não use esta imagem no dispositivo físico.

Referências: [máquina QEMU Arm virt](https://www.qemu.org/docs/master/system/arm/virt.html), [carregamento ELF no QEMU](https://github.com/qemu/qemu/blob/master/hw/arm/boot.c), [alvo Rust armv7a-none-eabi](https://doc.rust-lang.org/rustc/platform-support/armv7a-none-eabi.html) e [ABI Arm de semihosting](https://github.com/ARM-software/abi-aa/blob/main/semihosting/semihosting.rst).
