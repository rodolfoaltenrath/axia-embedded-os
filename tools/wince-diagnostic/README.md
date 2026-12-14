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

Referências das APIs: [GetSystemInfo](https://learn.microsoft.com/en-us/previous-versions/ms960847%28v%3Dmsdn.10%29), [GetSystemMetrics](https://learn.microsoft.com/en-us/previous-versions/ms960850%28v%3Dmsdn.10%29), [SystemParametersInfo](https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms940383%28v%3Dmsdn.10%29).
