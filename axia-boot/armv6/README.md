# Bancada experimental ARMv6

Esta imagem `no_std` é exclusiva do QEMU `raspi0` (ARM1176/ARMv6). O mapa de RAM, a inicialização e o semihosting são da bancada; ela não é um firmware para o aparelho e não prova que o aparelho usa ARMv6. A imagem inicializa pilha e BSS, renderiza em um framebuffer em RAM, verifica navegação e exercita o cálculo de viagem. Não há display virtual conectado, interrupções ou drivers de hardware.

O alvo `armv6-none-eabi` exige `core` compilado a partir das fontes com nightly e `rust-src`. Com Rust nightly, `rust-src` e `qemu-system-arm` instalados, na raiz:

A mensagem `AXIA: ARMv6 counter external loss OK` verifica o limite nominal de amostragem e a retenção de uma falha informada à extensão de contador. Os valores são sintéticos e não comprovam comportamento de temporizador físico.

A bancada também usa tempos sintéticos para verificar a perda de continuidade do relógio da viagem e a retomada em outra época. A mensagem `AXIA: ARMv6 trip clock discontinuity OK` não demonstra detecção de falhas em um relógio físico.

`AXIA: ARMv6 trip clock regression latched OK` verifica com horários sintéticos que uma regressão bloqueia a viagem até a plataforma estabelecer outra época.

`AXIA: ARMv6 trip large interval OK` verifica aritmeticamente um intervalo extremo sintético que antes excedia um produto intermediário, sem representar duração real de viagem.

`AXIA: ARMv6 timer clock fault latched OK` verifica que uma regressão sintética impede também a consulta de prazos de temporizadores. Não é uma falha injetada no relógio físico.

A mensagem `AXIA: ARMv6 retry recovery latch OK` confirma em memória que uma tentativa de recuperação interrompida retorna à recuperação mesmo se o limite de falhas aumentar. A verificação não usa armazenamento retido físico.

`AXIA: ARMv6 legacy retry migration OK` confirma que um registro versão 2 ambíguo com falhas anteriores exige recuperação, mesmo com o limite aumentado.

`AXIA: ARMv6 dashboard clip preservation OK` verifica que o painel devolve o recorte anterior após a renderização e permite um desenho posterior no framebuffer de teste.

`AXIA: ARMv6 affine touch and swipe OK` verifica três pontos de calibração sintéticos com inclinação, a rejeição de um ponto fora da área e um gesto de navegação. A prova não identifica nem calibra o touchscreen do dispositivo.

`AXIA: ARMv6 affine touch verification OK` compara um ponto independente sintético com duas tolerâncias, aceitando uma e rejeitando a outra; não define uma tolerância para o aparelho.

`AXIA: ARMv6 button stabilization OK` verifica uma sequência sintética de oscilações e perda de sinal em uma entrada digital. A prova não lê um pino físico nem define tempos de estabilização para o aparelho.

```sh
cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-armv6 --target armv6-none-eabi --release
timeout 60s qemu-system-arm -M raspi0 -nographic -semihosting-config enable=on,target=native -kernel target/armv6-none-eabi/release/axia-qemu-armv6
```

Espera-se `AXIA: ARMv6 clipped primitives OK`, `AXIA: ARMv6 touch mapping OK`, `AXIA: ARMv6 invalid calendar rejected`, `AXIA: ARMv6 counter wrap and expiry OK`, `AXIA: ARMv6 bounded timers OK`, `AXIA: ARMv6 QEMU timer expiry OK`, `AXIA: ARMv6 boot OK; BSS OK; render OK; navigation OK; trip OK` e saída bem-sucedida. No Windows com QEMU no WSL, use `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-armv6-smoke.ps1 -Distribution FedoraLinux-44`; omita `-Distribution` para usar a distribuição padrão. Semihosting pode conceder acesso ao hospedeiro e deve ser usado apenas com imagens confiáveis.

O teste também exercita seleção de fontes e espera a mensagem `AXIA: ARMv6 source selection OK`. O teste de expiração lê a parte baixa do contador do temporizador emulado na `raspi0`, converte seus ticks de 1 MHz com `CounterClock` e verifica o prazo e o redesenho do núcleo. O modelo é descrito na [documentação da máquina Raspberry Pi do QEMU](https://www.qemu.org/docs/master/system/arm/raspi.html) e no [código do temporizador do QEMU](https://github.com/qemu/qemu/blob/master/hw/timer/bcm2835_systmr.c). A consulta é ativa, com interrupções desativadas; não há implementação de espera, despertar ou garantias de tempo real. O limite externo de execução restringe o experimento, mas a extensão do contador exige que a plataforma evite intervalos que possam esconder voltas completas. O endereço e a frequência usados aqui não descrevem o aparelho.

A prova também confirma que uma data impossível na fonte prioritária permite selecionar uma reserva com captura mais recente e que uma nova captura válida recupera a fonte principal. A mensagem esperada é `AXIA: ARMv6 calendar source fallback OK`; não há relógio civil físico nesta bancada.

A mensagem `AXIA: ARMv6 telemetry deadline overflow OK` confirma com tempos sintéticos que um prazo além do intervalo representável não é confundido com o último instante do relógio; a perda do relógio ainda invalida a leitura. O teste não simula a exaustão de um temporizador físico.

A prova ARMv6 também desenha retângulos arredondados, bordas e uma máscara alfa em RGB565 e confere os pixels resultantes; a mensagem é `AXIA: ARMv6 rounded primitives and mask OK`. Essa prova usa somente memória, sem um driver físico de display.

O teste também invalida o conteúdo do framebuffer em RAM e verifica que o núcleo reconstrói a tela selecionada; a mensagem é `AXIA: ARMv6 framebuffer invalidation OK`. Não há troca física de buffers ou DMA nessa prova.

A mesma bancada testa a política cooperativa de supervisão do núcleo com dois participantes e o relógio emulado: verifica permissão após progresso de ambos e falha retida quando um deles para. A mensagem esperada é `AXIA: ARMv6 watchdog policy OK`. Não há watchdog de hardware nessa prova. Uma plataforma deverá escolher participantes e prazos, confirmar progresso real, combinar o prazo de supervisão com a espera e configurar e alimentar seu próprio watchdog independente imediatamente após obter a permissão. A política não substitui isolamento de falhas, validação dos prazos ou uma estratégia de recuperação do dispositivo.

O alvo e a construção de `core` são experimentais: atualizações do compilador podem exigir adaptações. O teste não valida o boot, a MMU, os periféricos ou o comportamento elétrico do aparelho real.

A saída inclui `AXIA: ARMv6 observed stack: ... bytes`, obtida por marcação da pilha e leitura do ponteiro ao fim do teste. É uma observação dos caminhos executados, sujeita a marcas iguais ao padrão, regiões reservadas sem escrita e trabalho posterior à leitura; não é limite máximo nem detecção completa de estouro.

## Bancada de interrupções ARMv6

Uma imagem separada instala a tabela de vetores e uma pilha de IRQ, habilita o comparador do temporizador emulado e executa um tratador real. O teste verifica despertar após programar o temporizador, inclusive com a interrupção já pendente antes de `WFI`, publicação e saturação de uma fila limitada e preservação de `r0` a `r12` no retorno da IRQ. Os acessos compartilhados usam IRQ mascarada em um único núcleo; não há aninhamento, SMP ou garantia de tempo real. Exceções inesperadas param a imagem e são detectadas pelo timeout externo. A bancada gráfica usa tratadores próprios para serial e temporizador.

```sh
cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-irq --bin axia-qemu-raspi-irq --target armv6-none-eabi --release
timeout 60s qemu-system-arm -M raspi0 -nographic -semihosting-config enable=on,target=native -kernel target/armv6-none-eabi/release/axia-qemu-raspi-irq
```

No Windows com QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-armv6-irq-smoke.ps1 -Distribution FedoraLinux-44`. Os endereços e o tratamento são específicos do QEMU e não indicam compatibilidade com o aparelho. A tabela de vetores e o modelo de exceções seguem o [manual técnico ARM1176JZF-S](https://www.scs.stanford.edu/~zyedidia/docs/arm/arm1176.pdf); o temporizador é o [modelo do QEMU](https://github.com/qemu/qemu/blob/master/hw/timer/bcm2835_systmr.c).

## Bancada de checkpoints

Outra imagem executa o protocolo de viagem `no_std` e se comunica por serial com um serviço de teste no Linux. O serviço cria dois arquivos em um diretório temporário e só responde com sucesso à sincronização após `fsync` no arquivo e no diretório. O teste reinicia o QEMU e verifica restauração conservadora, corrupção de um slot, escrita parcial e falhas de leitura e sincronização. Também verifica que uma gravação incerta é repetida e que checkpoints iguais não geram novas escritas. O diretório de teste é removido ao final.

```sh
cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-storage --bin axia-qemu-raspi-storage --target armv6-none-eabi --release
python3 scripts/qemu-armv6-storage-smoke.py target/armv6-none-eabi/release/axia-qemu-raspi-storage
```

No Windows com Python e QEMU no WSL, execute `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-armv6-storage-smoke.ps1 -Distribution FedoraLinux-44`. A serial e os arquivos são uma bancada de teste, não um driver de armazenamento. O teste não simula perda de energia física nem prova a durabilidade ou o isolamento dos slots no dispositivo real; a variante gráfica padrão continua volátil.

## Painel com checkpoints experimentais

A variante `qemu-display-storage` conecta o painel a um serviço de testes pela serial auxiliar do QEMU; a serial principal continua recebendo navegação. A interface abre enquanto a viagem é carregada, e o reset solicitado durante a carga prevalece sobre o estado anterior. Ela salva periodicamente, restaura com continuidade desconhecida e coloca o reset na frente dos próximos checkpoints, confirmando-o após gravar e sincronizar os dois slots. Falhas e falta de redundância colocam o estado em aviso; uma leitura inicial com erro desativa gravações e preserva os arquivos. O teste cobre resposta atrasada com navegação e reset, timeout, falha de sync e nova tentativa, reinício, corrupção de cada cópia do reset, reparo de um slot e corrupção dos dois slots. Antes da confirmação completa, uma interrupção ainda pode deixar uma cópia da viagem anterior.

```sh
cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-display-storage --bin axia-qemu-raspi-display --target armv6-none-eabi --release
python3 scripts/qemu-raspi-persistent-smoke.py target/armv6-none-eabi/release/axia-qemu-raspi-display
```

No Windows, use `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-raspi-persistent-smoke.ps1 -Distribution FedoraLinux-44`. O serviço usa somente arquivos temporários; este caminho é experimental e separado da imagem gráfica padrão. Leituras e gravações avançam em etapas, mas o modelo de UART do QEMU pode bloquear dentro de uma transmissão. Não há garantia de latência ou tempo real. Nenhum desses testes valida armazenamento do aparelho.

A prova de persistência interrompe o processo QEMU enquanto o serviço segura a confirmação de sincronização do reset e corrompe o slot pendente. Quando a interrupção ocorre antes da primeira sincronização confirmada, o cenário verifica que a viagem anterior pode reaparecer; depois da primeira confirmação, verifica que a cópia sincronizada do reset é recuperada. Os arquivos do hospedeiro não simulam perda física de energia, e antes da confirmação completa o resultado geral permanece incerto.

## Demonstração gráfica no QEMU

Uma imagem separada usa o framebuffer e a serial emulados de `raspi0` para apresentar as três telas com velocidade e rotação simuladas variáveis. O contador virtual de 64 bits alimenta os horários de captura e a validade das amostras; o comparador do temporizador acorda o ciclo do núcleo para atualizações periódicas. Os tratadores de IRQ reconhecem o temporizador e colocam bytes da serial em uma fila limitada de 64 posições. A checagem final e `WFI` usam uma seção crítica; interrupções pendentes acordam o QEMU e são tratadas ao restaurar a máscara. Perdas de entrada são reportadas pela saída de diagnóstico `AXIA: QEMU UART input lost`. A solução é específica do QEMU, não oferece garantia de tempo real e não é firmware para o aparelho. Os dispositivos e protocolos são os do [modelo de framebuffer do QEMU](https://github.com/qemu/qemu/blob/master/hw/display/bcm2835_fb.c), do [temporizador](https://github.com/qemu/qemu/blob/master/hw/timer/bcm2835_systmr.c), do [modelo de CPU](https://github.com/qemu/qemu/blob/master/target/arm/cpu.c) e da [máquina Raspberry Pi emulada](https://www.qemu.org/docs/master/system/arm/raspi.html).

```sh
cargo +nightly build -Z build-std=core -p axia-boot-armv6 --features qemu-display --bin axia-qemu-raspi-display --target armv6-none-eabi --release
qemu-system-arm -M raspi0 -display gtk -serial stdio -semihosting-config enable=on,target=native -kernel target/armv6-none-eabi/release/axia-qemu-raspi-display
```

A janela exige QEMU compilado com o backend gráfico escolhido e um ambiente gráfico disponível. No terminal que executa o QEMU, digite `1`, `2` ou `3` para selecionar uma tela, `[` e `]` para navegar, `n` para alternar o tema, `s` para interromper ou retomar a publicação de dados e `r` para reiniciar a viagem. Use `f` para desligar ou recuperar a fonte principal de velocidade, `b` para fazer o mesmo com a reserva sintética e `i` para alternar uma leitura principal fora da faixa de demonstração. O estado degradado é indicado quando alguma fonte está desligada ou a principal está inválida. Essa entrada serial não simula toque. A viagem usa a velocidade selecionada, existe apenas na memória e perde a qualidade da distância quando as fontes ficam indisponíveis ou a lacuna entre amostras ultrapassa três segundos. Dados sem atualização expiram após cinco segundos; esses limites não são calibração para sensores reais.

O comando `k` alterna a paleta de contraste reforçado. Ela é comum aos modos dia e noite, e o tema escolhido é restaurado ao desativá-la. A prova gráfica em Rust compara o título nas paletas e verifica o retorno ao tema noturno; isso não valida legibilidade ou brilho em hardware real.

Na variante `qemu-display-probe`, o comando serial `p` interrompe a apresentação simulada e outro `p` a libera. O painel continua processando entrada e telemetria e repete a apresentação após 500 ms. A prova gráfica verifica a imagem antes e depois da recuperação, inclusive com a supervisão ativa; a interrupção é injetada antes da cópia para o vídeo emulado e não descreve um display físico.

O comando serial `v` alterna o viewport completo e uma prévia com margens. A mudança é aplicada no laço principal após a entrada acordar a bancada; tela, tema e telemetria são preservados. A prova gráfica com `--probe` captura a área reduzida, navega e confirma a restauração da imagem original. Essa geometria é apenas demonstrativa.

A viagem do painel usa também o prazo da velocidade selecionada: se o processamento ultrapassar esse limite, o intervalo sem cobertura não é integrado à distância. Os prazos das fontes são parâmetros sintéticos da bancada.

O painel considera a velocidade obrigatória como política de demonstração, independentemente do estado fornecido pela fonte. A imagem `qemu-display-probe` aceita `g` para suspender e retomar apenas as atualizações sintéticas de velocidade, mantendo a fonte de estado ativa. A prova em Rust abaixo verifica por captura que a expiração provoca alerta mesmo quando o estado recebido é normal, permite navegação e volta ao normal após a recuperação:

Perdas na fila serial ou erros de recepção também ativam o alerta local até o reinício da bancada, mesmo após novas atualizações de telemetria. Os comandos perdidos não são recuperados e o contador não é persistente. A prova injeta uma perda, verifica o alerta e confirma que a navegação continua funcionando. Essa política é limitada à serial emulada do QEMU.

```sh
rustc --edition 2021 -D warnings scripts/qemu-required-speed-smoke.rs -o /tmp/axia-required-speed-smoke
/tmp/axia-required-speed-smoke target/armv6-none-eabi/release/axia-qemu-raspi-display
```

Compile antes a imagem `qemu-display-probe`, como na prova gráfica. O teste usa sockets Unix e QEMU no host; não define quais campos são obrigatórios no aparelho.

A mesma prova em Rust também ativa o contraste reforçado, reduz o viewport, navega para a tela de motor e retorna. Ela compara capturas integrais para confirmar o retorno à tela anterior e a restauração do viewport e contraste. As comparações usam dados estáticos sintéticos e não comprovam legibilidade no display físico.

Na variante persistente, a prova também alterna o viewport enquanto uma confirmação de armazenamento está retida, antes de continuar a navegação e o reset. Isso verifica que essas ações são processadas durante a espera cooperativa, sem estabelecer um limite de latência no hardware real.

Para verificar sem janela, execute `python3 scripts/qemu-raspi-display-smoke.py target/armv6-none-eabi/release/axia-qemu-raspi-display`; o teste envia comandos seriais e usa o monitor do QEMU para capturar e comparar as telas e os temas. Passe `--save arquivo.ppm` para guardar a tela inicial sem sobrescrever outro arquivo. No Windows com QEMU e Python no WSL, use `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-raspi-display-smoke.ps1 -Distribution FedoraLinux-44`; omita `-Distribution` para usar a distribuição padrão.

A primeira apresentação copia o framebuffer completo; atualizações posteriores copiam apenas a região redesenhada. O teste exercita recorte nos cantos e cópias com início e fim ímpares, comparando diretamente a memória de vídeo. Essa otimização é da bancada QEMU e não representa medição de desempenho no dispositivo físico.

O teste do PowerShell e o CI compilam com `qemu-display-probe` e passam `--probe` ao script Python. Esse modo mantém os valores fixos durante a comparação das telas e injeta interrupções de serial e temporizador pendentes antes de `WFI`. Verifica os tratadores, o processamento de comandos acumulados e a indicação de saturação; depois ativa a telemetria variável, verifica a troca entre as duas fontes de velocidade, interrompe a publicação até expirar e verifica retomada, lacuna da viagem e reinício. Também injeta velocidade inválida, verifica a continuidade com reserva, a ausência de valor na tela quando ela falha e a recuperação. Para executar a mesma prova manualmente, substitua `qemu-display` por `qemu-display-probe` no comando de build e acrescente `--probe` ao comando Python. A imagem normal não reconhece os comandos específicos da prova.

A imagem gráfica também instala tratadores fatais com pilha dedicada para exceções inesperadas. Eles registram o tipo, o LR bruto da exceção e o CPSR salvo; para abort de dados, registram o status e o endereço reportados pela CPU. O LR é o valor fornecido pela arquitetura, não necessariamente o endereço da instrução que falhou. Reset e vetor reservado não fornecem contexto válido. A saída depende do semihosting do QEMU e a execução permanece parada; falhas antes da instalação dos vetores, falhas aninhadas e recuperação não são cobertas. Os registradores e o modelo seguem o [manual ARM1176JZF-S](https://www.scs.stanford.edu/~zyedidia/docs/arm/arm1176.pdf).

Com a imagem `qemu-display-probe`, `python3 scripts/qemu-raspi-fault-smoke.py target/armv6-none-eabi/release/axia-qemu-raspi-display` provoca uma instrução indefinida e um acesso desalinhado, confere a parada e verifica o diagnóstico após reset da mesma máquina QEMU. Outra instância inicializa um registro corrompido e verifica que ele é informado sem impedir o boot. A área de RAM preserva apenas o último evento e não é apagada após leitura; uma nova exceção o substitui. RAM zerada é tratada como vazia apenas nesta bancada, inclusive quando uma primeira escrita interrompida for indistinguível de uma área nova. O teste do PowerShell e o CI também executam essa prova; os comandos de injeção existem somente na imagem de teste. A retenção e a ordenação após perda de energia não foram demonstradas no aparelho físico.

A imagem de prova também preenche as pilhas de execução, IRQ e exceção com uma marca. O teste gráfico captura as pilhas de execução e IRQ após exercitar o painel; o teste de falhas captura as três enquanto o tratador está parado. É necessário `nm` do binutils no ambiente que executa o QEMU. A saída informa a distância entre a primeira palavra alterada e o topo da região, apenas para os cenários testados; ela não captura reservas de pilha que nunca foram escritas e não define o uso máximo do aparelho.

O painel usa também a política de supervisão com prazos experimentais para a conclusão do ciclo do núcleo e o despacho de um temporizador periódico separado da telemetria. Os prazos entram na espera do painel; a perda dos relatos do temporizador desativa novas permissões simuladas e sinaliza alerta na interface, sem interromper a navegação. Não há alimentação ou reinício por watchdog nessa bancada, e um travamento de toda a CPU não pode ser detectado por esse mesmo software. A prova em Rust exige a imagem `qemu-display-probe`: compile com `rustc --edition 2021 -D warnings scripts/qemu-raspi-supervisor-smoke.rs -o /tmp/axia-supervisor-smoke` e execute `/tmp/axia-supervisor-smoke target/armv6-none-eabi/release/axia-qemu-raspi-display`; verifica permissões mesmo com telemetria pausada, omite o relato do temporizador e confirma o indicador de alerta e a continuidade da entrada. O teste PowerShell e o CI executam essa prova.

Ao detectar perda do relógio durante a leitura ou espera, o painel entra em modo degradado: apresenta telemetria indisponível, deixa de despachar temporizadores e supervisão e mantém navegação, tema, contraste e viewport. A variante persistente bloqueia o transporte; comandos de reset da viagem e das fontes são ignorados. Não há retomada automática da época. Somente na imagem de prova sem armazenamento, o comando `y` solicita uma nova época sintética: a entrada anterior é descartada, fontes e núcleo são reiniciados, temporizadores e supervisão são recriados e a viagem mantém a indicação de continuidade perdida. O emissor de teste espera a confirmação antes de enviar novos comandos; isso não garante separação de produtores reais. A imagem com armazenamento ignora o comando e permanece degradada. A prova `qemu-required-speed-smoke.rs` injeta essa perda, força uma IRQ serial pendente imediatamente antes de WFI e verifica repouso, navegação e capturas com contraste e viewport alterados. Para testar respostas atrasadas de armazenamento, compile a imagem com `--features qemu-display-probe,qemu-display-storage` e execute:

```sh
rustc --edition 2021 -D warnings scripts/qemu-clock-fault-storage.rs -o /tmp/axia-clock-fault-storage
/tmp/axia-clock-fault-storage target/armv6-none-eabi/release/axia-qemu-raspi-display
```

O serviço desta prova em Rust é sintético e mantém os slots em memória; ela segura uma leitura ou sincronização, perde o relógio e libera a resposta depois. O teste não comprova durabilidade física nem uma política para o dispositivo real.

Na versão QEMU 10.2.2, usada nesta bancada, o [modelo de gerenciamento de energia](https://github.com/qemu/qemu/blob/v10.2.2/hw/misc/bcm2835_powermgt.c) armazena o valor escrito em `WDOG` sem contar o tempo; modelos posteriores podem diferir. A prova de reset independente do projeto usa outra máquina, MPS2/Cortex-M3, conforme o [README da bancada](../README.md).

O painel `raspi0` também registra a fase do boot em uma área reservada da RAM do QEMU. Após duas inicializações não confirmadas, apresenta uma tela de recuperação. Nessa tela, o comando serial de teste `r` autoriza uma única tentativa; se ela for interrompida, a próxima inicialização volta à recuperação. A bancada confirma prontidão após o primeiro desenho e três permissões da supervisão, e só então limpa a contagem. Histórico inválido apresenta recuperação sem habilitar a tentativa. Esse critério, a serial sem autenticação e a área de RAM são próprios do experimento, não uma política para o aparelho.

`python3 scripts/qemu-raspi-recovery-smoke.py target/armv6-none-eabi/release/axia-qemu-raspi-display` exige a imagem `qemu-display-probe` e verifica resets, apresentação da tela, tentativa interrompida, confirmação, navegação e recusa de histórico corrompido. A opção `--stall` verifica que a perda de progresso antes da confirmação permanece registrada. O script PowerShell e o CI executam ambas as provas. A RAM é preservada pelo reset do QEMU, mas não há evidência de preservação após desligamento real. A área toda zerada é tratada como início novo apenas nessa bancada; corrupção que produza todos os zeros é indistinguível de início novo. O CRC detecta muitos erros, mas não torna a gravação atômica nem elimina colisões.

Para verificar a migração do histórico versão 2 no painel, compile a imagem `qemu-display-probe` e execute no host Unix:

```sh
rustc --edition 2021 -D warnings scripts/qemu-legacy-boot-smoke.rs -o /tmp/axia-legacy-boot-smoke
/tmp/axia-legacy-boot-smoke target/armv6-none-eabi/release/axia-qemu-raspi-display
```

A prova em Rust carrega registros de teste na RAM pelo QEMU: um boot ambíguo exige autorização de recuperação, enquanto um boot sem falhas anteriores segue normalmente. O CI também executa a prova. O carregador e a RAM pertencem à emulação, sem demonstrar migração em armazenamento físico.

Para exercitar repetidamente o painel de prova, compile a ferramenta com `rustc --edition 2021 -D warnings scripts/qemu-raspi-soak.rs -o /tmp/axia-soak` e execute `/tmp/axia-soak target/armv6-none-eabi/release/axia-qemu-raspi-display --duration 60` com a imagem `qemu-display-probe`. O wrapper PowerShell também requer `rustc` no WSL. No Windows com QEMU no WSL, use `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\qemu-raspi-soak.ps1 -Distribution FedoraLinux-44 -Duration 60`. A duração mínima é de 15 segundos; ela mede a fase repetitiva, além da preparação e da verificação inicial de expiração, e o teste completa o ciclo em andamento. Ele verifica expiração e retorno da velocidade, repete navegação pelas três telas, alternância de tema, perda e recuperação de fontes, injeção de velocidade inválida e reset da viagem, compara títulos capturados e mudanças visíveis da velocidade, e exige progresso de telemetria e supervisão sem perda de entrada. A saída informa ciclos, comandos, atualizações e tempos observados pelo hospedeiro. O CI executa 20 segundos; os valores incluem QEMU, sistema hospedeiro e comunicação e não representam tempo real ou desempenho do aparelho. A prova não substitui execução longa ou testes no hardware físico.
