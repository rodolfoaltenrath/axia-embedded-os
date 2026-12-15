# Diagnóstico para Windows CE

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

`root-info.c` lista até oito nomes de pastas na raiz do Windows CE, com contagem total, erro de enumeração e `~` em nomes que excedem 20 caracteres. Uma pasta pode ser um volume montado, mas sua presença não comprova o tipo ou o layout da memória; volumes não montados não aparecem necessariamente. A ferramenta não lê conteúdo de arquivos nem modifica o aparelho. Os nomes podem revelar informações pessoais: revise a tela antes de compartilhá-la. Compile como a sonda mínima, substituindo o arquivo-fonte e o nome de saída. Ainda não foi testada no GPS.

`disk-devices.c` consulta dinamicamente [FindFirstDevice](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa447798%28v%3Dmsdn.10%29) e FindNextDevice para listar até oito nomes legados `DSK*` ativos. Exibe a contagem e o código final bruto, ou informa que a API está indisponível. No GPS, o proprietário informou zero discos e código 18 (`ERROR_NO_MORE_FILES`), compatível com nenhuma correspondência para esse padrão. Compilar com `-DAXIA_ALL_DEVICES` procura todos os nomes legados, exibindo os oito primeiros; o proprietário relatou 44 itens nessa busca. A ausência de nomes não comprova ausência de armazenamento: dispositivos podem usar outros nomes ou não estar registrados. A ferramenta não abre discos, lê setores ou altera o dispositivo. Compile como a sonda mínima, substituindo o arquivo-fonte e o nome de saída.

`sd-device-info.c` consulta o caminho de registro associado aos nomes `SDC1:` e `SDH1:` por `FindFirstDevice`, sem abrir os dispositivos nem acessar seu conteúdo. Se o caminho exceder 54 caracteres, mostra apenas o final precedido de `~`; um nome ou caminho vazio não identifica a função do controlador ou a memória física. Os resultados relatados pelo proprietário estão em `docs/device-evidence.md`; compile como a sonda mínima.

`sd-driver-info.c` lê o valor `Dll` de duas chaves de registro observadas para `SDC1:` e `SDH1:`. O valor pode estar ausente ou não corresponder a um driver utilizável diretamente pelo Axia. A sonda não abre os dispositivos nem grava no registro; compile como a sonda mínima. Ainda não foi testada no GPS.

`inventory.c` reúne as consultas em um relatório UTF-16LE na raiz `\ResidentFlash`: cria `AXIAINFO.TXT` ou, se já existir, `AXIAINF1.TXT` até `AXIAINF9.TXT`, sem sobrescrever arquivos. Registra sistema, CPU, memória, resolução, diretórios da raiz e até 256 nomes legados de dispositivos com as chaves e DLLs informadas pelo Windows CE; por fim, tenta a consulta opcional de boot já usada antes. Cada registro é sincronizado antes da próxima consulta, para preservar resultados parciais quando possível. A presença de `[FIM DO INVENTARIO]` indica que o programa chegou ao final, não que todas as consultas tenham funcionado ou que o firmware tenha sido copiado. O relatório pode conter nomes de pastas e de configuração específicos do aparelho; revise-o antes de compartilhá-lo. A ferramenta cria somente o relatório, não altera registro ou firmware nem lê setores. Compilação como a sonda mínima. Ainda não foi testada no GPS.

A versão ampliada enumera até 64 valores de cada chave selecionada de configuração dos drivers e do Storage Manager, registrando strings e números e apenas tipo/tamanho para dados de outros tipos. Valores grandes ou consultas malsucedidas são reportados como erros. Nomes e valores podem conter informações específicas da unidade; registradores, interrupções e endereços eventualmente exibidos não estão validados para uso direto pelo Axia. Essa ampliação ainda não foi executada no GPS; a versão anterior produziu três relatórios completos.

Referências das APIs: [GetSystemInfo](https://learn.microsoft.com/en-us/previous-versions/ms960847%28v%3Dmsdn.10%29), [GetSystemMetrics](https://learn.microsoft.com/en-us/previous-versions/ms960850%28v%3Dmsdn.10%29), [SystemParametersInfo](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms940383%28v%3Dmsdn.10%29).
