# Diagnóstico para Windows CE

## Provas ARM/Rust e núcleo

As fontes `rust-*-probe.rs`, `rust-*-loader.c` e `privileged-*.c` foram usadas para investigar execução em RAM e modo privilegiado; não são um carregador de boot autônomo. Os resultados e as próximas etapas estão no [roadmap](../../ROADMAP.md) e em [continuidade-wince.md](../../docs/continuidade-wince.md). O teste do núcleo usa `rust-kernel-probe`, um adaptador `no_std` para a HAL que executa uma iteração do `axia-kernel` e retorna; o framebuffer é memória controlada pela sonda.

Para reconstruir a imagem experimental em Linux/WSL, com Rust para `armv7a-none-eabi`, LLVM e LLD instalados, na raiz do repositório:

```sh
RUSTFLAGS='-C relocation-model=pic' cargo build --locked --release --target armv7a-none-eabi --manifest-path tools/wince-diagnostic/rust-kernel-probe/Cargo.toml
ld.lld -m armelf -pie --no-dynamic-linker -e axia_kernel_probe --gc-sections tools/wince-diagnostic/rust-kernel-probe/target/armv7a-none-eabi/release/libaxia_wince_kernel_probe.a -o target/wince-diagnostic/axia-kernel-pie.elf
python3 tools/wince-diagnostic/pack-kernel-probe.py target/wince-diagnostic/axia-kernel-pie.elf target/wince-diagnostic/axia-kernel-probe.axkp
python3 tools/wince-diagnostic/kernel-probe-header.py target/wince-diagnostic/axia-kernel-probe.axkp target/wince-diagnostic/kernel-probe-info.h
python3 -m unittest discover -s tools/wince-diagnostic -p test_pack_kernel_probe.py
```

Para executar a prova automatizada no Linux/WSL, instale também Clang, LLD e QEMU ARM e rode `bash scripts/qemu-kernel-pie-smoke.sh`. Ela compila o adaptador, empacota a imagem em um diretório temporário e a executa em dois endereços no Cortex-A7 emulado, comparando os quadros completos e as sentinelas dos buffers. Opcionalmente, `AXIA_KERNEL_PROBE_LIB` aponta para uma biblioteca estática ARM já compilada com `-C relocation-model=pic`, dispensando a compilação no ambiente que executa o teste. Os dois quadros são comparados entre si, não com uma imagem de referência ou com o GPS; isso não testa boot autônomo nem o carregador Windows CE.

O empacotador não substitui um arquivo existente e rejeita segmentos sobrepostos, bibliotecas dinâmicas e relocações alocadas diferentes de `R_ARM_RELATIVE`. Ele e o carregador são experimentais e não constituem um validador geral de ELF não confiável; a verificação FNV não é autenticação. Os cabeçalhos de bytes Rust para os carregadores são gerados a partir dos objetos ARM depois de inspecionar código, tamanho e relocações. As DLLs CE são compiladas com CeGCC, com os arquivos binários extraídos e cabeçalhos gerados junto às fontes, em um filesystem Linux nativo. Os artefatos não entram no Git.

`privileged-kernel-capture-driver.c` e `privileged-kernel-capture-launch.c` compilam a sonda seguinte, que tenta copiar o framebuffer produzido pelo núcleo privilegiado para `AXKC000.BIN` ou o próximo nome livre. Ela ainda não foi executada no aparelho. O driver cria uma chave temporária para ativação e a remove após desativação bem-sucedida; uma falha durante uma chamada privilegiada pode travar o aparelho e deixar a chave para investigação.

Aplicativo auxiliar de diagnóstico, independente do kernel Axia. Exibe três caixas de mensagem sucessivas, fechadas pelo botão OK: versão do Windows CE; resolução, memória física e campos de processador reportados pelo sistema; e informações de plataforma/fabricante disponíveis. Os valores são fornecidos pelo Windows CE e podem ser genéricos, indisponíveis ou não corresponder à memória instalada. O aplicativo não consulta números de série, não grava arquivos nem altera configurações ou firmware. APIs e componentes presentes dependem da imagem fornecida pelo fabricante.

O código é C porque o alvo Windows CE ARM não está disponível entre os alvos Rust instalados; é uma ferramenta externa ao SO e não uma implementação de driver. A compatibilidade com a unidade específica ainda **não foi testada**. Chamadas não suportadas ou dependências ausentes podem impedir a execução. A versão declarada no cabeçalho do executável não identifica a versão efetivamente instalada no aparelho.

## Compilação experimental

Foi usada a distribuição Linux [CeGCC mingw32ce 0.59.1](https://cegcc.sourceforge.net/download.html), arquivo `mingw32ce-0.59.1.tar.bz2`, SHA-256 `dd7e08204330323fb392b83aeb16abdf9d165eeebd9bcb93dc7f9560b8027470`. É um compilador legado de 32 bits e pode exigir bibliotecas compatíveis do host. Para evitar problemas com inodes de 64 bits em diretórios montados, compile em um sistema de arquivos Linux nativo:

```sh
arm-mingw32ce-gcc -Os -Wall -Wextra -DUNICODE -D_UNICODE main.c -o AxiaDiagnostic.exe
```

Na compilação local, `llvm-readobj --file-headers --coff-imports` confirmou cabeçalho PE32 ARM (`0x1c0`), subsistema Windows CE GUI (`9`) e importação de `COREDLL`; isso não substitui execução no dispositivo. O artefato local foi salvo em `target/wince-diagnostic/AxiaDiagnostic.exe`, fora do controle de versão. O SHA-256 dessa compilação é `af739eab8b8736529f9b7a33f8a2e0b08c496635bc42e5d1fe41ff20a524da53`.

## Teste manual proposto

Preserve o iGO e anote o caminho de navegação atual. Copie o diagnóstico com nome próprio para uma pasta separada do armazenamento exposto; depois, somente se o seletor original permitir escolher outro executável, selecione o diagnóstico, desconecte o USB com segurança e abra a navegação. Fotografe as três telas e volte a selecionar o caminho anterior após o teste. Não renomeie nem sobrescreva o iGO. Se não houver seletor ou se o aplicativo não abrir, interrompa e registre a mensagem; a relação entre a unidade USB e `ResidentFlash` ainda requer confirmação.

## Sonda mínima de abertura

Se o navegador original abre, mas o diagnóstico completo não, `launch-probe.c` permite testar apenas a abertura de um executável simples. Ele mostra uma mensagem e sai; não coleta dados nem grava arquivos. Compilação experimental com o mesmo CeGCC:

```sh
arm-mingw32ce-gcc -Os -Wall -Wextra -nostdlib -Wl,-e,WinMainCRTStartup launch-probe.c -lcoredll -o AXIATST.EXE
```

O executável gerado declara Windows CE/ARM e importa apenas `MessageBoxW` e `TerminateProcess` de `COREDLL`. A ausência das demais dependências do diagnóstico reduz as hipóteses, mas não garante que o menu ou o sistema aceitem a sonda. Se ela abrir, teste o diagnóstico completo novamente; se não abrir, registre o resultado e restaure o caminho original. O resultado, isoladamente, não identifica o SoC nem explica por que uma tentativa falhou.

## Sonda de consultas de hardware

Quando o diagnóstico completo abre a primeira tela e fecha ao avançar, `hardware-probe.c` consulta CPU, memória e resolução separadamente. A versão normal consulta CPU primeiro; antes das outras consultas apresenta uma mensagem. Fotografe cada resultado e, se fechar, registre qual foi a última tela. O ponto exato da falha ainda pode ser a consulta, a formatação ou a apresentação. Não executa consultas de fabricante nem grava arquivos. Se a consulta inicial de CPU impedir o restante, compile com `-DSKIP_CPU` para tentar memória e tela separadamente.

```sh
arm-mingw32ce-gcc -Os -Wall -Wextra -nostdlib -Wl,-e,WinMainCRTStartup hardware-probe.c -lcoredll -o AXIAHW.EXE
```

`single-page.c` executa as três consultas antes de exibir uma única caixa, para aparelhos nos quais a apresentação de uma segunda caixa não funciona. Se alguma consulta ou a formatação falhar antes da caixa, nenhum resultado será exibido; nesse caso é necessário isolá-las. Compilação com o mesmo comando, substituindo o arquivo-fonte e o nome de saída.

## Identificação fornecida pelo fabricante

`processor-info.c` solicita a consulta opcional de leitura [IOCTL_PROCESSOR_INFORMATION](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms904476%28v%3Dmsdn.10%29), que pode informar núcleo, nome, fabricante e outras características. O fabricante pode não implementá-la ou retornar campos vazios ou genéricos; o resultado é informação do Windows CE, não leitura direta da marcação do SoC. Não consulta o identificador individual do aparelho nem altera configurações. Compilação com o mesmo comando da sonda mínima, trocando o arquivo-fonte e o nome de saída. Os nomes e valores são exibidos em uma única caixa.

`platform-info.c` consulta a versão do Windows CE, a identificação OEM e o tipo de plataforma, apresentando uma única caixa. As informações são as disponibilizadas pela imagem do Windows e podem estar ausentes ou ser genéricas. Elas não são a versão do bootloader, uma cópia do firmware ou confirmação da versão de ROM apresentada no menu do aparelho. Não consulta números de série nem altera configurações; compile com o mesmo comando da sonda mínima, substituindo o arquivo-fonte e o nome de saída.

`boot-info.c` tenta consultar metadados opcionais do carregador por `IOCTL_HAL_GET_BOOTLOADER_PARAMS`, código e estrutura `EBOOT_PARAMS` descritos em um [cabeçalho de Windows CE publicado por terceiros](https://github.com/hjgode/VMusage/blob/master/CeGetProcVMInfo/pkfuncs.h). Exibe erro ou resposta incompleta quando a consulta não funciona ou não informa o tamanho completo. Os valores eventualmente retornados são fornecidos pela imagem em execução: não demonstram o tipo de memória ou o layout físico, não são um backup e não devem ser usados como instruções de gravação. O código não lê a imagem, não escreve no dispositivo nem consulta números de série. Compile como a sonda mínima, substituindo o arquivo-fonte e o nome de saída. No GPS, o proprietário informou erro 50 (requisição não suportada); a compatibilidade da definição usada com essa imagem não foi confirmada.

`display-info.c` usa as consultas de leitura [EnumDisplaySettings](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453049%28v%3Dmsdn.10%29) e [EnumDisplayDevices](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453048%28v%3Dmsdn.10%29) para apresentar em uma caixa o modo de tela e a identificação reportada do dispositivo gráfico. Profundidade de cor e nomes podem estar indisponíveis ou ser genéricos e não identificam, por si, o controlador LCD, o formato do framebuffer físico ou registradores. A sonda não muda resolução nem lê identificadores individuais; compile como a sonda mínima, substituindo o arquivo-fonte e o nome de saída. Não foi testada no GPS.

`root-info.c` lista até oito nomes de pastas na raiz do Windows CE, com contagem total, erro de enumeração e `~` em nomes que excedem 20 caracteres. Uma pasta pode ser um volume montado, mas sua presença não comprova o tipo ou o layout da memória; volumes não montados não aparecem necessariamente. A ferramenta não lê conteúdo de arquivos nem modifica o aparelho. Os nomes podem revelar informações pessoais: revise a tela antes de compartilhá-la. Compile como a sonda mínima, substituindo o arquivo-fonte e o nome de saída. No GPS, retornou seis pastas e erro zero.

`disk-devices.c` consulta dinamicamente [FindFirstDevice](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa447798%28v%3Dmsdn.10%29) e FindNextDevice para listar até oito nomes legados `DSK*` ativos. Exibe a contagem e o código final bruto, ou informa que a API está indisponível. No GPS, o proprietário informou zero discos e código 18 (`ERROR_NO_MORE_FILES`), compatível com nenhuma correspondência para esse padrão. Compilar com `-DAXIA_ALL_DEVICES` procura todos os nomes legados, exibindo os oito primeiros; o proprietário relatou 44 itens nessa busca. A ausência de nomes não comprova ausência de armazenamento: dispositivos podem usar outros nomes ou não estar registrados. A ferramenta não abre discos, lê setores ou altera o dispositivo. Compile como a sonda mínima, substituindo o arquivo-fonte e o nome de saída.

`sd-device-info.c` consulta o caminho de registro associado aos nomes `SDC1:` e `SDH1:` por `FindFirstDevice`, sem abrir os dispositivos nem acessar seu conteúdo. Se o caminho exceder 54 caracteres, mostra apenas o final precedido de `~`; um nome ou caminho vazio não identifica a função do controlador ou a memória física. Os resultados relatados pelo proprietário estão em `docs/device-evidence.md`; compile como a sonda mínima.

`sd-driver-info.c` lê o valor `Dll` de duas chaves de registro observadas para `SDC1:` e `SDH1:`. O valor pode estar ausente ou não corresponder a um driver utilizável diretamente pelo Axia. A sonda não abre os dispositivos nem grava no registro; compile como a sonda mínima. Ainda não foi testada no GPS.

`inventory.c` reúne as consultas em um relatório UTF-16LE na raiz `\ResidentFlash`: cria `AXIAINFO.TXT` ou outro nome livre, sem sobrescrever arquivos. Registra sistema, CPU, memória, resolução, diretórios da raiz e até 256 nomes legados de dispositivos com as chaves e DLLs informadas pelo Windows CE; por fim, tenta a consulta opcional de boot já usada antes. Cada registro é sincronizado antes da próxima consulta, para preservar resultados parciais quando possível. A presença de `[FIM DO INVENTARIO]` indica que o programa chegou ao final, não que todas as consultas tenham funcionado ou que o firmware tenha sido copiado. O relatório pode conter nomes de pastas e de configuração específicos do aparelho; revise-o antes de compartilhá-lo. A versão atual não altera registro ou firmware nem lê setores. Compilação como a sonda mínima.

A versão ampliada enumera até 64 valores de cada chave selecionada de configuração dos drivers e do Storage Manager, registrando strings e números e apenas tipo/tamanho para dados de outros tipos. Valores grandes ou consultas malsucedidas são reportados como erros. Nomes e valores podem conter informações específicas da unidade; registradores, interrupções e endereços eventualmente exibidos não estão validados para uso direto pelo Axia. Essa ampliação produziu um relatório completo no GPS.

A versão atual também enumera até 64 perfis em `System\StorageManager\Profiles`, suas subchaves imediatas e até 64 valores por chave, usando a mesma representação limitada. A enumeração dos perfis e subchaves foi executada no GPS. Um perfil configurado não prova que o dispositivo correspondente esteja ativo, nem identifica sozinho o firmware ou seu endereço físico.

A versão seguinte verifica se os caminhos configurados `ResidentFlash`, `ResidentFlash2`, `ResidentFlash3` e `Binfs_Part` são acessíveis e enumera nomes e atributos em cada raiz. No GPS, os quatro caminhos foram acessíveis; a consulta anterior limitou todas as listagens a 64 itens. A versão atual amplia o limite de `Binfs_Part` para 1024, preservando 64 para os demais, e quando esgotados `AXIAINFO.TXT` e `AXIAINF1.TXT` a `AXIAINF9.TXT` usa `AXIA0010.TXT` em diante sem sobrescrever. Não solicita montagem nem lê o conteúdo dos arquivos. Essa etapa pode registrar nomes pessoais; a ampliação foi executada no GPS e listou 311 itens em `Binfs_Part`.

A ferramenta lê também até 8192 bytes de cada um de três arquivos de texto de build (`BSPVersion.txt`, `BSPCodebase.txt`, `ceconfig.h`) em `Binfs_Part`, se acessíveis. O conteúdo desses textos passa a integrar o relatório. A identificação de texto UTF-16LE é heurística e outros caracteres podem ser apresentados incorretamente. Essa etapa foi testada no GPS.

Uma consulta opcional dinâmica de `CeGetVolumeInfo` tenta obter nome de store, partição, atributos e tamanho de bloco dos quatro caminhos. O compilador legado não fornece `storemgr.h`: a definição de estrutura usada é uma hipótese baseada na [documentação da Microsoft](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa517292%28v%3Dmsdn.10%29) e precisa de confirmação. A API não foi localizada pelo nome no GPS. Falha ou ausência da API é registrada; mesmo uma resposta não prova geometria física nem constitui cópia de firmware. A consulta não solicita montagem ou alteração de volumes.

A versão seguinte percorre até 256 subchaves diretas de `Drivers\BuiltIn` e registra aquelas com valor textual `Profile`, com seus valores de configuração. Isso procura associações declaradas, não comprova que o driver esteja ativo ou que forneça acesso a toda a flash; a etapa foi executada no GPS.

A versão atual também lê os valores textuais `Name` e `Key` de até 256 entradas de `Drivers\Active`, para comparar os drivers ativos com essas configurações; não consulta identificadores individuais nem altera o registro. Essa etapa foi executada no GPS; a ausência de uma entrada não prova ausência de um driver.

A próxima ampliação lê valores e subchaves imediatas de `System\StorageManager\AutoLoad` e verifica atributos das DLLs `NandBlk.dll` e `emmc.dll` em `Windows` e `Binfs_Part`, sem ler seu conteúdo. A etapa foi executada no GPS; encontrar ou não encontrar um arquivo não confirma sua execução ou identifica a memória física.

Uma versão anterior tentou copiar seis DLLs específicas de `\Windows` como arquivos comuns, sem sucesso. Os atributos informados para NAND e eMMC incluem `FILE_ATTRIBUTE_ROMMODULE`; módulos de ROM podem não ser copiáveis dessa maneira. A versão atual não repete essas cópias. Os originais e o registro não foram modificados.

A versão atual tenta copiar `\Binfs_Part\CheckNANDFlashType.exe` como `\ResidentFlash\AXNAND.DAT`, sem executar a ferramenta nem sobrescrever um destino existente. A cópia funcionou na unidade; uma tentativa pode falhar ou deixar um arquivo parcial. Este é um utilitário proprietário para análise estática, não um backup do firmware; mantenha-o fora do repositório.

O inventário consulta com `VirtualQuery` metadados de sete endereços no espaço do próprio processo, incluindo pilha, dados e código. Não lê conteúdo ou acessa registradores. No GPS, o endereço zero retornou erro 87, mas consultas à pilha, dados e código funcionaram; a enumeração a partir de `0x10000` consultou 30 regiões e parou em `0x81800000` com erro 87. Os resultados são endereços virtuais do processo, não uma varredura privilegiada, mapa físico, imagem da ROM ou identificação de flash.

O inventário também procura por nome, na `coredll.dll` já carregada, interfaces candidatas de gerenciamento de drivers e verifica se `\Windows\k.coredll.dll` aparece como arquivo. Essa verificação não carrega driver nem demonstra que uma função possa ser utilizada: funções podem existir somente por ordinal ou estar sujeitas a restrições do sistema.

`kernel-smoke.c` e `kernel-smoke-driver.c` formam um teste separado: testa a DLL em modo usuário, cria uma chave temporária `Drivers\AxiaProbeOnce` (fora de `BuiltIn`), tenta ativar o driver de stream `AXQ9:` via `ActivateDeviceEx`, abri-lo e chamar `DeactivateDevice`, e remove a chave criada. Uma chave preexistente não é modificada. O relatório `AXIAKRN6.TXT` é criado sem sobrescrever arquivo existente e registra cada etapa antes da próxima; interrupção pode deixar a chave temporária, mas ela não configura carregamento automático. O teste não acessa memória arbitrária nem armazenamento físico; a DLL tem relocação e exporta as funções tradicionais da interface stream. `AXQ_Init` lê os bits de modo da CPSR e falha caso esteja em modo usuário ARM (0x10). `AXQ_Seek` retorna um marcador e os bits de modo da própria chamada para verificar separadamente como o sistema despacha uma requisição da aplicação. Ele pode falhar por permissões ou incompatibilidade e um erro no carregamento de driver pode travar o sistema; não é uma cópia do firmware nem modifica a inicialização. A prova deve ser executada somente com o dispositivo desconectado do USB, com `AXQTEST.DLL` e o executável em `ResidentFlash`.

A versão atual grava `AXIAKRN9.TXT` e consulta o registrador ARM MIDR com `MRC` em modo privilegiado. Repete a consulta opcional de metadados de bootloader, que retornou erro 50 tanto no processo de usuário como no driver. Também tenta obter a referência à cadeia ROM, sem ler o endereço, usando a convenção `KLibGetROMChain` de [um cabeçalho CE publicado por terceiros](https://github.com/hjgode/VMusage/blob/master/CeGetProcVMInfo/pkfuncs.h); a compatibilidade com este sistema não foi confirmada. Importa funções da coredll. A resposta é apenas informação reportada pela imagem, não um backup ou mapa físico confirmado. Uma falha pode travar o dispositivo. Referência: [exemplo de instrução CP15 da Arm](https://developer.arm.com/-/media/developer/products/software-tools/ds-5-development-studio/resources/DS-5_Workshop-v5-13-d1622-6-12-03-SB-DSTREAM.pdf).

Na versão `AXIAKR10.TXT`, o driver consulta com `VirtualQuery` a página do ponteiro retornado pela API; se a página estiver comprometida, legível e contiver os oito bytes, tenta ler somente os dois ponteiros do primeiro nó `ROMChain_t`. A validação não elimina o risco de exceção ou travamento em kernel. Os ponteiros são virtuais e não equivalem ao firmware ou bootloader completos.

A versão `AXIAKR11.TXT` consulta o mesmo ponteiro fornecido pela API e tenta ler diretamente os oito bytes do primeiro nó mesmo se `VirtualQuery` não confirmar a página, desde que o endereço esteja alinhado na região superior; uma página comprometida explicitamente protegida continua bloqueada. Isso tem risco de exceção ou travamento completo do dispositivo, pois a classificação da página não assegura que a leitura será válida. O relatório registra imediatamente antes da tentativa. Não segue outros ponteiros nem lê armazenamento físico.

Na versão `AXIAKR12.TXT`, após ler o primeiro nó, o driver tenta copiar os 84 bytes do `ROMHDR` referenciado pelo segundo ponteiro e os registra como 21 palavras brutas. Não segue outros ponteiros nem copia a imagem; os dados ainda exigem validação. Uma leitura inválida em modo kernel pode travar o dispositivo. A sequência comum do cabeçalho é descrita em [ferramentas de análise de ROM CE](https://github.com/pinkavaj/romtools/blob/master/dumprom.cpp).

A versão `AXIAKR13.TXT` também tenta ler as entradas de módulo do `ROMHDR`: limita a 128 entradas, verifica que as estruturas e os nomes estejam no intervalo declarado pela imagem e limita cada nome a 63 bytes. Os limites são valores informados pelo próprio cabeçalho, não garantem que as páginas estejam mapeadas; uma leitura inválida pode travar o GPS. O relatório é gravado progressivamente. Não copia a imagem nem altera o armazenamento de sistema.

A versão `AXIAKR14.TXT` também lista as entradas de arquivo (`FILESentry`) após os módulos, com os mesmos limites e riscos. Tamanhos e endereços vêm da imagem ativa e não devem ser tratados como endereços físicos de gravação.

A versão `AXIAKR15.TXT` tenta adicionalmente copiar a região virtual indicada por `physfirst` e `physlast` para `\ResidentFlash\AXIAXIP.BIN`, exclusivamente com `CREATE_NEW`, sem substituir cópias existentes. O driver limita o tamanho a 16 MiB e o `ReadFile` a blocos de 4 KiB; o aplicativo registra e sincroniza progresso a cada 64 KiB. Endereços declarados não garantem que toda a região esteja mapeada: uma leitura pode travar o kernel e deixar arquivo parcial e chave temporária. A cópia contém dados da imagem em execução, pode estar incompleta ou alterada e não inclui necessariamente bootloader, flash inteira ou metadados de restauração. Não usar como firmware restaurável sem validação independente.

Após copiar o arquivo para o computador, `rustc --edition 2021 scripts/wince-xip-inspect.rs -o target/wince-xip-inspect` e `target/wince-xip-inspect CAMINHO/AXIAXIP.BIN` verificam a estrutura e listam seus itens. Essa verificação estrutural não prova recuperabilidade.

`target/wince-xip-inspect CAMINHO/AXIAXIP.BIN --sections emmc.dll DIRETORIO` salva as seções armazenadas do módulo, sem substituir arquivos existentes. A ferramenta informa endereços e flags de compressão; não descomprime seções nem reconstrói DLLs executáveis.

`--audit` verifica os limites dos dados de todas as seções e arquivos indexados; `--files DIRETORIO` extrai os bytes armazenados usando nomes numéricos, sem sobrescrever arquivos. Cinco arquivos da captura têm tamanho armazenado diferente do original; não são descomprimidos. Guarde o resultado fora do repositório, pois pode conter dados de configuração. Passar na auditoria não demonstra integridade, nem que a captura corresponda à flash inteira.

`store-probe.c` pesquisa `FindFirstStore`, `FindNextStore` e `FindCloseStore` na coredll já carregada e tenta enumerar stores sem abrir dispositivo, ler setores ou modificar montagem. A ferramenta cria o primeiro nome livre entre `AXST000.TXT` e `AXST999.TXT` em `ResidentFlash`, sem sobrescrever relatórios anteriores; grava no máximo 32 entradas, como palavras brutas. O tamanho `STOREINFO` de 240 bytes é uma hipótese de ABI baseada em outra instalação CE e precisa ser confirmado neste aparelho; uma incompatibilidade também pode fazer a sonda falhar ou travar. Falha da chamada não prova ausência de armazenamento. `FindFirstDevice` com padrão `DSK*`, tentado anteriormente, enumera dispositivos com nomes legados e não equivale a [FindFirstStore](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms889696%28v%3Dmsdn.10%29).

A mesma sonda consulta dimensão e profundidade por `GetDeviceCaps` e tenta a convenção opcional `GETRAWFRAMEBUFFER`, sem ler ou escrever pixels. Essa extensão pode não existir neste CE e pode criar um mapeamento de framebuffer no processo; o ponteiro eventualmente retornado é virtual e temporário, não um endereço físico ou uma interface de boot. A estrutura e o identificador seguem [a implementação SDL de Windows CE](https://sources.debian.org/src/libsdl1.2/1.2.15%2Bdfsg2-6/src/video/gapi/SDL_gapivideo.c).

## Cópia das partições ocultas

`backup.c` copia os arquivos de `\ResidentFlash2` e `\ResidentFlash3`, mais `ceconfig.h`, `BSPVersion.txt` e `BSPCodebase.txt` de `Binfs_Part`, para uma pasta nova `\ResidentFlash\AXIABKP` (ou `AXIABKP1` a `AXIABKP9`), com o resultado de cada arquivo em `RELATORIO.TXT`. Só lê as origens e não sobrescreve nada. Limita-se a 8 níveis, 2000 entradas e 256 MiB, preservando 64 MiB livres. Arquivos em uso podem falhar. A cópia pode conter dados pessoais e binários proprietários: mantenha-a fora do repositório. Não é uma imagem do firmware nem um meio de restauração testado. Compilação como a sonda mínima. No GPS, duas execuções copiaram 643 arquivos cada; os três erros foram arquivos de registro em uso (código 32).

Referências das APIs: [GetSystemInfo](https://learn.microsoft.com/en-us/previous-versions/ms960847%28v%3Dmsdn.10%29), [GetSystemMetrics](https://learn.microsoft.com/en-us/previous-versions/ms960850%28v%3Dmsdn.10%29), [SystemParametersInfo](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms940383%28v%3Dmsdn.10%29).
