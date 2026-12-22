# Passagem de serviço: investigação do GPS pelo Windows CE

Estado em 14 de dezembro de 2026. Os detalhes e limites de cada observação estão em [device-evidence.md](device-evidence.md); este documento resume onde o trabalho está e como continuar.

## Orientações do proprietário e estado do workspace

- O objetivo contínuo é prosseguir com a construção do Axia e os itens dos arquivos de planejamento, até funcionar no aparelho. Leia também [ROADMAP.md](../ROADMAP.md), [architecture.md](architecture.md) e as instruções locais antes de decidir a próxima entrega.
- O proprietário prefere agrupar alterações em entregas maiores e autorizou commits sem coautoria. Novos testes devem preferencialmente ser em Rust; o diagnóstico Windows CE existente é uma ferramenta C separada, devido às limitações do alvo e do compilador disponíveis.
- Antes desta entrega, o repositório em `/home/altenrath/axia-embedded-os` estava no commit `39e2352` com alterações e arquivos não rastreados. Verifique `git status` e os diffs antes de trabalhar; preserve o conteúdo existente, inclusive trabalhos feitos por outra sessão.
- O usuário autorizou substituir `AXIATST.EXE` no volume do GPS para testes e aceitou o risco de perder o aparelho, mas a cadeia de boot, a imagem integral e a restauração permanecem desconhecidas. O caminho original do navegador relatado é `\ResidentFlash\IGO\IGO.EXE`. A identidade do executável atualmente instalado deve ser verificada no próprio volume antes de acioná-lo; ele pode criar arquivos.
- O histórico longo desta conversa pode estar resumido em outra sessão. Este documento, o registro de evidências, os diffs e os relatórios originais são o ponto de partida verificável; não assuma que outra conta terá acesso automático ao chat ou aos arquivos locais ignorados pelo Git.

## O que o aparelho informou

| Item | Valor | Origem |
| --- | --- | --- |
| Modelo | Multilaser GP034, placa `YC-101S-V1.1` | etiqueta e serigrafia fotografadas |
| Processador | MStar MSB2531, Cortex-A7, 800 MHz | consulta ao Windows CE |
| Sistema | Windows CE 6.0; BSP `V0.0090` de 2014-07-09 | consulta e textos da imagem |
| Tela | 480 × 272 | consulta ao Windows CE |
| RAM reportada | 99 MiB | consulta ao Windows CE |
| Volumes | `ResidentFlash` (visível por USB), `ResidentFlash2`, `ResidentFlash3`, `Binfs_Part` | registro e listagem |
| Armazenamento | `NandBlk` e `emmc` configurados; o usado não foi identificado | registro |
| Portas seriais | `COM4:`, `COM5:`, `COM8:` (`columbus_serial.dll`) | registro |

Os endereços e interrupções lidos do registro não são um mapa de memória validado.

Os relatórios criados pelo programa na raiz `\ResidentFlash` aparecem no volume USB, o que liga os dois.

## O que não se sabe

- Como o aparelho inicia e se há como carregar outro sistema. A consulta ao carregador retorna erro 50.
- Se o armazenamento é NAND ou eMMC.
- Como obter uma imagem completa do firmware e como restaurá-la. **Sem isso, não gravar nada em área de sistema.**

## Ciclo de trabalho

1. Compilar com o CeGCC mingw32ce 0.59.1:

   ```sh
   export LD_LIBRARY_PATH=/tmp/axia-wince-libs/usr/lib
   /tmp/axia-wince-toolchain/opt/mingw32ce/bin/arm-mingw32ce-gcc -Os -Wall -Wextra \
       -nostdlib -Wl,-e,WinMainCRTStartup tools/wince-diagnostic/backup.c \
       -lcoredll -o target/wince-diagnostic/AXIABKP.EXE
   ```

2. Com o GPS no USB, copiar o executável como `AXIATST.EXE` na raiz do volume, conferir o SHA-256 e desmontar. O menu do aparelho já aponta a navegação para esse nome.
3. No GPS, desconectar o USB, tocar em **Navegação** e aguardar a mensagem final.
4. Reconectar e ler o relatório (texto UTF-16).

Para restaurar o compilador depois de reiniciar o computador (os arquivos em `/tmp` se perdem):

```sh
mkdir -p /tmp/axia-wince-toolchain /tmp/axia-wince-libs
tar -xjf ~/axia-gps-backup/toolchain/axia-cegcc-complete.tar.bz2 -C /tmp/axia-wince-toolchain
for d in ~/axia-gps-backup/toolchain/*.deb; do ar p "$d" data.tar.gz | tar -xz -C /tmp/axia-wince-libs; done
```

## Onde estão os arquivos

- `~/axia-gps-backup/relatorios/`: relatórios `AXIAINFO.TXT` a `AXIA0014.TXT` e `AXNAND.DAT` (cópia de `CheckNANDFlashType.exe`).
- `~/axia-gps-backup/toolchain/`: compilador (SHA-256 `dd7e08204330323fb392b83aeb16abdf9d165eeebd9bcb93dc7f9560b8027470`) e as duas bibliotecas de que ele precisa.
- `target/wince-diagnostic/`: executáveis compilados, fora do Git.

Nada disso deve entrar no repositório: há binários proprietários e podem existir dados pessoais.

## Objetivo

O Axia é um sistema operacional próprio, em Rust, que **substitui** o Windows CE. Não é um aplicativo do CE. Os programas em CE servem só para investigar o aparelho.

## Referência: porte de Linux para um aparelho MStar parecido

[szelep/navio-505-linux](https://github.com/szelep/navio-505-linux) (commit `4016322`) troca o Windows CE por Linux num GoClever Navio 505, com MStar **MSB2521** (ARM926EJ-S). O nosso aparelho informa MSB2531 (Cortex-A7): o processador é outro e nada abaixo está confirmado nele.

- O controle é tomado pelo bootloader do fabricante, *Windows CE EBOOT for MStar Columbus*, acessado por serial (115200 8N1). A opção `D` do menu carrega `NK.nb0` do cartão SD (FAT16) **para a RAM** e executa, sem gravar a NAND.
- O formato aceito é o B000FF do Windows CE.
- O framebuffer fica como o bootloader o deixou, o que permite desenhar na tela sem driver de vídeo.
- Várias opções do menu apagam a NAND. A instalação definitiva usa a opção `X`, que apaga o Windows CE; voltar exige o `XIP.BIN` original.

Indícios de parentesco: nossos drivers se chamam `columbus_*.dll`, e a primeira serial usa o deslocamento `0x7600` nos dois (`0x1F007600` aqui, `0xa0007600` lá).

## Próximos passos

1. **Ouvir a serial da placa.** Fotografar os dois lados em alta resolução, localizar os pontos com multímetro e ligar um adaptador USB-serial de **3,3 V**, só com GND e a saída TX do aparelho. Não ligar alimentação do adaptador nem enviar nada. O log de boot deve mostrar o bootloader, a versão e o chip.
   Candidatos vistos nas fotos (`~/axia-gps-backup/fotos/pontos-candidatos.jpg`): dois pontos redondos com rótulos ilegíveis na tira dourada ao lado do texto `USB` (função não confirmada), e um ponto rotulado `GND` junto ao conector USB, ao lado de outro rotulado `+5V`.
2. Se for o EBOOT Columbus, ligar RX, abrir o menu e usar **somente** a opção de carregar para a RAM, com um kernel Axia mínimo que escreva na serial e pinte a tela. Os endereços de carga saem do log, não da referência.
3. Portar os drivers do Axia: interrupções, temporizador, tela, toque, SD, GPS.
4. Instalar de forma permanente só depois de o Axia rodar pela RAM e de existir um meio testado de restaurar o sistema. **Hoje não temos o `XIP.BIN` deste aparelho.**

Sem acesso à serial, a alternativa é um carregador iniciado de dentro do CE, em modo privilegiado, que põe o Axia na RAM e assume a máquina. Não exige solda, mas falhas não dão diagnóstico. Já comprovamos que um driver próprio pode executar chamadas em modo ARM System privilegiado; a transferência para um kernel Axia e a recuperação após ela continuam não comprovadas.

## Preparação sem o aparelho

### Estado em 16/12: núcleo em modo privilegiado com retorno

Os relatórios `AXDP011`–`AXDP014` registram Rust executando em modo ARM System sob o gerenciador de drivers do CE, leitura dos registradores, uma troca de pilha com retorno e, por fim, uma iteração do `axia-kernel` carregado em RAM, com pilha própria. Em `AXDP014`, o marcador `0x4154001F` reúne retorno do núcleo, restauração do SP, sentinela da pilha intacta, quadro não nulo e liberação da imagem; `DeactivateDevice` retornou sucesso e a chave foi removida. Não foi testado o boot sem CE nem comparação integral do quadro privilegiado. Os endereços de TTBR variam entre execuções; não devem ser fixados como endereços físicos.

No computador Windows, os relatórios até `AXDP014` estão em `C:\Users\Altenrath\axia-gps-backup\relatorios-gps`, com exceção de `AXDP010`, preservado no aparelho e incompleto após a apresentação. O quadro de `AXDP010` foi copiado como `AXKB000.BIN` e convertido para `target/wince-diagnostic/AXKB000.bmp`; o proprietário confirmou a tela sem telemetria. `AXDP002` e `AXDP003` terminaram antes do fim durante a versão com espera; a versão com confirmação visual concluiu em `AXDP004`. O GPS foi observado sem piscada em `AXDP008`.

A última sonda instalada no aparelho é `AXIATST.EXE` correspondente ao `AXDP014`, com `AXQRU014.DLL` e `AXKRN000.BIN`; verificar hashes e nomes antes de substituir. Uma versão que captura o quadro privilegiado (`privileged-kernel-capture-*`) foi compilada como `AXIAP015.EXE` e `AXQRU015.DLL` em `target/wince-diagnostic`, mas não foi instalada nem executada. O carregador usa um formato experimental `AXKP`, que aceita apenas as relocações ARM relativas verificadas pelo empacotador; FNV detecta erros acidentais, não autentica conteúdo. As imagens do teste são carregadas em memória de um processo CE e não devem ser gravadas como firmware.

Uma segunda sonda, `AXIAP016.EXE` e `AXQRU016.DLL`, foi compilada localmente para coletar registradores adicionais de tradução, sem ler tabelas nem memória física. Ela não foi instalada nem executada; não substitui a captura `015`. Em cada execução ela cria o próximo relatório `AXDP` livre, não necessariamente `AXDP016`. Leituras são sequenciais e podem mudar entre chamadas; resultados iguais também não comprovam que o estado permaneceu estável. Ver construção, hashes desta compilação e limitações em [README da ferramenta](../tools/wince-diagnostic/README.md).

O próximo passo concreto é testar a captura privilegiada, comparar seu conteúdo com `AXKB000.BIN`, e em seguida estabelecer um canal independente do CE para observar uma transferência de controle. A prova de pilha não comprova que seja seguro desabilitar a MMU, substituir a tabela de vetores ou interromper serviços do CE. O bootloader, a recuperação integral e os drivers físicos continuam pendentes; ver o roadmap.

Em 22/12/2026, a captura preservada `AXKB000.BIN` foi comparada byte a byte com o quadro RGB565 da versão atual do núcleo no computador: os 261.120 bytes coincidiram. Separadamente, em QEMU Cortex-A7 foi testado um salto sem retorno para uma imagem Rust carregada em RAM, com pilha própria e interrupções mascaradas, a partir do estado de inicialização da máquina virtual. Isso não comprova a transição a partir do CE; a captura privilegiada e um canal independente continuam necessários.

O módulo `axia_render::pitched` copia áreas RGB565 entre buffers limitados com passos positivos ou negativos em cada eixo, inclusive com linhas ou colunas preenchidas. Os testes verificam orientações, recorte e rejeição sem escrita para layouts inválidos. A bancada QEMU ARMv7-A também copia pixels renderizados para um layout sintético. Isso não valida formato, mapeamento, sincronização ou driver da tela do GPS; `GETRAWFRAMEBUFFER`, se disponível, pode usar outro formato ou um ponteiro válido apenas durante a vida do processo CE.

Quando os arquivos do outro computador estiverem disponíveis, preservar os relatórios originais sem sobrescrevê-los, inclusive `AXSTORE.TXT` se tiver sido criado, os relatórios `AXIA*.TXT` e qualquer log serial. Os arquivos podem conter nomes e dados específicos do aparelho; mantenha os originais e imagens proprietárias fora do Git. O log serial, se existir, deve ser identificado como captura desta unidade, sem confundi-lo com registros do aparelho de referência.

Em 16/12, a sonda `store-probe.c` foi compilada nesta máquina em `target/wince-diagnostic/AXIATST.EXE` (SHA-256 `efba6134eff8f59864d68c97ca5ff4711df3e707b5aaba7e4404eac7f802daf2`). Esta versão cria `AXST000.TXT` a `AXST999.TXT` sem sobrescrever resultados; o arquivo PE declara Windows CE GUI e ARM. A inspeção do executável não prova que carregará nem que as consultas funcionarão no GPS. O resultado ainda não foi coletado.

`scripts/b000ff.rs` empacota e verifica imagens B000FF (cabeçalho, registros com soma de bytes e ponto de entrada), com testes. Ele só trata o contêiner: não gera o `ROMHDR` que a referência diz que aquele bootloader exige, não define endereço de carga e não afirma o que o GP034 aceita. Tudo isso depende do log do bootloader. Uso: `rustc --edition 2021 scripts/b000ff.rs -o b000ff`, depois `b000ff pack FLAT OUT BASE ENTRY` e `b000ff check IMAGE`.

Pendência: copiar o volume USB inteiro. A identidade de `AXIATST.EXE` deve ser verificada no GPS antes de cada teste, pois o arquivo é substituído para diferentes sondas.

## Tentativas sem resultado

Atualização: a captura da região XIP ativa está em `/home/altenrath/axia-gps-backup/imagens/AXIAXIP.BIN` (SHA-256 `a0bbc1ccee4cb1e8c76160388588f4d88161728d2179244a82d494b52a0cecfa`). Sua estrutura foi inspecionada; não é backup integral nem imagem de restauração comprovada. Os relatórios até `AXIAKR15.TXT` estão em `/home/altenrath/axia-gps-backup/relatorios/`. Em 15/12 foi instalada em `AXIATST.EXE` a sonda `store-probe.c` (SHA-256 `b71974c00edb8c6b51ca28817c9e23bc6a0396ac8e4d31e54b838e000a1755f2`), que consulta display e stores e gera `AXSTORE.TXT`; ainda não há resultado do aparelho. A cópia anterior do executável está em `~/axia-gps-backup/AXIATST-captura-xip.EXE`. Ver `docs/device-evidence.md` para a cadeia de evidências.

- `CeGetVolumeInfo` não existe nessa imagem.
- DLLs de ROM em `\Windows` não podem ser copiadas como arquivos comuns.
- Ligar Rust a um executável CE: a biblioteca gerada para `thumbv7a-pc-windows-msvc` não é reconhecida pelas ferramentas do CeGCC.
