# Guia do desenvolvedor

[← Voltar à apresentação do projeto](../README.md) · [Roadmap](../ROADMAP.md)

Base experimental em Rust para um futuro sistema operacional embarcado bare metal. Esta fase executa no simulador desktop e em bancadas QEMU; não inicializa o dispositivo real nem acessa o veículo. A etiqueta interna indica Multilaser GP034, anunciado com tela de 4,3 polegadas; a tela da unidade ainda não foi medida. Os principais componentes ainda precisam ser identificados e não se presume compatibilidade OBD-II.

As observações da unidade, suas limitações e as evidências necessárias para identificar seus componentes estão em [device-evidence.md](device-evidence.md).

## Executar

Instale Rust 1.89 ou mais novo, com Cargo, e execute `cargo run -p axia-simulator`. O simulador abre uma janela 480 × 272 com viewport de 480 × 272 ocupando toda a tela. Para configurar a região visível, passe `cargo run -p axia-simulator -- X Y LARGURA ALTURA`; ela deve caber no display. O layout mantém proporção e é centralizado na região.

Controles: arraste com o botão esquerdo do mouse dentro da área da interface e solte para trocar de tela (para a esquerda avança; para a direita volta). As setas esquerda/direita também navegam; 1, 2 e 3 selecionam telas; Home retorna à tela principal; N alterna dia/noite; R reinicia a viagem simulada; Esc fecha. Se a fila de comandos saturar, o simulador avisa e cancela qualquer arrasto em andamento; os comandos já aceitos são preservados. Os números apresentados são simulados e não representam sensores reais. A viagem começa em zero e usa a velocidade simulada; uma interrupção de amostragem superior a três segundos deixa distância e média desatualizadas até o reinício. O relógio vem do computador hospedeiro.

A tecla F alterna uma prévia com margens de 10% em cada lado da área configurada e retorna à área original. Isso permite experimentar tamanhos de área visível sem reiniciar o simulador; um arrasto em andamento é cancelado ao mudar a área. A prévia não calibra nem identifica a moldura do aparelho real.

Para experimentar uma calibração afim do mouse no simulador, crie um arquivo de texto como este:

```text
axia-touch-v1
point 0 0 0 0
point 479 0 479 0
point 0 271 0 271
check 240 136 240 136
tolerance 1
```

Execute `cargo run --locked -p axia-simulator -- --touch-calibration arquivo.txt`. As três linhas `point` contêm coordenadas de entrada e pixels de saída; uma ou mais linhas `check` verificam pontos adicionais, com tolerância por eixo em pixels. Comentários começam com `#`. O simulador exige um arquivo regular e recusa arquivos inválidos, acima de 8192 bytes ou com verificação reprovada antes de abrir a janela. As coordenadas de entrada são as do mouse na janela, não leituras de um touchscreen físico; a configuração é experimental e não grava nem calibra o aparelho.

A tecla H alterna uma paleta de contraste reforçado. Ela usa as mesmas cores nos modos dia e noite; ao desativá-la, o tema escolhido com N reaparece. A paleta é experimental e ainda precisa ser avaliada no display físico, inclusive quanto ao brilho em ambiente escuro.

A tecla P interrompe a apresentação para simular uma tela congelada. A janela continua recebendo comandos e atualizando os dados internamente; pressione P novamente para permitir que o quadro acumulado apareça na próxima tentativa, em até cerca de 500 ms enquanto o laço estiver ativo. O terminal informa a interrupção e a recuperação. Isso testa o simulador, não o display físico.

Para testar falhas, V interrompe ou recupera a fonte principal simulada de velocidade, I alterna uma leitura principal fora da faixa de demonstração, B ativa ou desativa uma fonte reserva simulada (inicialmente desativada), M alterna os dados simulados de motor e C alterna o relógio. Com a reserva ativa, a velocidade pode continuar disponível quando a principal falha; o estado sinaliza alerta. A interface esconde leituras indisponíveis; os valores e as regras de alerta são simulados. Após uma lacuna de velocidade, distância e média permanecem desatualizadas até R iniciar uma nova viagem. Os limites da demonstração não definem limites para o veículo real.

Para reproduzir velocidade de mensagens sintéticas ou gravadas, use `cargo run --locked -p axia-simulator -- --nmea-replay arquivo.nmea`. O arquivo regular pode ter até 65.536 bytes e deve conter sentenças NMEA com checksum e final CRLF, uma por linha. Por padrão a reprodução consome uma linha por segundo; para escolher outra cadência, acrescente `--nmea-interval-ms 250`, por exemplo. O intervalo permitido é de 50 a 60.000 ms e vale para todas as linhas, não só para RMC. Controles podem atualizar o painel sem avançar o arquivo ou alterar a fase do temporizador. A atualização regular dos demais dados continua agendada a cada segundo, mas os dados também são atualizados quando uma linha ou controle provoca uma amostra. Se o simulador perder períodos por atraso, ele consome apenas uma linha ao retomar, sem simular as capturas perdidas; a janela opera a até 30 quadros por segundo, portanto a cadência real depende do host. Sentenças de outros tipos com framing, identificador e checksum aceitos são ignoradas sem validar seus campos e não renovam a validade da última velocidade RMC GP/GN; linha inválida, RMC sem fix ou fim do arquivo torna a fonte principal indisponível e sinaliza alerta. B pode habilitar a reserva simulada. Ao restaurar a fonte principal após V ou I, ela aguarda a próxima linha válida. O tempo usado é o da reprodução no simulador, não o horário ou a idade real da mensagem; os demais dados continuam simulados. Isso não conecta nem identifica o GPS do aparelho.

Para reproduzir intervalos irregulares, use `cargo run --locked -p axia-simulator -- --nmea-timed-replay agenda.txt`. Cada linha do arquivo regular, limitado a 65.536 bytes, contém um inteiro decimal não negativo em milissegundos desde o início do simulador, um espaço e a sentença NMEA completa com final CRLF. Os tempos devem estar em ordem não decrescente. A linha especial `2000 !loss` com final CRLF, por exemplo, simula perda de entrada aos 2.000 ms; sentenças posteriores podem recuperar a fonte. O fim do arquivo não inventa uma perda: a última velocidade continua sujeita ao prazo de validade de três segundos. O arquivo vazio deixa a fonte indisponível.

O simulador consome no máximo uma entrada agendada por quadro. Se o host atrasar, mantém a ordem e o instante agendado em vez de renovar uma velocidade antiga; leituras já vencidas não se tornam válidas. Entradas no mesmo milissegundo podem causar conflito de captura. `--nmea-interval-ms` é exclusivo do replay de cadência fixa; `--nmea-latency-ms` também funciona neste modo, subtraindo uma idade sintética do instante agendado. Os horários são dados do cenário e não comprovam tempo de recepção, idade do fix ou precisão de um GPS físico.

Exemplo para criar um cenário de teste com CRLF em um shell:

```sh
printf '0 $GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n2000 !loss\r\n3000 $GPRMC,123519,A,4807.038,N,01131.000,E,022.4,084.4,230394,003.1,W*6A\r\n' > agenda.txt
cargo run --locked -p axia-simulator -- --nmea-timed-replay agenda.txt
```

Para executar a mesma agenda sem janela, use `cargo run --locked -p axia-simulator -- --run-timed-nmea agenda.txt --duration-ms 6000`. A execução usa quadros virtuais de 34 ms por padrão; `--frame-ms` aceita valores de 1 a 1.000 ms e o teste limita o trabalho a 100.000 quadros. O comando também aceita `--nmea-latency-ms`. Ele percorre a seleção de fontes e o cálculo de viagem, informa entradas processadas, amostras válidas e indisponíveis, a última amostra e sua hora, o estado das fontes principal e reserva nesse instante, distância acumulada e qualidade da viagem. O relatório não imprime sentenças nem coordenadas, mas velocidade e distância ainda podem ser sensíveis.

Os números descrevem somente as amostras produzidas nos quadros virtuais, até o último quadro que não ultrapasse a duração pedida. A velocidade da última amostra não é necessariamente o estado que a interface exibiria no instante final: o núcleo pode expirar uma leitura entre duas amostras. Por padrão, essa execução não renderiza a interface; ela não mede tempo real nem comprova comportamento do aparelho.

Para ensaiar a rejeição de variação excessiva da fonte primária, acrescente `--speed-rate-limit N` ao comando sem janela, com `N` em km/h por segundo (inteiro de 0 a 4.294.967.295). O limite é opcional, atua apenas na fonte primária e usa os tempos de captura sintéticos e a velocidade arredondada para km/h inteiros; após uma rejeição, uma captura posterior é comparada com a última referência válida. Intervalos longos permitem variações maiores, portanto a política não substitui a expiração dos dados. O valor escolhido não é especificação do GPS ou do veículo.

Acrescente `--render` para executar também o núcleo e renderizar em um framebuffer virtual de 480 × 272 pixels, sem abrir janela. O relatório passa a informar a qualidade da velocidade no painel e as contagens de renderizações e apresentações em memória. `--sample-ms` configura o período de amostragem dos demais dados entre 1 e 60.000 ms (padrão: 1.000 ms); eventos agendados continuam processados independentemente. Com renderização, o limite é de 5.000 quadros. O estado informado é o processado pelo núcleo, e a apresentação ocorre apenas em memória: isso não mede o display nem valida o GPS físico.

Para exercitar amostras atrasadas, acrescente `--nmea-latency-ms 2500` ao replay. O valor de 0 a 60.000 ms subtrai uma idade sintética do instante de captura de cada velocidade válida; ele não atrasa a leitura do arquivo nem reproduz horários reais. Uma captura anterior ao início da época é indisponível, e a validade de três segundos é contada desde a captura simulada, não desde a entrega. O seletor continua exigindo capturas mais recentes ao trocar de fonte; uma reserva mais nova pode permanecer selecionada. Mensagens inválidas ou sem fix são sinalizadas no instante da entrega. O teste não mede a latência ou a precisão do receptor físico.

Antes de reproduzir, `cargo run --locked -p axia-simulator -- --inspect-nmea arquivo.nmea` examina o arquivo sem abrir janela ou modificá-lo. O resumo conta linhas com velocidade válida, velocidade indisponível, outras sentenças e rejeições por categoria, e mostra a faixa de velocidades decodificadas. Não imprime coordenadas, horários de fix ou sentenças originais; a própria faixa de velocidade ainda pode ser sensível. Outras sentenças são verificadas apenas quanto a framing, identificador e checksum, não quanto ao conteúdo. O resumo não prova precisão, integridade completa, idade dos dados ou compatibilidade de um GPS físico; o mesmo limite de 65.536 bytes e as regras do replay se aplicam.

Para uma captura serial bruta, que pode conter ruído ou quadros interrompidos sem respeitar linhas, use `cargo run --locked -p axia-simulator -- --inspect-nmea-stream captura.bin`. O enquadrador incremental procura `$`, verifica cada sentença completa e registra interrupções, excesso de comprimento e um quadro parcial no fim como rejeições. O resumo conta eventos de enquadramento, não linhas; bytes fora dos quadros são ignorados, portanto o total não mede bytes perdidos. A inspeção não reproduz os dados no painel, não conhece horários de recepção nem detecta perdas que não alterem o enquadramento; mantém o mesmo limite de arquivo e as demais restrições de privacidade e validade acima.

A tecla T simula perda da continuidade do relógio usado pela viagem. Os totais anteriores são conservados, mas distância, tempo e média ficam desatualizados até R iniciar outra viagem; a próxima leitura estabelece uma nova referência. O relógio do hospedeiro não é alterado e os demais temporizadores não são interrompidos.

A tecla D imprime no terminal os contadores de diagnóstico do núcleo, o total de entradas descartadas e a fonte simulada de velocidade selecionada. Se a fila de entrada lotar, o simulador avisa no terminal e mantém o painel em alerta até ser reiniciado; a navegação continua, mas os comandos descartados não são recuperados. Esses contadores são temporários e não medem tempo de execução nem consumo de energia.

Para gerar imagens fixas das três telas sem abrir uma janela, execute `cargo run -p axia-simulator -- --export-fixtures CAMINHO`. O diretório receberá `inicio.bmp`, `motor.bmp` e `viagem.bmp`, com dados simulados e relógio fixo. Use um diretório vazio: arquivos existentes não são substituídos e uma falha pode deixar uma exportação parcial.

Para revisar mais estados, execute `cargo run --locked -p axia-simulator -- --export-visual-matrix CAMINHO`. São geradas 27 imagens BMP: três telas, paletas dia, noite e contraste reforçado, e estados normal, alerta e indisponível. No alerta, a velocidade está indisponível, a temperatura do motor é inválida e o tempo de viagem está desatualizado. Os arquivos seguem o padrão `tema-estado-tela.bmp` e não substituem imagens existentes; uma falha pode deixar uma exportação parcial. A revisão no computador não valida a legibilidade no display físico.

Para revisar a adaptação a áreas de exibição diferentes, execute `cargo run --locked -p axia-simulator -- --export-viewport-matrix CAMINHO`. São 81 imagens, com os mesmos temas, estados e telas nas áreas `inteiro` (480 × 272), `recuado` (400 × 220) e `estreito` (240 × 240), dentro do framebuffer do simulador. Os nomes começam com a área, por exemplo `estreito-noite-alerta-viagem.bmp`. O comando funciona sem abrir janela, não substitui arquivos e pode deixar exportação parcial em caso de erro. O Windows CE do GPS reportou 480 × 272 pixels; as outras áreas são cenários de teste. As capturas não identificam o controlador nem comprovam legibilidade ou execução no aparelho físico.

Há também uma [demonstração gráfica bare metal no QEMU ARMv6](../axia-boot/armv6/README.md#demonstração-gráfica-no-qemu), com dados simulados variáveis e navegação por comandos seriais; ela é independente do simulador desktop.

Para experimentar checkpoints entre execuções, use `cargo run -p axia-simulator -- --trip-store CAMINHO` com um diretório dedicado. O simulador verifica a cada dez segundos se há alterações para salvar, grava o reset nos dois slots e verifica novamente ao fechar normalmente. Ao restaurar, distância, tempo e média ficam desatualizados porque o intervalo desligado é desconhecido; R inicia uma nova viagem. O arquivo `trip.lock` é mantido no diretório e impede a abertura simultânea por outra instância cooperante; não o remova enquanto estiver em uso. Sem essa opção, a viagem continua somente em memória.

Para testar o diário de diagnóstico sem janela, use `cargo run --locked -p axia-simulator -- --fault-journal CAMINHO inspect`. As operações explícitas `record 17 1 2 3 4` e `clear` respectivamente gravam um código e quatro palavras de contexto decimais de teste ou confirmam a limpeza em ambos os slots. A operação `record` também sincroniza duas cópias antes de informar sucesso. A abertura cria o diretório e `fault.lock` se necessário e sincroniza arquivos existentes antes da leitura, inclusive no comando `inspect`; exige permissão de escrita. Use um diretório dedicado e não remova o lock durante a operação. Após erro de gravação, o resultado é incerto e o processo encerra; uma nova execução tenta sincronizar e reler as cópias antes de permitir outra alteração. O comando não captura automaticamente falhas do simulador nem acessa o GPS. Arquivos e `fsync` do host não comprovam isolamento, durabilidade em perda de energia ou comportamento do armazenamento físico.

Para importar uma cópia de um registro `fault_record` retido, use `cargo run --locked -p axia-simulator -- --fault-journal CAMINHO import retido.bin`. O arquivo regular deve ter exatamente 32 bytes e passar na validação de versão e CRC; duas cópias são sincronizadas antes de informar sucesso. O arquivo de entrada não é apagado ou modificado, inclusive em caso de erro. A importação não identifica duplicatas nem garante que o registro seja o evento mais recente: quem fornece a cópia deve coordenar produtores e decidir quando ela pode ser reconhecida ou descartada.

Os slots devem ser arquivos regulares separados. O simulador rejeita links simbólicos e arquivos com múltiplos links físicos em Unix e Windows. Não altere o diretório por outros programas enquanto o simulador estiver usando os checkpoints.

Se uma gravação falhar durante a execução, o simulador avisa no terminal, sinaliza o sistema em alerta e tenta novamente na próxima verificação periódica. O alerta também indica falta de redundância entre os registros. Um reset fica pendente até ser gravado nos dois slots, antes de salvar dados posteriores. Até a confirmação, a gravação é incerta e dados anteriores podem reaparecer após uma interrupção. Erros ao abrir ou fechar o armazenamento são informados e encerram a execução; corrupção não é apagada automaticamente.

O simulador atual lê checkpoints da versão anterior e grava no formato versão 2. Versões anteriores do simulador não leem o novo formato; preserve uma cópia do diretório se precisar voltar à versão antiga.

Para verificar: `cargo fmt --all -- --check`, `cargo check --locked --workspace`, `cargo clippy --locked --workspace --all-targets -- -D warnings` e `cargo test --locked --workspace`. O CI configura essas verificações para Linux e Windows; em Linux, a compilação do simulador pode exigir bibliotecas de desenvolvimento do Wayland e `libxkbcommon`. `--locked` impede mudanças automáticas no `Cargo.lock`, mas não fixa o compilador nem garante builds binariamente reproduzíveis.

Para comparar duas compilações isoladas da mesma imagem de teste, execute na raiz do repositório:

```sh
rustc --edition 2021 -D warnings scripts/check-reproducible.rs -o /tmp/axia-check-reproducible
/tmp/axia-check-reproducible mps2
/tmp/axia-check-reproducible virt
/tmp/axia-check-reproducible armv6
```

A ferramenta usa Git para copiar arquivos rastreados e não ignorados da árvore de trabalho para dois caminhos temporários distintos, incluindo alterações ainda não commitadas. Arquivos ausentes, nomes que não sejam UTF-8, links simbólicos e arquivos não regulares são recusados; arquivos ignorados e `.git` não são incluídos. Mantenha a árvore estável durante a cópia. A ferramenta usa `--locked` e `SOURCE_DATE_EPOCH=0`, compara cada ELF byte a byte e remove os diretórios ao terminar normalmente. As bancadas exigem os alvos e toolchains descritos nos respectivos READMEs; ARMv6 usa nightly com `rust-src`. Os dois builds compartilham máquina, compilador e ambiente: resultados iguais não demonstram reprodutibilidade entre máquinas ou versões. O CI está configurado para executar as três comparações.

Em qualquer sistema, `rustc --edition 2021 scripts/memory-budget.rs -o /tmp/axia-memory-budget` gera uma ferramenta que recebe uma imagem ELF, o limite de bytes carregados e o limite de RAM estática, e falha quando algum é ultrapassado. O CI usa essa verificação nas imagens QEMU; os limites protegem contra crescimento acidental e não são limites do dispositivo.

No Windows, `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\memory-report.ps1 -Build` compila as três bancadas e apresenta o tamanho de suas seções ELF. É necessário o componente Rust `llvm-tools`, além dos toolchains e alvos descritos nas bancadas. Sem `-Build`, o script analisa as imagens já compiladas.

A arquitetura e limitações estão em [architecture.md](architecture.md); as referências originais estão em `assets/references`. As bibliotecas `axia-render`, `axia-telemetry`, `axia-ui` e `axia-kernel` são `no_std`; a janela é somente uma ferramenta de desenvolvimento. O núcleo também inicializa nas bancadas QEMU [Cortex-M3](../axia-boot/README.md) e [ARMv7-A](../axia-boot/virt/README.md), com renderização em memória. Ele ainda não inicializa no hardware real; gerenciamento de memória, interrupções e drivers permanecem para etapas futuras.

No Windows com WSL e QEMU configurados, `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/qemu-raspi-appearance-smoke.ps1` compila e testa a variante que compartilha o transporte de persistência entre viagem e aparência. O teste usa arquivos temporários no host, sem acessar o aparelho.

Para comparar o preenchimento de retângulos com a referência por pixel no computador de desenvolvimento, execute `cargo run --release -p axia-render --example bench_fill`. O resultado depende do compilador e do computador e não representa uma medição no dispositivo embarcado.

Para comparar círculos preenchidos por linhas com uma referência por pixel, execute `cargo run --locked --release -p axia-render --example bench_circle`. O programa confere a igualdade dos quadros nos dois formatos e informa tempos do host; não mede desempenho no aparelho.

Para comparar preenchimento e bordas de retângulos arredondados, execute `cargo run --locked --release -p axia-render --example bench_rounded`. A comparação também verifica os quadros nos dois formatos e mede apenas o host.

Para comparar a composição alfa de uma área grande com a referência por pixel, execute `cargo run --locked --release -p axia-render --example bench_blend`. O resultado não estima o desempenho de pequenos glifos ou do aparelho físico.

Para comparar a composição de uma máscara alfa mista com a referência por pixel, execute `cargo run --locked --release -p axia-render --example bench_mask`. A medição é feita no computador de desenvolvimento e confere os quadros nos dois formatos.

Para comparar no computador o redesenho parcial e o completo nas três telas, execute `cargo run --locked --release -p axia-ui --example bench_dashboard`. A bancada executa 151 atualizações por cenário, em RGB565 e XRGB8888, com viewport inteiro ou recuado e padding entre linhas. Antes da medição, compara cada quadro parcial com o redesenho completo e verifica a preservação do padding; essa conferência não integra os tempos informados. A saída mostra os tempos totais e a área média de redesenho. Os números dependem do host e não medem desempenho ou consumo no dispositivo físico.

Há também uma [bancada experimental ARMv6](../axia-boot/armv6/README.md), compilada com nightly e executada no QEMU ARM11. Ela não identifica nem valida o processador do aparelho.

## Capturas do README

As imagens em `docs/screenshots` saem da exportação `--export-visual-matrix`, recortadas para a área do painel (480 × 208 a partir da linha 32), ampliadas duas vezes e com cantos arredondados. Com ImageMagick, para cada uma:

```sh
magick CAMINHO/dia-normal-inicio.bmp -crop 480x208+0+32 +repage -filter Mitchell -resize 200% \
  \( +clone -alpha extract -fill black -colorize 100 -fill white -draw "roundrectangle 0,0 959,415 24,24" \) \
  -alpha off -compose CopyOpacity -composite -strip PNG32:docs/screenshots/painel-inicio.png
```

Para verificar no Linux o reset por watchdog da bancada MPS2, compile a imagem com `cargo build --locked -p axia-boot --features watchdog-smoke --bin axia-qemu-mps2-watchdog --target thumbv7m-none-eabi --release` e execute `cargo run --locked -p axia-tools --bin axia-mps2-watchdog -- target/thumbv7m-none-eabi/release/axia-qemu-mps2-watchdog`. Para o cenário de CPU travada, compile com `--features watchdog-hang` e acrescente `--hang` ao comando da ferramenta. Ela usa sockets Unix e `qemu-system-arm` (ou `--qemu CAMINHO`), confirma a ordem dos eventos e o histórico antes do reinício; requer QEMU instalado e não testa o watchdog físico do GPS.

Para verificar a recuperação da mesma bancada em Linux, execute `cargo run --locked -p axia-tools --bin axia-mps2-recovery -- target/thumbv7m-none-eabi/release/axia-qemu-mps2-watchdog` após compilar a imagem com `--features watchdog-smoke` ou `--features watchdog-hang`. Para testar recuperação com prontidão confirmada, compile com `--features watchdog-retry-success` e acrescente `--retry-success` ao comando da ferramenta. Ela usa QMP e uma serial emulada, verifica o histórico de resets e a tentativa autorizada e aceita `--qemu CAMINHO`; precisa de sockets Unix e QEMU, e não testa o aparelho físico.

O seletor `axia_telemetry::arbitrate::Selector` expõe `source_state`, e `Sources::source_states` reúne o diagnóstico de todos os campos de uma fonte, incluindo falha de relógio ainda pendente. A consulta não avança o tempo nem seleciona fontes: a aplicação deve avaliar após atualizações e nos prazos. Os estados refletem o último instante observado e não comprovam idade, precisão ou ligação de sensores físicos.

O formato experimental AXKP não registra requisitos de alinhamento por seção: o carregador apenas exige uma base múltipla de quatro. Para não aceitar declarações que ele não consegue garantir, `scripts/pack-kernel-probe.rs` recusa seções alocadas com alinhamento declarado superior a quatro bytes ou inválido, além de conferir seu respaldo nos segmentos de carga. Isso não autentica o arquivo nem prova que as declarações do ELF sejam completas ou que o código possa ser executado no GPS.

Para experimentos que exigem alinhamento maior, o empacotador Rust aceita `--aligned` para gerar `AXK2`, registrando o maior alinhamento declarado pelas seções alocadas, ou `--aligned=16` para exigir pelo menos 16 bytes. O cabeçalho AXK2 guarda tamanho, entrada, quantidade de relocações e alinhamento como inteiros de 32 bits little-endian, seguidos das relocações e da imagem. O carregador `no_std` verifica a base antes da cópia. A opção sem `--aligned` continua produzindo AXKP; as sondas CE antigas e seu gerador de cabeçalho não aceitam AXK2. O formato experimental não autentica a imagem nem valida mapeamentos ou execução no GPS.

Para inspecionar um pacote sem carregá-lo, execute `cargo run --locked -p axia-tools --bin axia-package-inspect -- ARQUIVO`. Opcionalmente acrescente `--base 0x1000` (ou outro endereço decimal ou hexadecimal) para verificar alinhamento e limites e obter entrada e fim exclusivo. O arquivo precisa ser regular e tem leitura limitada; alterações concorrentes em seu conteúdo não são impedidas. A inspeção é estrutural: não confirma memória disponível, propriedade, mapeamentos, permissões, caches ou execução no aparelho.
