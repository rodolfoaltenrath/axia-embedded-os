# Evidências públicas e observações da unidade

Este documento separa informações publicadas sobre um modelo das observações da unidade que receberia o Axia. Em 14 de dezembro de 2026 foi possível examinar um volume removível apresentado pela unidade, mas seu modelo, placa e cadeia de boot ainda não foram confirmados. Não use essas informações como mapa de memória, pinagem, procedimento de gravação ou prova de compatibilidade.

## Volume conectado: observação somente de leitura

Em 14 de dezembro de 2026, no Windows, `E:\` apareceu como volume FAT32 removível de aproximadamente 3,42 GiB, associado a um dispositivo USB identificado pelo sistema como `Mstar`. Esse nome é uma identificação da interface de armazenamento apresentada ao computador; por si só não identifica o processador, a placa ou o fabricante de todos os componentes. Não foi feita escrita no volume durante a inspeção.

- A raiz continha `Drive`, `Maps`, `Res` e `igo`, além do diretório de metadados do Windows. `Drive\WindowsCE` contém o navegador Sygic e bibliotecas de suporte; `igo` contém outro navegador e seus recursos. A configuração do Sygic identifica distribuição associada à Multilaser, o que não comprova a marca ou o modelo da unidade.
- Os cabeçalhos PE de `Drive.exe`, `DriveCore.dll`, `DRIVERS\Default\Driver.dll` e `igo\igo.exe` informam arquitetura ARM (`0x01c0`) e subsistema Windows CE (`9`); `Device.dll` e `SDCARD.DLL` informam tipo Thumb (`0x01c2`). Isso caracteriza os arquivos, sem comprovar a revisão do processador nem a versão efetivamente instalada do sistema. As versões de subsistema declaradas nos arquivos são requisitos dos executáveis, não uma leitura da versão em execução.
- `Drive\WindowsCE\Settings.ini` seleciona `Default\Driver.dll`, autodetecção da porta GPS e `colorMode=RGB565` para o aplicativo Sygic. A configuração `tmc=COM7:,38400;3` refere-se a TMC e não identifica a porta GPS. `igo\SYS.TXT` também define porta e taxa automáticas; `igo\SAVE\system.ini` registra `baud="57600"`, sem porta GPS nesse trecho. Esses arquivos podem ter sido copiados de outra instalação e não confirmam o hardware ou um protocolo ativo.
- A pasta `DRIVERS\Default` integra a instalação do aplicativo; o nome e a presença das DLLs não demonstram que sejam drivers de kernel, código-fonte, ou que possam ser reutilizadas pelo Axia bare metal. Não foram encontrados nomes de imagens de boot como `nk.bin`, `eboot`, `xldr` ou `u-boot` na busca recursiva pelos arquivos acessíveis; isso não exclui firmware com outro nome, em partição não montada ou em memória não exposta por USB.
- SHA-256, para reconhecer os arquivos examinados sem copiá-los ao repositório: `Drive.exe` = `d344c97d3f9962bf5a7aee20ee856d54c4ffb9088a48f90f52043697fad8a057`; `DRIVERS\Default\Driver.dll` = `9ad7c0182c41f0bf6e62114525be26c5893140ca7030501b37ee28cb1fbc0666`; `igo\igo.exe` = `8b058d14126a06607e0ec61419652500f3632918e1c6b49c613fd402aefea41d`.

O conjunto exposto parece ser principalmente aplicativos e dados de navegação, não uma cópia comprovadamente completa do Windows CE ou do firmware. Ainda é necessário confirmar a etiqueta do aparelho, a versão em execução, o caminho de boot e a existência de armazenamento não exposto. Preservar uma cópia do volume e comprovar um caminho de recuperação antes de qualquer alteração no dispositivo.

## Fonte e alcance

Uma [reprodução de manual atribuído à Lenoxx para GP-430, GP-435 e GP-500](https://manualzilla.com/doc/6099143/manual-de-instru%C3%A7%C3%A3o) inclui uma tabela de especificações e identifica o distribuidor Lenoxx. A página é hospedada por terceiros, não pelo fabricante; a transcrição mistura colunas e trechos de páginas. Uma [segunda reprodução](https://manualzz.com/doc/5880841/lenoxx-gp-430--gp-435--gp-500-gps-manual-do-usu%C3%A1rio) parece reproduzir o mesmo documento e não constitui confirmação independente do hardware. Consulta realizada em 12 de dezembro de 2026.

| Item | Indicação na reprodução do manual | Estado para o projeto |
| --- | --- | --- |
| Identificação | O documento menciona GP-430, GP-435 e GP-500. | Não confirma o modelo, sufixo ou revisão da unidade disponível. Não extrapolar automaticamente para GP-430A. |
| Processador | MediaTek MT3351/C, família ARM11, com faixa anunciada de 468 a 533 MHz. | Hipótese documental; ainda não confirma o chip, variante, frequência ou núcleo específico da unidade. |
| Tela | Para GP-430, LCD TFT de 4,3 polegadas; a tabela também informa 480 × 272 pixels. | Hipótese documental; controlador, interface e área visível ainda não identificados. |
| RAM | A transcrição usa `128Mb` para DDR2 SDRAM. | A grafia de unidade precisa ser conferida na fonte original e na unidade; não converter automaticamente para capacidade em bytes. |
| Armazenamento | A transcrição usa `4 Gb` para a memória interna. | Unidade, tipo, capacidade utilizável, partições e isolamento dos blocos permanecem desconhecidos. |
| GPS | A tabela cita o receptor MT3328. | Não comprova protocolo, porta, taxa, ligação ou disponibilidade da saída GPS na unidade. |
| Sistema de fábrica | A transcrição menciona Windows CE 6.0. | Versão instalada, cadeia de boot e mecanismos de recuperação precisam ser verificados no aparelho. |

A tabela reúne informações de mais de um modelo. A transcrição também cita tela resistiva e interfaces USB e cartão, mas a ordem extraída não permite atribuir todas as características com segurança ao GP-430. A cópia informa que as especificações podem mudar; uma etiqueta ou tela de informações da unidade é evidência mais específica do que o nome de um anúncio.

## Evidências necessárias antes de um alvo físico

- Registrar modelo completo e sufixo da etiqueta, versão ou revisão visível, e fotografias externas suficientes para distinguir a unidade. Dados pessoais e números de série podem ser ocultados em material compartilhado.
- Registrar o comportamento de inicialização e as informações de sistema disponibilizadas pela interface original, sem acionar restauração de fábrica ou atualização. Anotar qual observação veio diretamente da unidade e qual veio apenas do manual.
- Identificar a placa, marcações dos componentes, display, entrada e interfaces com evidência apropriada, incluindo revisão da placa. Não inferir registradores ou pinagem apenas pelo nome comercial.
- Identificar capacidade, organização e meios de leitura do armazenamento; preservar uma cópia verificável do firmware e documentar um caminho de recuperação **antes** de considerar alterações. Uma cópia de arquivos expostos pelo sistema não prova ser uma imagem completa de boot ou da memória.
- Verificar alimentação, bateria, interface elétrica e condições de uso com documentação e medições adequadas antes de conectar equipamentos. Não presumir que a porta USB, um contato exposto ou a alimentação automotiva tenha uma função ou tensão específica.
- Registrar origem, data, versão e método de cada evidência, diferenças entre ela e o manual e o que ainda não foi confirmado. Protocolos de GPS e diagnóstico do veículo precisam de evidência própria; o manual não comprova OBD-II.

## Consequência para a implementação atual

A bancada ARMv6 usa uma máquina Raspberry Pi **emulada** para exercitar código `no_std`, framebuffer, interrupções e temporização. A indicação de ARM11 no manual torna a família de arquitetura relevante para investigação, mas não identifica os periféricos MediaTek, a inicialização ou o mapa de memória da unidade. Nenhum endereço ou driver do `raspi0` deve ser levado ao aparelho por analogia. Os alvos QEMU e o simulador continuam sendo bancadas experimentais, e o dispositivo continua sem suporte físico validado.
