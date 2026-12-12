# Boot de teste no QEMU

Este executável é uma bancada bare metal para a máquina virtual `mps2-an385` (Cortex-M3 / ARMv7-M). Ele **não é compatível com o GP-430**, cujo processador, mapa de memória e boot ainda precisam ser identificados. O `memory.x` descreve somente a máquina virtual. A inicialização de memória e vetores usa `cortex-m-rt`; o código de aplicação é Rust `no_std`.

Instale o alvo com `rustup target add thumbv7m-none-eabi` e tenha `qemu-system-arm` disponível. Na raiz do repositório:

```sh
cargo build -p axia-boot --features smoke --target thumbv7m-none-eabi --release
qemu-system-arm -M mps2-an385 -nographic -semihosting-config enable=on,target=native -kernel target/thumbv7m-none-eabi/release/axia-qemu-mps2
```

O resultado esperado são as mensagens `AXIA: QEMU ARM boot OK; initial render OK; idle OK`, `AXIA: pending input OK; WFI race OK; SysTick wakeup OK; navigation OK` e `AXIA: timer deadline OK; telemetry expired OK; idle OK`, seguidas de saída de sucesso. O teste inicia o núcleo através de um adaptador de plataforma em memória, desenha em um framebuffer RGB565 em RAM, confere que ele contém conteúdo e verifica que uma segunda iteração sem eventos não redesenha. O teste também verifica que um evento já disponível impede a espera, força uma interrupção pendente entre a checagem e WFI com interrupções mascaradas, e usa SysTick para acordar o núcleo e enviar comandos de navegação sintéticos por uma fila limitada protegida contra acesso concorrente por interrupção. Esse protocolo é exclusivo da bancada Cortex-M3, não uma solução genérica para outras plataformas. A opção `smoke` encerra o QEMU após a verificação. Sem ela (`--features qemu-mps2`), o programa aguarda indefinidamente após a inicialização; não há interrupções nem mecanismo de despertar implementados.

A mensagem `AXIA: debounced input deadline across WFI OK` confirma que a bancada passa o prazo de estabilização à espera, relê um sinal sintético após o despertar e entrega um comando ao núcleo quando o acionamento estabiliza. O teste usa SysTick e um sinal lógico da emulação, sem comprovar tempos, ruído ou interrupções de um botão físico.

A variante `nmea-serial-smoke` recebe mensagens sintéticas pela UART0 emulada. Um teste hospedeiro em Rust envia RMC válida, outra sentença, checksum incorreto, ausência de fix e uma sentença parcial; a imagem verifica seleção, atualização da interface, lacuna da viagem, timeout e recuperação após perda de entrada. Em Linux, com o alvo e QEMU instalados:

```sh
cargo build --locked -p axia-boot --features nmea-serial-smoke --target thumbv7m-none-eabi --release
rustc --edition 2021 -D warnings scripts/qemu-mps2-nmea-smoke.rs -o /tmp/axia-mps2-nmea-smoke
/tmp/axia-mps2-nmea-smoke target/thumbv7m-none-eabi/release/axia-qemu-mps2
```

O resultado esperado é `AXIA: MPS2 serial NMEA integration OK`. A IRQ de recepção coloca bytes e instantes lógicos numa fila limitada; a prova verifica uma IRQ pendente imediatamente antes de WFI e força a saturação da fila de software enquanto há velocidade válida. Ao detectar a perda, a bancada descarta os bytes acumulados, invalida a velocidade e atualiza interface e viagem. Também verifica a invalidação após timeout de uma sentença parcial, checksum incorreto e ausência de fix, cada caso após recuperar uma velocidade válida. Novas sentenças válidas recuperam a velocidade sem esconder a lacuna na viagem. O [modelo QEMU](https://github.com/qemu/qemu/blob/master/hw/char/cmsdk-apb-uart.c) aplica backpressure ao byte de entrada. O relógio e o tempo de captura do teste são sintéticos: não demonstram a idade de um fix real, comportamento de sobrecarga física ou compatibilidade com o GP-430. O CI está configurado para executar a prova.

O framebuffer não está conectado a um display virtual e a tela não é apresentada pelo QEMU. As mensagens e o encerramento de teste usam semihosting apenas nesta bancada; não são drivers do sistema. O semihosting concede ao convidado acesso ao hospedeiro: use-o apenas com imagens confiáveis. Não execute esta imagem no aparelho real.

Fontes: [documentação QEMU MPS2](https://www.qemu.org/docs/master/system/arm/mps2.html), [mapa implementado pelo QEMU](https://github.com/qemu/qemu/blob/master/hw/arm/mps2.c) e [livro Rust Embedded: QEMU](https://doc.rust-lang.org/stable/embedded-book/start/qemu.html).


No Windows com QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-smoke.ps1 -Distribution FedoraLinux-44`; o script compila, converte o caminho para o WSL e aplica um limite de 60 segundos. Omita o parâmetro para usar a distribuição padrão. O teste não precisa instalar pacotes ou usar privilégios elevados.



O teste `smoke` programa uma interrupção SysTick de disparo único usando o prazo retornado pelo núcleo. Ao acordar, avança um relógio lógico de teste até esse prazo e verifica que uma leitura expira sem entrada nova e altera o framebuffer. Esse relógio lógico só é válido para o cenário controlado do teste: ele não acompanha o tempo transcorrido quando há outros despertares e não é um relógio monotônico de produção. O SysTick de 24 bits nesta frequência também limita a duração de cada disparo. O sistema real ainda precisará de relógio, temporizador e espera que atendam ao contrato da HAL.

Uma segunda prova usa SysTick periódico, contagem de interrupções, `CounterClock` e `Kernel::drive_once` para despertar repetidamente e expirar uma leitura após uma volta do contador de 32 bits. Ela também verifica que um prazo vencido não dorme e que um salto acima do limite torna o relógio indisponível. A saída inclui `AXIA: periodic clock and kernel deadline wake OK`. Esse contador não mede tempo com confiabilidade: interrupções mascaradas podem ser agrupadas e a contagem perde tempo. Não é um driver de relógio ou temporizador para o dispositivo real.

A mesma bancada testa `Timers` e `Kernel::drive_once_until` com tarefas periódica e única, prazo de telemetria, uma entrada gerada pela tarefa e instruções WFI. A cada espera, confere que a plataforma recebe o menor prazo disponível; também verifica o processamento da entrada e o redesenho na expiração da telemetria. A mensagem esperada é `AXIA: task and telemetry deadlines across WFI OK`. O cenário usa o mesmo relógio lógico da prova anterior e não estabelece garantias de tempo real nem valida um dispositivo físico.

Uma imagem separada testa a política de supervisão com o watchdog CMSDK da MPS2 emulada. Após oito alimentações autorizadas pela política, durante mais tempo que o intervalo de reset sem alimentação, um cenário deixa de reportar o progresso de um participante e outro trava deliberadamente a CPU com interrupções comuns mascaradas. O watchdog gera NMI e, sem reconhecimento, solicita reset; o teste confere via QMP os eventos `WATCHDOG` e `RESET` e verifica o novo boot. A contagem SysTick e os prazos são próprios da prova, não são uma medição de tempo confiável em todas as condições. Os registradores, relógio e comportamento usados seguem o [modelo de watchdog do QEMU](https://github.com/qemu/qemu/blob/v10.2.2/hw/watchdog/cmsdk-apb-watchdog.c) e o [modelo da máquina MPS2](https://github.com/qemu/qemu/blob/v10.2.2/hw/arm/mps2.c).

No Windows com QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-mps2-watchdog-smoke.ps1 -Distribution FedoraLinux-44`. Em Linux, compile `cargo build -p axia-boot --features watchdog-smoke --bin axia-qemu-mps2-watchdog --target thumbv7m-none-eabi --release` e rode `python3 scripts/qemu-mps2-watchdog-smoke.py target/thumbv7m-none-eabi/release/axia-qemu-mps2-watchdog`. Repita com `--features watchdog-hang` e acrescente `--hang` ao teste Python. A prova não integra esse watchdog ao painel `raspi0` nem identifica o dispositivo real.

Essa imagem mantém um registro de inicialização em `.uninit`, que o modelo QEMU MPS2 conserva entre resets. Sem confirmação de prontidão, duas reinicializações levam ao modo mínimo de recuperação e impedem que o teste reinicie repetidamente. A serial emulada aceita `r` nesse modo para autorizar exatamente uma tentativa, mantendo a contagem de falhas; comandos desconhecidos são ignorados e histórico inválido não pode ser liberado por esse comando. Se a tentativa falhar, a próxima inicialização retorna à recuperação. O canal é uma ferramenta de teste sem autenticação, não um mecanismo de acesso para o aparelho real.

`python3 scripts/qemu-mps2-recovery-smoke.py target/thumbv7m-none-eabi/release/axia-qemu-mps2-watchdog` verifica a entrada em recuperação, sua preservação após reset externo e o retorno após uma tentativa falha. A variante `--features watchdog-retry-success`, testada com `--retry-success`, confirma prontidão após oito alimentações supervisionadas na tentativa e verifica o boot normal após outro reset. Esse critério existe apenas na bancada: a plataforma real deverá definir suas próprias condições de estabilização e recuperação. O script PowerShell e o CI executam os cenários.

O registro usa versão e CRC, rejeita conteúdo inválido e mantém contagem saturada. Ele indica apenas inicializações que não foram confirmadas: não identifica a causa de reset nem detecta falhas após a confirmação. A bancada trata RAM toda zerada como primeira execução, uma hipótese específica do QEMU; perda ou corrupção que zere toda a área também pareceria uma primeira execução. O CRC não torna a escrita atômica e pode colidir. Retenção, inicialização confiável, escrita interrompida e comportamento após perda de energia exigem solução específica do hardware real.
