# Evidências públicas e observações da unidade

Este documento separa observações da unidade, informações relatadas e características ainda não confirmadas. Uma etiqueta interna indica **Multilaser GP034**; há evidência de que o modelo comercial tem tela de 4,3 polegadas, embora a diagonal desta unidade ainda não tenha sido medida. A placa tem uma identificação visível, mas o processador e a cadeia de boot ainda não foram identificados. Não use essas informações como mapa de memória, pinagem, procedimento de gravação ou prova de compatibilidade.

## Fotografias da unidade aberta

Em 14 de dezembro de 2026 o proprietário compartilhou duas fotografias, examinadas em resolução original. Elas não foram adicionadas ao repositório. As marcações são observações visuais e não estabelecem que todas as peças sejam originais:

| Evidência | Observação e limite |
| --- | --- |
| `foto 1.jpeg` | Etiqueta interna com marca Multilaser, `GP034`, `RS239`, `2014` e `QC PASS`. O código aponta para o modelo, mas uma etiqueta interna isolada não garante a identidade de todas as peças. |
| `foto 2.jpg` | Na placa lê-se `YC-101S-V1.1`, junto a `E213371`, `94V-0` e `RoHS`. A primeira parece ser uma identificação e revisão da placa; não identifica o SoC. `94V-0` refere-se à classificação de inflamabilidade, não ao processador. |
| `foto 2.jpg` | O alto-falante está marcado `4Ω 1.5W`; a bateria, `3.7V`, `650mAh` e `20141105`. São marcações dos componentes fotografados, não medições de estado ou capacidade. |
| `foto 2.jpg` | Um cabo flat, fitas e áreas metálicas estão visíveis. As fotos não identificam os chips, o controlador ou a resolução do LCD, nem a função do fio fino de cobre. |

Para reconhecer os arquivos originais, seus SHA-256 são `0618f4369d02c6d56b9f369cc1d03a166aaf9705326fdf23368bbdf6ee8e2ae6` (`foto 1.jpeg`) e `1570394c20409a3f7bc01c4318b1e7526651ac68db135a490c5b7e61d684d9f1` (`foto 2.jpg`). A semelhança entre `101S` na placa e `101s` na ROM relatada é uma pista, não comprova relação entre elas.

Uma [página comercial do GP034](https://www.pontocom.info/?n=GPS+TELA+4.3+C%2FTV+FM+%28GP034%29&visualizaProduto=80231) descreve tela de 4,3 polegadas, bateria de 3,7 V/650 mAh e alto-falante de 1,5 W, coerentes com o modelo da etiqueta e com as marcações fotografadas. É fonte de terceiro, não uma medição desta unidade. O resultado de busca de um [catálogo da Multilaser](https://mkt.multilaser.com.br/emkt/mkt/2017/catalogos-2017/1edicao-online/catalogo_web.pdf#page=132) também associa GP034 a 4,3 polegadas, mas o PDF não pôde ser aberto diretamente na consulta de 14/12/2026. Para confirmar a tela instalada, medir a diagonal da área visível: 4,3 polegadas correspondem a 10,92 cm; 5 polegadas, a 12,70 cm. A diagonal não determina a resolução em pixels.

## Informações relatadas pelo proprietário

Em 14 de dezembro de 2026 o proprietário informou que a tela de informações da unidade apresenta `Rom Version: V.101s.710110.140709`, `APP Version: V1.3.01.1.0.S.14.09.16`, `RAM 128M` e `Flash Size: 4GB`. Esses valores são transcrição do proprietário, não leitura direta feita pelo projeto; a unidade de `128M`, a RAM disponível e o layout da flash ainda precisam de confirmação. A diagonal anunciada anteriormente como 5 polegadas também precisa de medição. Identificadores individuais e código de barras não são reproduzidos neste documento público.

O alvo anterior foi identificado erroneamente como Lenoxx GP-430. Trata-se de outro aparelho: as especificações do GP-430, incluindo processador, GPS e resolução de tela, não podem ser atribuídas ao Tracker TV.

## Volume conectado: observação somente de leitura

Em 14 de dezembro de 2026, no Windows, `E:\` apareceu como volume FAT32 removível de aproximadamente 3,42 GiB, associado a um dispositivo USB identificado pelo sistema como `Mstar`. Esse nome é uma identificação da interface de armazenamento apresentada ao computador; por si só não identifica o processador, a placa ou o fabricante de todos os componentes. Não foi feita escrita no volume durante a inspeção.

O dispositivo USB de armazenamento associado foi apresentado como `VID_1B20&PID_FFFF`; o identificador individual não é registrado aqui. O Windows exibiu o disco de cerca de 3,68 bilhões de bytes como `MBR` e sua partição em `E:` com deslocamento zero e tipo `FAT16`, enquanto `Get-Volume` identificou o sistema de arquivos montado como `FAT32`. Essas são saídas distintas das ferramentas, não uma identificação confiável do layout físico; é necessário investigar a divergência antes de interpretar ou modificar estruturas de partição. Outra unidade lógica associada apareceu sem mídia.

- A raiz continha `Drive`, `Maps`, `Res` e `igo`, além do diretório de metadados do Windows. `Drive\WindowsCE` contém o navegador Sygic e bibliotecas de suporte; `igo` contém outro navegador e seus recursos. A configuração do Sygic identifica distribuição associada à Multilaser, o que não comprova a marca ou o modelo da unidade.
- Os cabeçalhos PE de `Drive.exe`, `DriveCore.dll`, `DRIVERS\Default\Driver.dll` e `igo\igo.exe` informam arquitetura ARM (`0x01c0`) e subsistema Windows CE (`9`); `Device.dll` e `SDCARD.DLL` informam tipo Thumb (`0x01c2`). Isso caracteriza os arquivos, sem comprovar a revisão do processador nem a versão efetivamente instalada do sistema. As versões de subsistema declaradas nos arquivos são requisitos dos executáveis, não uma leitura da versão em execução.
- `Drive\WindowsCE\Settings.ini` seleciona `Default\Driver.dll`, autodetecção da porta GPS e `colorMode=RGB565` para o aplicativo Sygic. A configuração `tmc=COM7:,38400;3` refere-se a TMC e não identifica a porta GPS. `igo\SYS.TXT` também define porta e taxa automáticas; `igo\SAVE\system.ini` registra `baud="57600"`, sem porta GPS nesse trecho. Esses arquivos podem ter sido copiados de outra instalação e não confirmam o hardware ou um protocolo ativo.
- A pasta `DRIVERS\Default` integra a instalação do aplicativo; o nome e a presença das DLLs não demonstram que sejam drivers de kernel, código-fonte, ou que possam ser reutilizadas pelo Axia bare metal. Não foram encontrados nomes de imagens de boot como `nk.bin`, `eboot`, `xldr` ou `u-boot` na busca recursiva pelos arquivos acessíveis; isso não exclui firmware com outro nome, em partição não montada ou em memória não exposta por USB.
- SHA-256, para reconhecer os arquivos examinados sem copiá-los ao repositório: `Drive.exe` = `d344c97d3f9962bf5a7aee20ee856d54c4ffb9088a48f90f52043697fad8a057`; `DRIVERS\Default\Driver.dll` = `9ad7c0182c41f0bf6e62114525be26c5893140ca7030501b37ee28cb1fbc0666`; `igo\igo.exe` = `8b058d14126a06607e0ec61419652500f3632918e1c6b49c613fd402aefea41d`.

O conjunto exposto parece ser principalmente aplicativos e dados de navegação, não uma cópia comprovadamente completa do Windows CE ou do firmware. Ainda é necessário confirmar a etiqueta do aparelho, a versão em execução, o caminho de boot e a existência de armazenamento não exposto. Preservar uma cópia do volume e comprovar um caminho de recuperação antes de qualquer alteração no dispositivo.

O proprietário informou que o menu original apresenta `\ResidentFlash\IGO\IGO.EXE` como origem de navegação. Existe um arquivo `igo\igo.exe` no volume copiado, com o mesmo caminho relativo; o registro `igo\crash.txt` também contém referências históricas a `\ResidentFlash\IGO\IGO.map`. Esses indícios são compatíveis com o volume exposto corresponder ao armazenamento chamado `ResidentFlash` no Windows CE, mas ainda não comprovam esse mapeamento nem que o registro de erro pertença à execução atual. O caminho informado identifica o aplicativo de navegação selecionado no menu, não o carregador de boot do aparelho. A configuração deve ser preservada durante a investigação.

Em 14 de dezembro de 2026 o proprietário tentou selecionar `AxiaDiagnostic.exe` como origem de navegação. Um vídeo mostra `\ResidentFlash\AxiaDiagnostic.exe` no campo e, após voltar ao menu e tocar em Navegação, a mensagem “Configurar caminho de navegação”. Segundo o proprietário, o navegador original voltou a abrir ao restaurar seu caminho, mas a tentativa com nome curto e a primeira tentativa com a sonda mínima também falharam. Não se sabe se o menu verificou o caminho ou tentou iniciar o processo nessas tentativas.

Na inspeção posterior do volume por USB foram encontradas, na lixeira do dispositivo, cópias de diagnósticos Axia com zero bytes. Não é possível estabelecer se já estavam vazias no momento das tentativas. Foi então gravada na raiz uma cópia de `AXIATST.EXE` com 4.695 bytes e SHA-256 `7fafeaa1e2ef7f0c2a3a1a45d0923987cb3946cfd25e8fd6a7863d7333cc1c76`, igual ao arquivo compilado, e o volume foi desmontado. O proprietário relatou que o GPS exibiu a mensagem esperada da sonda. Isso comprova a abertura dessa sonda na unidade, não a execução do diagnóstico completo, a identidade do SoC ou a compatibilidade com o kernel Axia.

O proprietário relatou que o diagnóstico completo apresentou Windows CE `6.0`, build `0` e plataforma ID `3`, mas fechou ao avançar. Uma sonda posterior exibiu na consulta `GetSystemInfo`: tipo de processador `2577`, nível `4` e revisão `3`. Esses são valores reportados pelo sistema e transcritos pelo proprietário, não a leitura da marcação de um chip. O valor `2577` corresponde à constante histórica `PROCESSOR_STRONGARM` em [cabeçalhos associados a Windows CE](https://android.googlesource.com/platform/external/lzma/%2B/d28ba0e4efc0c70226159a711c86e792ba623bdd/CPP/Windows/SystemInfo.cpp); a [documentação da Microsoft](https://learn.microsoft.com/en-us/previous-versions/ms942639%28v%3Dmsdn.10%29) considera `dwProcessorType` obsoleto. Isso não prova que o SoC físico seja um modelo StrongARM específico nem identifica seus controladores. Os valores de nível e revisão devem ser interpretados no contexto da arquitetura informada pelo sistema, ainda não capturada nessa sonda.

Posteriormente, o proprietário relatou que, ao iniciar a navegação, apareceu uma mensagem identificando `Sygic Drive 10s-15g-1-MLBRV14PND`. A mesma identificação de produto aparece em `Drive\WindowsCE\Software.ini` da cópia local. Em contrapartida, o arquivo copiado `igo\igo.exe` contém referências textuais a iGO e Nav N Go; uma busca simples por texto ASCII e UTF-16 não encontrou nele o nome Sygic nem essa identificação de produto. A observação sugere que a execução apresentada envolve o Sygic, mas a relação com o caminho configurado para iGO permanece sem explicação: não foi confirmado qual executável foi efetivamente iniciado, se o menu aplicou a configuração ou se há outro mecanismo de encaminhamento.

## DLLs de integração do navegador

Em 14 de dezembro de 2026, a análise estática foi realizada sobre a cópia local verificada, sem executar as DLLs. `Settings.ini` do Sygic contém uma seção `[Drivers]` com caminhos para `Default\Driver.dll` e `Default\Device.dll`; há um comentário junto ao segundo caminho dizendo para não usá-lo. Isso documenta a configuração, mas não prova que a DLL tenha sido carregada na unidade ou em que momento.

`Device.dll` é uma biblioteca PE para Windows CE/ARM com importações por ordinal de `COREDLL.dll`. Ela exporta `KernelGetDebugInfo`, `KernelGetEngineId` e `KernelGetMemoryId` e contém referências textuais a `KernelIoControl`, `coredll.dll` e nomes genéricos de armazenamento. Também há padrões de identificadores parcialmente mascarados; sua finalidade e relação com a unidade não foram confirmadas. O nome `Kernel` nas exportações não prova que seja um componente de inicialização ou um driver de kernel. A análise das exportações e referências não encontrou evidência de que essa DLL controle o boot; não descarta funcionalidades não identificadas pela análise estática.

`Driver.dll` exporta funções com nomes relacionados a GPS, bateria, iluminação e volume, e contém textos com uma lista de portas COM e taxas de comunicação. Esses elementos sugerem uma interface entre o navegador e serviços do Windows CE; a lista representa opções presentes no arquivo, não a porta ou taxa efetivamente usadas pelo aparelho. As tabelas de importação estática examinadas de `Drive.exe`, `DriveCore.dll` e `Library.dll` não citam diretamente as duas DLLs; carregamento dinâmico não foi confirmado nem descartado. SHA-256 da cópia analisada de `Device.dll`: `b75e99761f3aeb9aff69597162e42da3c47389ee74b820167283889facf39edb`.

### Levantamento das bibliotecas acessíveis

Em 14 de dezembro de 2026 foram examinados os cabeçalhos PE, as tabelas de importação e exportação das 41 DLLs da cópia local, usando `llvm-readobj`; nomes selecionados também foram procurados como texto ASCII e UTF-16 nos arquivos do Sygic. Todas declaram o subsistema Windows CE GUI, com tipo ARM (`0x01c0`) ou Thumb (`0x01c2`). Isso descreve os binários distribuídos, não a versão do Windows CE em execução nem a revisão da CPU. A análise foi estática, sem carregar ou executar os programas.

| Arquivos | Indícios observados | Limite da conclusão |
| --- | --- | --- |
| `DRIVERS\Default\Device.dll`, `SDCARD.DLL`, `SDCARD60.DLL` | As três exportam `KernelGetDebugInfo`, `KernelGetEngineId` e `KernelGetMemoryId`, com importações de `COREDLL.dll` por ordinal. São arquivos diferentes, com hashes distintos. | A interface comum sugere alternativas de integração de identidade; os nomes e a interface não demonstram que controlem a inicialização nem que estejam em uso. O sufixo `60` não confirma a versão instalada do sistema. |
| `DRIVERS\Default\Driver.dll` | Exporta 15 funções, incluindo operações de GPS, bateria, brilho, volume e espera; importa `COREDLL.dll` por ordinal. | Os nomes descrevem a interface oferecida ao aplicativo, sem estabelecer registradores, protocolos ou dispositivos físicos reais. |
| `Library.dll` | Contém os textos `Device.dll`, `Driver.dll` e nomes de funções exportadas, inclusive `KernelGetMemoryId`, `KernelGpsOpen` e `KernelSetBacklight`. | A associação reforça a hipótese de integração pelo aplicativo, mas a presença de texto não prova carregamento dinâmico, chamada ou execução na unidade. |
| `TMC.DLL`, bibliotecas `TMC*` e `igo\GPSTMC.DLL` | Exportações relacionadas a mensagens TMC, receptor, sintonia e, em algumas variantes, dados GPS/NMEA. `TMCGNS.DLL` e `GPSTMC.DLL` têm 30 exportações e hashes diferentes. | A distribuição de variantes não comprova receptor TMC, protocolo GPS ou porta ativa neste aparelho. |
| Bibliotecas `Loq*`, `LTTS*`, `TTS.DLL`, `VAUTOV5.DLL`, `babiledll.dll` e `NSCUBE.DLL` | Nomes e exportações relacionadas a texto, voz e síntese de fala. | São indícios de componentes de áudio dos navegadores, não identificação de hardware. |
| `DriveCore.dll`, `Library.dll`, `LIBCWCE.DLL` | Bibliotecas gerais dos aplicativos, com numerosas exportações; `DriveCore.dll` importa estaticamente `Library.dll`. | Não constituem, por si, uma imagem do sistema ou evidência do caminho de boot. |

O levantamento identifica interfaces e famílias funcionais, mas não é uma engenharia reversa completa de todas as rotinas. Os binários proprietários e dados pessoais da cópia permanecem fora do repositório.

## Referência histórica: manual de outro aparelho

Esta referência foi pesquisada quando se acreditava que o alvo seria um Lenoxx GP-430. **Ela não descreve o Multilaser Tracker TV e suas especificações não devem orientar a implementação para a unidade atual.** É mantida apenas para explicar o histórico do projeto.

Uma [reprodução de manual atribuído à Lenoxx para GP-430, GP-435 e GP-500](https://manualzilla.com/doc/6099143/manual-de-instru%C3%A7%C3%A3o) inclui uma tabela de especificações e identifica o distribuidor Lenoxx. A página é hospedada por terceiros, não pelo fabricante; a transcrição mistura colunas e trechos de páginas. Uma [segunda reprodução](https://manualzz.com/doc/5880841/lenoxx-gp-430--gp-435--gp-500-gps-manual-do-usu%C3%A1rio) parece reproduzir o mesmo documento e não constitui confirmação independente do hardware. Consulta realizada em 12 de dezembro de 2026.

Essas reproduções descrevem outros modelos. Nenhuma de suas características de processador, GPS, memória, resolução ou versão do sistema é evidência para o Tracker TV.

## Evidências necessárias antes de um alvo físico

- Complementar a etiqueta interna com identificação externa, medir a diagonal visível e registrar fotografias suficientes para distinguir a unidade. Dados pessoais e números de série podem ser ocultados em material compartilhado.
- Registrar o comportamento de inicialização e as informações de sistema disponibilizadas pela interface original, sem acionar restauração de fábrica ou atualização. Anotar qual observação veio diretamente da unidade e qual veio apenas do manual.
- Complementar a identificação `YC-101S-V1.1` com marcações dos chips, display, entrada e interfaces; fotografar o outro lado da placa quando possível, sem forçar cabos ou remover blindagens soldadas. Não inferir registradores ou pinagem apenas pelo nome comercial.
- Identificar capacidade, organização e meios de leitura do armazenamento; preservar uma cópia verificável do firmware e documentar um caminho de recuperação **antes** de considerar alterações. Uma cópia de arquivos expostos pelo sistema não prova ser uma imagem completa de boot ou da memória.
- Verificar alimentação, bateria, interface elétrica e condições de uso com documentação e medições adequadas antes de conectar equipamentos. Não presumir que a porta USB, um contato exposto ou a alimentação automotiva tenha uma função ou tensão específica.
- Registrar origem, data, versão e método de cada evidência, diferenças entre ela e o manual e o que ainda não foi confirmado. Protocolos de GPS e diagnóstico do veículo precisam de evidência própria; o manual não comprova OBD-II.

## Consequência para a implementação atual

A bancada ARMv6 usa uma máquina Raspberry Pi **emulada** para exercitar código `no_std`, framebuffer, interrupções e temporização. Os aplicativos ARM encontrados no volume não identificam o núcleo do Tracker TV nem demonstram compatibilidade com ARMv6; o manual do GP-430 não se aplica ao aparelho. Nenhum endereço ou driver do `raspi0` deve ser levado ao dispositivo por analogia. Os alvos QEMU e o simulador continuam sendo bancadas experimentais, e o aparelho permanece sem suporte físico validado.
