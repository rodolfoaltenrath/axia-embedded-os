# Arquitetura — fase 01

As referências usam uma composição lógica de 480 × 190; o display provisório tem 480 × 272. A composição é dimensionada uniformemente e centralizada dentro do viewport configurado. A área restante permanece preta. As posições são independentes do hardware e não implicam qualquer conhecimento do controlador do display.

O workspace separa as bibliotecas `no_std` `axia-render` (framebuffer e primitivas), `axia-telemetry` (modelo e fontes de dados), `axia-ui` (componentes e navegação) e `axia-kernel` (coordenação) do `axia-simulator` hospedeiro. A interface depende do renderizador e do modelo de telemetria; o renderizador e o modelo não dependem da interface. O núcleo processa eventos e telemetria e solicita renderização; o simulador implementa a mesma interface `Platform` usada pela bancada QEMU, fornece entradas e apresenta o resultado. A FIFO de entrada tem capacidade fixa e informa saturação; no desktop comporta 64 comandos e preserva os que ultrapassem o limite de cada iteração; a janela hospedeira ainda precisa processar seus eventos enquanto não há redesenho. O `axia-boot` contém bancadas bare metal para QEMU MPS2/Cortex-M3 e QEMU virt/Cortex-A15; `axia-hal` define contratos de plataforma sem depender de hardware específico, e `axia-drivers` permanece reservado.

O núcleo inicializa na bancada QEMU ARM, mas ainda não no dispositivo real. A bancada Cortex-M3 exercita SysTick e despertar; a bancada ARMv7-A verifica entrada, BSS, renderização e navegação; não há interrupções, escalonador, gerenciamento de memória, drivers nem mecanismo de despertar para o hardware real. A telemetria do simulador é explicitamente simulada; qualidade de cada leitura é representada no modelo.
A renderização usa uma área suja delimitada: alterações de dados invalidam regiões do layout; navegação, tema e viewport invalidam a tela inteira. A atualização redesenha apenas as regiões invalidadas, e não ocorre sem eventos ou dados alterados. A interface entre renderização e framebuffer permite substituir a memória da janela por um buffer físico futuro. A troca de tema é visual; controle de retroiluminação é responsabilidade de um driver futuro.

A fonte proporcional IBM Plex Sans é incorporada sob a licença SIL Open Font License. Seus glifos são rasterizados durante a compilação pelo fontdue e armazenados em tabelas estáticas com cobertura de borda; o núcleo não precisa de alocação nem de rasterizador de fontes em execução. A cobertura é composta sobre os pixels existentes do framebuffer, com suporte a RGB565 e XRGB8888; as margens fora do viewport permanecem pretas. A fonte se aproxima, mas não reproduz exatamente, a tipografia dos SVGs. As coordenadas das três telas seguem as referências e cada informação é desenhada separadamente. O reinício da viagem simulada é acionado pela tecla R; persistência depende de uma solução de armazenamento futura.

## Modelo de viagem

O módulo `trip` de `axia-telemetry` acumula a distância a partir da velocidade anterior e do tempo monotônico entre amostras válidas, mantendo a fração para evitar perda cumulativa de precisão. O tempo inclui paradas e a velocidade média usa a distância acumulada e o tempo decorrido. Intervalos sem leituras válidas ou acima do limite configurado não geram distância estimada e tornam distância e média desatualizadas até o reinício. O simulador usa um limite provisório de três segundos, sem implicar adequação a sensores reais.

O estado tipado pode ser capturado e restaurado; a continuidade só pode ser declarada quando garantida pelo chamador, e o estado restaurado sem essa garantia fica desatualizado. O protocolo de checkpoints oferece dois slots, geração, formato versionado e CRC-32 para detectar corrupção acidental. A gravação substitui o slot inativo e exige sincronização; depois de um erro, o chamador deve reler, pois a gravação pode ter ocorrido. Leituras falhas, duas gerações iguais e versões desconhecidas não são descartadas silenciosamente. Se apenas um slot válido restar, a carga sinaliza perda de redundância. CRC não protege contra alteração maliciosa.

O protocolo pressupõe que uma falha de escrita ou sincronização não danifique o outro slot e que uma sincronização bem-sucedida garanta durabilidade. Essas propriedades precisam ser implementadas e comprovadas para o dispositivo real, incluindo separação entre blocos de apagamento quando necessária. O simulador tem um backend opcional de dois arquivos, usado por uma única instância, que sincroniza o conteúdo do arquivo e serve para testes locais. A durabilidade de criação dos arquivos e o isolamento físico dependem do sistema de arquivos hospedeiro e não são garantidos pelo simulador. Ainda não há backend para o dispositivo, política de desgaste ou teste de perda real de energia; a medição da viagem também não foi validada no veículo.



## Próxima etapa do núcleo

Uma plataforma futura precisará inicializar o processador e a memória, fornecer framebuffer, entrada e fontes de dados, apresentar alterações e acordar o núcleo quando houver trabalho. O limite atual é deliberadamente síncrono e não presume escalonador, relógio, interrupções ou endereços. O núcleo consome até 32 comandos por iteração e repete apresentações que falhem. A decisão de dormir exige uma implementação futura que arme o despertar e verifique eventos sem condições de corrida; o resultado de uma iteração não oferece essa garantia sozinho. A bancada QEMU MPS2 está documentada em `axia-boot/README.md` e é independente do hardware final; a integração com o GP-430 depende de identificação e documentação verificadas.







## Validade da telemetria

O agregador `axia_telemetry::aggregate` reúne atualizações parciais independentes em um `Sample` completo para a plataforma entregar ao núcleo. Cada campo preserva seu próprio horário de aquisição; atualizações sem relógio confiável, futuras, duplicadas ou anteriores são rejeitadas sem substituir o último valor aceito. Uma leitura explicitamente indisponível pode ser publicada com horário mais recente. A expiração continua a cargo de `Freshness`; o agregador não implementa arbitragem entre sensores que publiquem o mesmo campo, sincronização entre interrupções nem limites físicos de plausibilidade.

As leituras iniciam indisponíveis. Cada amostra completa mantém o instante de aquisição de cada leitura no relógio monotônico da plataforma. O núcleo expira cada leitura separadamente e marca o estado operacional como indisponível quando seu próprio dado expira. Horários ausentes, futuros, fora de ordem ou um relógio que retrocede são tratados de forma conservadora; horários antigos ou repetidos não revalidam uma leitura já desatualizada. A interface oculta valores que não estejam válidos. O limite padrão de cinco segundos é provisório e pode ser configurado por leitura; não foi validado para sensores reais. Uma plataforma que entre em espera deve garantir que o núcleo rode no prazo indicado em `Iteration::next_telemetry_deadline_ms`. A plataforma deve preservar o horário original de cada campo ao agregar fontes e deve despertar no menor prazo informado.
