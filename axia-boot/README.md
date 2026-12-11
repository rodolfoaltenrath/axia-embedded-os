# Boot de teste no QEMU

Este executável é uma bancada bare metal para a máquina virtual `mps2-an385` (Cortex-M3 / ARMv7-M). Ele **não é compatível com o GP-430**, cujo processador, mapa de memória e boot ainda precisam ser identificados. O `memory.x` descreve somente a máquina virtual. A inicialização de memória e vetores usa `cortex-m-rt`; o código de aplicação é Rust `no_std`.

Instale o alvo com `rustup target add thumbv7m-none-eabi` e tenha `qemu-system-arm` disponível. Na raiz do repositório:

```sh
cargo build -p axia-boot --features smoke --target thumbv7m-none-eabi --release
qemu-system-arm -M mps2-an385 -nographic -semihosting-config enable=on,target=native -kernel target/thumbv7m-none-eabi/release/axia-qemu-mps2
```

O resultado esperado são as mensagens `AXIA: QEMU ARM boot OK; initial render OK; idle OK`, `AXIA: pending input OK; WFI race OK; SysTick wakeup OK; navigation OK` e `AXIA: timer deadline OK; telemetry expired OK; idle OK`, seguidas de saída de sucesso. O teste inicia o núcleo através de um adaptador de plataforma em memória, desenha em um framebuffer RGB565 em RAM, confere que ele contém conteúdo e verifica que uma segunda iteração sem eventos não redesenha. O teste também verifica que um evento já disponível impede a espera, força uma interrupção pendente entre a checagem e WFI com interrupções mascaradas, e usa SysTick para acordar o núcleo e enviar comandos de navegação sintéticos por uma fila limitada protegida contra acesso concorrente por interrupção. Esse protocolo é exclusivo da bancada Cortex-M3, não uma solução genérica para outras plataformas. A opção `smoke` encerra o QEMU após a verificação. Sem ela (`--features qemu-mps2`), o programa aguarda indefinidamente após a inicialização; não há interrupções nem mecanismo de despertar implementados.

O framebuffer não está conectado a um display virtual e a tela não é apresentada pelo QEMU. As mensagens e o encerramento de teste usam semihosting apenas nesta bancada; não são drivers do sistema. O semihosting concede ao convidado acesso ao hospedeiro: use-o apenas com imagens confiáveis. Não execute esta imagem no aparelho real.

Fontes: [documentação QEMU MPS2](https://www.qemu.org/docs/master/system/arm/mps2.html), [mapa implementado pelo QEMU](https://github.com/qemu/qemu/blob/master/hw/arm/mps2.c) e [livro Rust Embedded: QEMU](https://doc.rust-lang.org/stable/embedded-book/start/qemu.html).


No Windows com QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-smoke.ps1 -Distribution FedoraLinux-44`; o script compila, converte o caminho para o WSL e aplica um limite de 60 segundos. Omita o parâmetro para usar a distribuição padrão. O teste não precisa instalar pacotes ou usar privilégios elevados.



O teste `smoke` programa uma interrupção SysTick de disparo único usando o prazo retornado pelo núcleo. Ao acordar, avança um relógio lógico de teste até esse prazo e verifica que uma leitura expira sem entrada nova e altera o framebuffer. Esse relógio lógico só é válido para o cenário controlado do teste: ele não acompanha o tempo transcorrido quando há outros despertares e não é um relógio monotônico de produção. O SysTick de 24 bits nesta frequência também limita a duração de cada disparo. O sistema real ainda precisará de relógio, temporizador e espera que atendam ao contrato da HAL.

Uma segunda prova usa SysTick periódico, contagem de interrupções, `CounterClock` e `Kernel::drive_once` para despertar repetidamente e expirar uma leitura após uma volta do contador de 32 bits. Ela também verifica que um prazo vencido não dorme e que um salto acima do limite torna o relógio indisponível. A saída inclui `AXIA: periodic clock and kernel deadline wake OK`. Esse contador não mede tempo com confiabilidade: interrupções mascaradas podem ser agrupadas e a contagem perde tempo. Não é um driver de relógio ou temporizador para o dispositivo real.

A mesma bancada testa `Timers` e `Kernel::drive_once_until` com tarefas periódica e única, prazo de telemetria, uma entrada gerada pela tarefa e instruções WFI. A cada espera, confere que a plataforma recebe o menor prazo disponível; também verifica o processamento da entrada e o redesenho na expiração da telemetria. A mensagem esperada é `AXIA: task and telemetry deadlines across WFI OK`. O cenário usa o mesmo relógio lógico da prova anterior e não estabelece garantias de tempo real nem valida um dispositivo físico.

Uma imagem separada testa a política de supervisão com o watchdog CMSDK da MPS2 emulada. Após oito alimentações autorizadas pela política, durante mais tempo que o intervalo de reset sem alimentação, um cenário deixa de reportar o progresso de um participante e outro trava deliberadamente a CPU com interrupções comuns mascaradas. O watchdog gera NMI e, sem reconhecimento, solicita reset; o teste confere via QMP os eventos `WATCHDOG` e `RESET` e verifica o novo boot. A contagem SysTick e os prazos são próprios da prova, não são uma medição de tempo confiável em todas as condições. Os registradores, relógio e comportamento usados seguem o [modelo de watchdog do QEMU](https://github.com/qemu/qemu/blob/v10.2.2/hw/watchdog/cmsdk-apb-watchdog.c) e o [modelo da máquina MPS2](https://github.com/qemu/qemu/blob/v10.2.2/hw/arm/mps2.c).

No Windows com QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-mps2-watchdog-smoke.ps1 -Distribution FedoraLinux-44`. Em Linux, compile `cargo build -p axia-boot --features watchdog-smoke --bin axia-qemu-mps2-watchdog --target thumbv7m-none-eabi --release` e rode `python3 scripts/qemu-mps2-watchdog-smoke.py target/thumbv7m-none-eabi/release/axia-qemu-mps2-watchdog`. Repita com `--features watchdog-hang` e acrescente `--hang` ao teste Python. A prova não integra esse watchdog ao painel `raspi0` nem identifica o dispositivo real.
