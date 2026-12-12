# Evidências públicas e identificação do GP-430

Este documento separa informações publicadas sobre um modelo das evidências da unidade que receberia o Axia. **A unidade do projeto ainda não foi identificada nem testada.** Não use as informações abaixo como mapa de memória, pinagem, procedimento de gravação ou prova de compatibilidade.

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
