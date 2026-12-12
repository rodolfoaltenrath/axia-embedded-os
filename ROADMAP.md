# Roadmap do Axia Embedded OS

Este documento descreve o estado verificável do projeto e as entregas previstas. O GP-430 ainda não foi identificado fisicamente; especificações de memória, processador e tela são provisórias. Nenhuma etapa de gravação de firmware ou comunicação com o veículo está autorizada por este roadmap.

Legenda: **Entregue** — implementado e verificado no escopo indicado; **Em andamento** — trabalho iniciado, ainda sem todos os critérios; **Planejado** — depende de implementação ou validação; **Dependente do hardware** — requer evidências do aparelho ou veículo.

## 1. Fundação e ferramentas

- **Entregue:** workspace Rust com núcleo, HAL, renderização, interface, telemetria, simulador e boot experimental separados; crates de execução do núcleo usam `no_std`.
- **Entregue:** testes automatizados, `cargo fmt`, `check` e Clippy; teste de boot reproduzível no QEMU Cortex-M3.
- **Em andamento:** ampliar a cobertura das plataformas bare metal e automatizar as verificações de todos os alvos suportados.
- **Entregue:** workflow de CI para Windows e bancadas ARM no QEMU. A [execução 31](https://github.com/rodolfoaltenrath/axia-embedded-os/actions/runs/48865705658), no commit `697c592`, passou nos três jobs após corrigir divergência de Clippy e a dependência desnecessária de ROM de rede no QEMU ARMv7.
- **Em andamento:** o workflow também configura testes nativos no Linux, incluindo os testes Unix de bloqueio do armazenamento, e exige `Cargo.lock` nas verificações e compilações; a nova matriz ainda depende de execução no CI. O lockfile fixa dependências do workspace, não a versão das ferramentas ou a reprodutibilidade binária.
- **Entregue:** relatório reproduzível de seções ELF das três bancadas e verificações de alinhamento e limites das imagens ARMv6 e ARMv7-A.
- **Entregue:** observação da profundidade de pilha nas bancadas QEMU ARMv6 e ARMv7-A por preenchimento e leitura do ponteiro; valores limitados aos cenários executados.
- **Planejado:** versões mínimas de ferramentas, builds reproduzíveis, medição de uso máximo de pilha e consumo de memória no dispositivo.

## 2. Núcleo e inicialização

- **Entregue:** núcleo síncrono com processamento limitado de eventos, política de validade de telemetria e apresentação de framebuffer; FIFO limitada na HAL.
- **Entregue:** imagem de teste QEMU MPS2/Cortex-M3 inicializa, renderiza em RAM e testa interrupção e expiração de dados; o framebuffer não é exibido pelo QEMU.
- **Entregue:** bancada QEMU `virt` Cortex-A15/ARMv7-A inicializa o núcleo, verifica BSS, renderiza em RAM e testa navegação. É independente do aparelho real.
- **Entregue:** bancada experimental QEMU `raspi0` ARM1176/ARMv6 compila com nightly e executa inicialização, renderização em RAM, navegação e cálculo de viagem. Não demonstra compatibilidade com o GP-430.
- **Entregue:** bancada ARMv6 separada instala tabela de exceções e pilha de IRQ, trata interrupções do temporizador emulado e entrega eventos a uma FIFO limitada; verifica despertar com IRQ pendente, preservação de registradores e saturação da fila. Essa bancada não substitui a inicialização ou os tratadores do aparelho real.
- **Entregue:** imagem de demonstração ARMv6 configura o framebuffer emulado do QEMU `raspi0`, apresenta as três telas com telemetria simulada variável e recebe navegação e troca de tema por serial emulada; testes capturam e comparam as telas. Não há driver para o GP-430.
- **Entregue:** na demonstração `raspi0`, tratadores de IRQ recebem a serial em FIFO limitada e reconhecem o temporizador; o laço usa seção crítica para verificar trabalho e entrar em `WFI`, e reporta perda de entrada. Testes cobrem IRQ pendente antes da espera, fila acima do limite de uma iteração e saturação. O comportamento é validado somente nessa bancada QEMU.
- **Entregue:** a imagem gráfica QEMU identifica exceções fatais, usa pilha dedicada e informa o LR da exceção e o CPSR salvo; no abort de dados também informa os registradores de endereço e status. Testes provocam instrução indefinida e erro de alinhamento e verificam os diagnósticos e a parada. Depende de semihosting e não implementa recuperação ou diagnóstico persistente.
- **Entregue:** a demonstração gráfica usa o contador virtual de 64 bits e temporizador emulado para amostras periódicas e validade de telemetria, combinando os prazos no ciclo do núcleo; o teste confirma atualizações visíveis e uma IRQ do temporizador pendente antes de `WFI`. Não há garantia de tempo real nem suporte a temporizadores do aparelho real.
- **Entregue:** a demonstração gráfica calcula viagem a partir da velocidade simulada e permite interromper e retomar a fonte ou reiniciar a viagem; teste no QEMU verifica expiração visual, retomada e qualidade conservadora após lacuna. O estado é volátil e os parâmetros são experimentais.
- **Entregue:** contrato de espera por trabalho e prazo de telemetria, laço de execução por iteração e testes de despertar e expiração com SysTick periódico na bancada Cortex-M3; a espera atômica é responsabilidade da plataforma e o contador de interrupções é apenas experimental.
- **Entregue:** contadores limitados de iterações, entradas, telemetria, renderização, apresentação e espera, incluindo falhas; consulta no simulador e teste na bancada ARMv6.
- **Entregue:** alerta local do núcleo compõe falhas da plataforma com o estado da telemetria sem modificar seus horários nem substituir um estado indisponível; mudanças provocam redesenho mesmo sem uma nova amostra. Simulador e painel QEMU aplicam o alerta a falhas de persistência; a bancada também o usa para supervisão.
- **Entregue:** extensão aritmética `no_std` de contador crescente com retorno ao zero, conversão fracionária para milissegundos e falhas explícitas; testada com telemetria no QEMU ARMv6 e no laço de espera Cortex-M3.
- **Entregue:** bancada ARMv6 lê o contador livre emulado do QEMU e verifica prazo, expiração e redesenho da telemetria com interrupções desativadas; a espera é por consulta ativa e não constitui driver ou validação para o aparelho real.
- **Entregue:** tabela limitada de temporizadores `no_std`, únicos ou periódicos, com cancelamento, detecção de regressão do relógio e agrupamento de períodos perdidos; usada no simulador e testada no QEMU ARMv6. O núcleo pode combinar seu próximo prazo com o da telemetria ao esperar.
- **Entregue:** política cooperativa `no_std` de supervisão com participantes e prazos configuráveis: uma permissão de alimentação exige progresso de todos desde a anterior; falhas de prazo e relógio ficam retidas. Testes cobrem a integração do prazo com a espera do núcleo e a bancada ARMv6 exercita a política com o relógio emulado. A política não alimenta watchdog físico nem detecta relatos incorretos de progresso.
- **Entregue:** painel QEMU supervisiona a conclusão do ciclo do núcleo e o despacho de um temporizador periódico, combinando os prazos de supervisão com a espera. Teste interrompe os relatos do temporizador, verifica alerta visual, fim das permissões simuladas e continuidade da navegação. Falhas do relógio podem interromper o painel; alimentação e reinício independentes dependem de watchdog de hardware e não são emulados nessa prova.
- **Entregue:** bancada separada QEMU MPS2/Cortex-M3 conecta a política ao watchdog CMSDK emulado. Após alimentação durante operação saudável, testes provocam perda de progresso de participante ou travamento da CPU; o monitor QMP confirma evento de watchdog, reset e novo boot. Esse modelo é exclusivo da MPS2 e não é o watchdog do GP-430 nem o do painel `raspi0`.
- **Entregue:** histórico `no_std` de inicializações incompletas com versão, CRC, contagem saturada e transição explícita de prontidão; a bancada MPS2 o mantém em RAM retida e entra em modo mínimo após dois boots sem prontidão. O teste provoca dois resets do watchdog e um reset externo e verifica que o modo permanece ativo. A integridade da RAM, detecção de energia perdida e política real de recuperação continuam dependentes do dispositivo.
- **Entregue:** modo mínimo da bancada MPS2 aceita uma tentativa explícita pela serial emulada, preserva a contagem e volta à recuperação se a tentativa falhar. Uma variante verifica sucesso após estabilização simulada, grava prontidão e volta ao boot normal após reset. O formato de histórico lê registros da versão anterior; o comando é exclusivo da bancada e não define acesso ou critérios de recuperação do aparelho real.
- **Entregue:** painel `raspi0` integra o histórico de boot a uma tela gráfica de recuperação, permite uma tentativa pela serial emulada e confirma prontidão após três ciclos supervisionados. Teste com resets do QEMU verifica falhas repetidas, tentativa interrompida, confirmação e retorno à navegação. A retenção em RAM e a serial são da bancada; não há garantia de persistência ou recuperação no aparelho real.
- **Entregue:** bancada Cortex-M3 exercita espera com prazos de tarefas e de telemetria, disparo periódico e único, entrada gerada por tarefa e expiração com redesenho; usa relógio lógico de teste e não comprova tempo real.
- **Planejado:** inicialização e interrupções por plataforma, relógio monotônico e temporizadores gerais, além de validação de condições de corrida em cada implementação real.
- **Planejado:** definir tratamento de falhas, limites de pilha/memória, diagnósticos persistentes, watchdog e política de recuperação conforme requisitos reais; avaliar necessidade de escalonador antes de implementá-lo.
- **Dependente do hardware:** boot real, mapa de memória, MMU/cache e adaptação específica ao processador, somente após identificação documentada.

## 3. Gráficos, interface e simulador

- **Entregue:** framebuffer RGB565/XRGB8888, stride, clipping, composição alfa, fonte incorporada, viewport, redesenho por região e três telas com navegação por teclado e arrasto.
- **Entregue:** preenchimento de retângulos por linhas, com cor codificada uma vez, e composição direta das máscaras de fonte na escala nativa; testes comparam os resultados às implementações por pixel, incluindo recorte e padding. Há benchmark de preenchimento no computador de desenvolvimento; desempenho no dispositivo físico ainda não foi medido.
- **Entregue:** região redesenhada é transmitida à plataforma; falhas de apresentação preservam e unem as áreas pendentes. A bancada gráfica QEMU copia apenas a região afetada para RGB565 e verifica limites ímpares e recorte; o simulador atualiza a conversão da região e continua apresentando o quadro inteiro à janela.
- **Entregue:** linhas e círculos limitados à região visível, com aritmética segura para coordenadas extremas e comparação com referências geométricas.
- **Entregue:** retângulos preenchidos ou com borda e cantos arredondados, com raio limitado e clipping; composição de ícones por máscara alfa de 8 bits com stride validado antes de alterar o framebuffer. A interface de recuperação usa cantos arredondados; testes verificam rasterização, transparência, limites e execução ARMv6 no QEMU.
- **Entregue:** operações de preenchimento alfa, formas arredondadas, máscaras e círculos encerram sem percorrer linhas quando a interseção visível é vazia; a validação das máscaras continua ocorrendo antes do descarte. Teste cobre framebuffer vazio de altura extrema e máscara inválida.
- **Entregue:** indicadores numéricos limitados à própria área, com redução de fonte ou marcador quando necessário; testes comparam atualização parcial e redesenho completo para cada campo e tela.
- **Entregue:** fonte incorporada com conjuntos de glifos por tamanho, reduzindo dados sem alterar as imagens de referência testadas das três telas; os testes conferem os caracteres necessários e as imagens produzidas.
- **Entregue:** exportação sem janela das três telas em BMP com dados fixos, para inspeção visual, sem substituir arquivos existentes.
- **Entregue:** transformação de viewport compartilhada entre renderização e invalidação, com recorte e testes para geometrias fora da tela e extremos de coordenadas.
- **Entregue:** modos diurno e noturno e simulador desktop com fonte de dados explicitamente simulada.
- **Entregue:** controles do simulador para interromper e recuperar independentemente velocidade, dados de motor e relógio, exercitando a resposta a leituras indisponíveis.
- **Entregue:** simulador usa uma única época monotônica para viagem, temporizadores e validade; a plataforma preserva os horários originais da amostra e um teste verifica a expiração de dados entregues com atraso.
- **Entregue:** mapeamento linear `no_std` de coordenadas de toque, com troca/inversão de eixos e rejeição de pontos fora da calibração; caminho usado pelo mouse no simulador e testado no QEMU ARMv6.
- **Entregue:** reconhecimento `no_std` de arrasto cancela a interação ao perder a posição, o foco ou a área original e exige soltar antes de aceitar outro gesto; usado pelo simulador e exercitado no QEMU ARMv6 com entrada simulada. A fila do simulador mantém os comandos aceitos em ordem e contabiliza os descartados quando lota, sem encerrar a aplicação.
- **Em andamento:** ampliar a correção de clipping, composição e atualizações parciais; comparar visualmente com as referências e validar a legibilidade.
- **Planejado:** primitivas e componentes restantes, ampliar os cenários de comparação visual, medição de desempenho e recursos de acessibilidade pertinentes ao display.
- **Dependente do hardware:** validar a área visível na moldura, o display, a retroiluminação e a entrada física/touch.

## 4. Telemetria e viagem

- **Entregue:** leituras inicialmente indisponíveis; qualidade e expiração por campo; proteção contra horários ausentes, futuros e fora de ordem; simulação de dados.
- **Entregue:** validação de data e hora civil, incluindo anos bissextos, antes da exibição; amostras corrigidas precisam de um novo horário de aquisição.
- **Entregue:** a composição por fontes verifica também o calendário antes da seleção, permitindo usar uma reserva válida mais recente quando a fonte prioritária publica uma data impossível. Testes cobrem reserva antiga, recuperação com nova captura e execução ARMv6 no QEMU; a validade civil não garante precisão ou sincronização.
- **Entregue:** manutenção do maior horário observado após regressão ou ausência de relógio e rejeição de valores conflitantes que reutilizem o mesmo instante de captura, com verificação até a renderização.
- **Entregue:** prazos de expiração de telemetria fora do intervalo `u64` não são saturados em um prazo falso; testes cobrem a combinação com prazos externos, perda do relógio e execução ARMv6. A plataforma continua responsável por detectar falhas e encerrar ou reiniciar uma época de relógio esgotada.
- **Entregue:** conflitos de dados com o mesmo horário invalidam o campo no agregador ou a fonte afetada no seletor, sem invalidar os demais; uma captura mais recente permite recuperação. Testes verificam apresentação, continuidade conservadora da viagem e execução ARMv6 no QEMU.
- **Entregue:** agregação `no_std` de atualizações parciais, preservando horários por campo e rejeitando horários duplicados, antigos, futuros ou com relógio indisponível/regressivo; integração testada com expiração no núcleo.
- **Entregue:** seletor `no_std` por campo, com prioridade configurável, idade por fonte e transição conservadora para uma reserva; integração com o núcleo verificada em testes e lógica exercitada na bancada ARMv6.
- **Entregue:** composição `no_std` de seleção por fonte para todos os campos da telemetria, com prazos por campo e fonte, identificação das fontes selecionadas, snapshot e menor prazo de reavaliação; erros de relógio invalidam o snapshot inteiro. Usada na demonstração gráfica e testada com múltiplas fontes e o núcleo.
- **Entregue:** a demonstração gráfica QEMU simula fontes principal e reserva de velocidade, com perda e recuperação independentes; a viagem usa a velocidade selecionada. O teste cobre continuidade na reserva, perda de ambas e recuperação. Nenhuma dessas fontes representa um sensor real.
- **Entregue:** simulador exercita seleção entre fonte principal e reserva de velocidade, com falhas e recuperação controladas por teclado; a reserva é sintética e não representa um sensor identificado.
- **Entregue:** validação `no_std` de faixas configuradas por campo preserva valores, qualidades anteriores e horários, marcando como inválidas as leituras válidas fora dos limites. Testes verificam seleção da reserva e lacunas na viagem; a tecla I do simulador injeta velocidade inválida. Limites simulados não são especificações do veículo.
- **Entregue:** painel QEMU aplica faixas de demonstração às fontes sintéticas e aceita injeção de velocidade inválida; a prova gráfica verifica a reserva, a ausência de velocidade quando ambas as fontes falham e a qualidade da viagem. O teste repetitivo inclui falha e recuperação desse cenário.
- **Em andamento:** integrar a composição às fontes reais e definir prioridade, tratamento de falhas e limites plausíveis com base em evidências dos dispositivos.
- **Entregue:** modelo de viagem `no_std` com cálculo de distância, tempo e média, reinício no simulador, detecção de lacunas e captura/restauração tipada do estado.
- **Entregue:** leituras conflitantes de velocidade no mesmo instante invalidam a continuidade da distância e impedem integrar o intervalo ambíguo; a marcação de qualidade é preservada no estado de viagem.
- **Em andamento:** validar o modelo em cenários adicionais e definir a política de continuidade com fontes reais.
- **Entregue:** protocolo `no_std` de checkpoints da viagem com duas áreas, versionamento, CRC e testes de interrupção simulada; contrato de armazenamento separado do hardware.
- **Entregue:** coordenador `no_std` evita checkpoints repetidos de estado inalterado, força gravação no reinício e exige nova gravação e sincronização após erro ou quando falta redundância, inclusive com um slot vazio. Integrado ao simulador e exercitado com falhas na bancada QEMU; a frequência e a política de desgaste do dispositivo real continuam indefinidas.
- **Entregue:** o reset persistido só é confirmado após gravar e sincronizar o estado reiniciado em ambos os slots. Testes no simulador e no QEMU corrompem cada slot e verificam que o outro não restaura a viagem anterior; uma falha antes da confirmação permanece incerta.
- **Entregue:** prova QEMU interrompe o painel antes da primeira ou da segunda confirmação de sincronização do reset e corrompe a cópia pendente no serviço hospedeiro. Antes da primeira confirmação, a viagem anterior pode reaparecer; após a primeira, a cópia sincronizada do reset é recuperada no cenário testado. Isso não simula perda de energia física.
- **Entregue:** bancada ARMv6 separada usa um serviço hospedeiro de teste por serial para gravar os dois slots em arquivos temporários e confirmar sincronização com `fsync`; reinicializações do QEMU verificam restauração conservadora, corrupção, escrita parcial e falhas de leitura/sincronização. Não é driver nem validação de durabilidade do dispositivo real.
- **Entregue:** variante experimental do painel QEMU integra checkpoints ao ciclo de viagem por um segundo canal serial e serviço hospedeiro de teste; verifica reinício, restauração conservadora, reset persistido, repetição após falha e preservação de dados corrompidos. A variante padrão permanece volátil; o transporte não é driver do aparelho.
- **Entregue:** leitura e gravação de checkpoints em etapas cooperativas `no_std`, com operação pendente e política de repetição; no painel QEMU, navegação e reset continuam sendo processados enquanto o serviço atrasa a leitura ou a confirmação. O reset solicitado durante a leitura prevalece sobre os dados restaurados e aguarda sua própria confirmação.
- **Entregue:** qualidade independente para tempo e distância, incluindo migração conservadora dos checkpoints anteriores quando a continuidade é desconhecida.
- **Entregue:** backend opcional de arquivos para experimentar checkpoints no simulador, com restauração conservadora, reinício persistido e teste de arquivos truncados.
- **Entregue:** o simulador informa falhas de gravação durante a execução e repete a tentativa na verificação periódica; um reset pendente tem prioridade sobre snapshots posteriores e só é confirmado após sincronizar os dois slots. Testes injetam falhas antes e depois dessa confirmação. O backend recusa confirmar sincronização se um arquivo alterado desaparecer; perda de energia real continua sem validação.
- **Entregue:** bloqueio do diretório entre processos do simulador e tratamento de arquivo existente preenchido com `0xff` como corrompido; testes verificam liberação do bloqueio após encerramento sem destrutores e recuperação pelo outro slot.
- **Entregue:** o simulador libera explicitamente o bloqueio ao fechar o backend; um teste Unix mantém um descritor duplicado aberto para reproduzir a retenção transitória possível durante a criação concorrente de processos e verifica que outro backend ainda mantém sua própria exclusão.
- **Em andamento:** integrar um backend de armazenamento no dispositivo e validar durabilidade, recuperação após perda de energia e política de gravação no hardware identificado.
- **Dependente do hardware:** integração do GPS, sensores e diagnóstico conforme documentação e medições; não presumir OBD-II.

## 5. Descoberta e suporte do dispositivo

- **Dependente do hardware:** registrar identificação da placa, SoC, RAM, flash, tela, touch, interfaces, tensões e pontos de teste com evidências e fotos.
- **Dependente do hardware:** documentar cadeia de boot e meios de recuperação, preservar cópia verificável do firmware e avaliar riscos antes de qualquer alteração física.
- **Dependente do hardware:** projetar e testar drivers nativos para os controladores efetivamente identificados, começando por inicialização, display, entrada e armazenamento.
- **Dependente do hardware:** integrar energia e alimentação automotiva, proteção e comportamento de desligamento após medições e projeto específicos.

## 6. Integração e validação

- **Entregue:** teste de duração configurável para o painel QEMU verifica expiração e retorno da velocidade e repete navegação, mudança de tema, perda e recuperação de fontes e reset de viagem; confere títulos capturados, alterações visíveis da velocidade, atualizações e supervisão, e falha ao detectar perda de entrada ou reinício inesperado. O CI executa uma amostra curta; testes longos e validação física continuam pendentes.
- **Entregue:** verificação local com QEMU 11.1.3 das imagens principais Cortex-M3, ARMv7-A e ARMv6, IRQ ARMv6, recuperação MPS2 e painel gráfico, incluindo exceções, supervisão e teste repetitivo de 20 segundos. A observação confirma somente esses cenários em emulação.
- **Entregue:** teste local repetitivo do painel com QEMU 11.1.3 por 182 segundos: 91 ciclos, 1.280 comandos confirmados, 911 atualizações de telemetria e 182 permissões de supervisão, sem perda de entrada ou reinício detectado. A duração e os resultados não substituem testes mais longos ou no dispositivo.
- **Planejado:** testes de longa duração, recuperação de falhas, dados ausentes, robustez de entrada, consumo de memória e tempo de inicialização.
- **Dependente do hardware:** executar o sistema no dispositivo de forma recuperável, medir comportamento térmico e elétrico e validar o display na montagem.
- **Dependente do veículo:** validar telemetria e interface em ambiente controlado, sem presumir compatibilidade; definir critérios de segurança e confiabilidade antes de qualquer uso em condução.

## Critério de conclusão

A construção do sistema para o GP-430 só poderá ser considerada concluída quando o hardware e seu boot forem identificados, os componentes necessários funcionarem diretamente no dispositivo e houver evidência de testes de integração, recuperação e confiabilidade. Os testes em QEMU e no simulador não demonstram compatibilidade com o aparelho.
