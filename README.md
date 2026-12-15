<div align="center">

<img src="assets/brand/app-icon.svg" alt="Axia Embedded OS" width="112" height="112">

# Axia Embedded OS

**A digital car dashboard, written in Rust, being built to run on a small GPS unit.**

Speed, engine, battery and trip on one clean screen. It runs today on your computer, in a simulator,
with example data.

[![CI](https://github.com/rodolfoaltenrath/axia-embedded-os/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/rodolfoaltenrath/axia-embedded-os/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-1.89%2B-B7410E?logo=rust&logoColor=white)](docs/guia-do-desenvolvedor.md)
[![Simulator](https://img.shields.io/badge/Simulator-Linux%20%7C%20Windows-51A2DA)](#english)
[![ARM](https://img.shields.io/badge/ARM-tested%20in%20QEMU-0091BD?logo=arm&logoColor=white)](docs/architecture.md)
[![License: GPL v3](https://img.shields.io/badge/License-GPL--3.0-3DA639)](LICENSE)
[![Status: experimental](https://img.shields.io/badge/Status-experimental-orange)](ROADMAP.md)

[English](#english) · [Português](#portugues) · [Español](#espanol)

<br>

<img src="docs/screenshots/painel-inicio.png" alt="Home screen: speed 65 km/h, engine temperature, battery voltage, outside temperature and trip distance" width="100%">

<sub>The home screen: speed, engine temperature, battery, outside temperature and trip distance.</sub>

<br><br>

<table>
<tr>
<td width="50%"><img src="docs/screenshots/painel-motor.png" alt="Engine screen: revolutions, temperature and voltage with bars" width="100%"></td>
<td width="50%"><img src="docs/screenshots/painel-viagem.png" alt="Trip screen: distance, time and average speed" width="100%"></td>
</tr>
<tr>
<td align="center"><sub><b>Engine</b>: revolutions, temperature, voltage</sub></td>
<td align="center"><sub><b>Trip</b>: distance, time, average speed</sub></td>
</tr>
<tr>
<td><img src="docs/screenshots/modo-noite.png" alt="The home screen in night colours, dimmed" width="100%"></td>
<td><img src="docs/screenshots/modo-contraste.png" alt="The home screen in high contrast" width="100%"></td>
</tr>
<tr>
<td align="center"><sub><b>Night</b>: dimmer, to avoid glare</sub></td>
<td align="center"><sub><b>High contrast</b>: stronger colours</sub></td>
</tr>
<tr>
<td><img src="docs/screenshots/aviso-alerta.png" alt="Warning state: speed and engine temperature show dashes and the footer reads system on alert" width="100%"></td>
<td><img src="docs/screenshots/sem-dados.png" alt="No data: every reading shows dashes and the footer reads system unavailable" width="100%"></td>
</tr>
<tr>
<td align="center"><sub><b>Warning</b>: a doubtful reading shows as <code>--</code></sub></td>
<td align="center"><sub><b>No data</b>: nothing is made up</sub></td>
</tr>
</table>

<sub>All images come from the project's own renderer, with example data. They are not photos of a device.
The interface is in Portuguese.</sub>

</div>

---

<a id="english"></a>

## English

### What is it?

Think of the instrument panel of a car, shown on a small screen. Axia is the program that draws that
panel and decides what can be trusted on it.

The goal is to run it directly on a **Multilaser GP034**, a GPS navigator advertised with a 4.3-inch screen
(the actual unit has not yet been measured),
without Android or Windows underneath. That is what "embedded operating system" means here. **This
has not happened yet**: an accessible device volume has been inspected, but the hardware and boot
process still need identification, and no number on screen comes from a real car.

### What it already does

- **Three screens**: home, engine and trip. Swipe sideways to move between them.
- **Honest readings**: when a sensor stops answering, the value becomes `--` instead of freezing on
  the last number.
- **Backup source**: if the main speed source fails, a second one can take over, and the panel says
  something is wrong.
- **Trip computer**: distance, time and average. If part of the way could not be measured, the screen
  shows `--` instead of a guess.
- **Day, night and high contrast** colours.
- **Light**: the test programs for ARM chips take less than 200 KB, plus about 260 KB of memory,
  nearly all of it the picture on screen.

### Try it on your computer

You need [Rust](https://www.rust-lang.org/tools/install) 1.89 or newer. On Linux, also install the
window libraries (`libxkbcommon-devel wayland-devel` on Fedora, `libxkbcommon-dev libwayland-dev` on
Ubuntu, plus `pkg-config`).

```sh
git clone https://github.com/rodolfoaltenrath/axia-embedded-os.git
cd axia-embedded-os
cargo run -p axia-simulator
```

Start with night mode and high contrast using `cargo run -p axia-simulator -- --night --high-contrast`. Add `--appearance-store directory` to restore preferences on startup and save changes periodically and on normal exit; unsynchronized changes can be lost if the process stops unexpectedly.

| Key | What happens |
| --- | --- |
| `←` `→` or mouse drag | Change screen |
| `1` `2` `3` | Go to home, engine or trip |
| `N` | Day or night |
| `H` | High contrast |
| `V` | Pretend the speed sensor failed (press again to recover) |
| `P` | Simulate a frozen display; press again to resume presentation |
| `R` | Start a new trip |
| `Esc` | Close |

### Where it stands

**Experimental.** It works in the simulator and in emulated ARM machines, and every change is tested
automatically on Linux and Windows. It does not yet start on the real device or read anything from a
car. See the [roadmap](ROADMAP.md) (in Portuguese).

> **Do not use it while driving.** It is a study project: the numbers are simulated and nothing has
> been validated in a vehicle.

[English](#english) · [Português](#portugues) · [Español](#espanol)

---

<a id="portugues"></a>

## Português

### O que é?

Pense no painel de um carro mostrado em uma telinha. O Axia é o programa que desenha esse painel e
decide o que nele é confiável.

O objetivo é rodar direto em um **Multilaser GP034**, navegador GPS anunciado com tela de 4,3 polegadas
(a unidade ainda não foi medida), sem
Android nem Windows por baixo. É isso que "sistema operacional embarcado" quer dizer aqui. **Isso
ainda não aconteceu**: um volume do aparelho foi examinado, mas o hardware e a inicialização ainda
precisam ser identificados, e nenhum número da tela vem de um carro de verdade.

### O que ele já faz

- **Três telas**: início, motor e viagem. Arraste para o lado para trocar.
- **Leituras honestas**: quando um sensor para de responder, o valor vira `--` em vez de ficar parado
  no último número.
- **Fonte reserva**: se a velocidade principal falhar, uma segunda pode assumir, e o painel avisa que
  há algo errado.
- **Computador de bordo**: distância, tempo e média. Se parte do caminho não pôde ser medida, a tela
  mostra `--` em vez de um palpite.
- **Cores de dia, noite e alto contraste.**
- **Leve**: os programas de teste para chips ARM ocupam menos de 200 KB, mais cerca de 260 KB de
  memória, quase tudo a própria imagem da tela.

### Experimente no seu computador

Você precisa do [Rust](https://www.rust-lang.org/pt-BR/tools/install) 1.89 ou mais novo. No Linux,
instale também as bibliotecas de janela (`libxkbcommon-devel wayland-devel` no Fedora,
`libxkbcommon-dev libwayland-dev` no Ubuntu, além do `pkg-config`).

```sh
git clone https://github.com/rodolfoaltenrath/axia-embedded-os.git
cd axia-embedded-os
cargo run -p axia-simulator
```

Para iniciar no modo noturno e com contraste reforçado, use `cargo run -p axia-simulator -- --night --high-contrast`. Adicione `--appearance-store diretório` para restaurar as preferências na inicialização e salvá-las periodicamente e ao fechar normalmente; alterações ainda não sincronizadas podem ser perdidas se o processo for interrompido.

| Tecla | O que acontece |
| --- | --- |
| `←` `→` ou arrastar o mouse | Troca de tela |
| `1` `2` `3` | Vai para início, motor ou viagem |
| `N` | Dia ou noite |
| `H` | Alto contraste |
| `V` | Finge que o sensor de velocidade falhou (aperte de novo para voltar) |
| `P` | Simula a tela congelada; aperte de novo para recuperar a apresentação |
| `R` | Começa uma nova viagem |
| `Esc` | Fecha |

### Em que pé está

**Experimental.** Funciona no simulador e em máquinas ARM emuladas, e cada mudança é testada
automaticamente em Linux e Windows. Ainda não inicia no aparelho real nem lê nada de um carro. Veja o
[roadmap](ROADMAP.md).

> **Não use enquanto dirige.** É um projeto de estudo: os números são simulados e nada foi validado em
> um veículo.

Para quem programa: [guia do desenvolvedor](docs/guia-do-desenvolvedor.md),
[arquitetura](docs/architecture.md) e [evidências sobre o aparelho](docs/device-evidence.md).

[English](#english) · [Português](#portugues) · [Español](#espanol)

---

<a id="espanol"></a>

## Español

### ¿Qué es?

Imagina el tablero de un coche mostrado en una pantalla pequeña. Axia es el programa que dibuja ese
tablero y decide en qué se puede confiar.

El objetivo es que funcione directamente en un **Multilaser GP034**, navegador GPS anunciado con pantalla
de 4,3 pulgadas (la unidad aún no se ha medido), sin Android ni Windows por debajo. Eso significa aquí "sistema operativo embebido".
**Todavía no ha ocurrido**: se examinó un volumen del aparato, pero aún falta identificar el hardware
y el arranque, y ningún número de la pantalla viene de un coche real.

### Lo que ya hace

- **Tres pantallas**: inicio, motor y viaje. Desliza hacia un lado para cambiar.
- **Lecturas honestas**: cuando un sensor deja de responder, el valor pasa a `--` en lugar de quedarse
  en el último número.
- **Fuente de reserva**: si falla la velocidad principal, otra puede sustituirla, y el tablero avisa
  de que algo va mal.
- **Ordenador de viaje**: distancia, tiempo y promedio. Si parte del camino no pudo medirse, la pantalla
  muestra `--` en lugar de una suposición.
- **Colores de día, noche y alto contraste.**
- **Ligero**: los programas de prueba para chips ARM ocupan menos de 200 KB, más unos 260 KB de
  memoria, casi todo la propia imagen de la pantalla.

### Pruébalo en tu ordenador

Necesitas [Rust](https://www.rust-lang.org/es/tools/install) 1.89 o posterior. En Linux, instala
también las bibliotecas de ventanas (`libxkbcommon-devel wayland-devel` en Fedora,
`libxkbcommon-dev libwayland-dev` en Ubuntu, además de `pkg-config`).

```sh
git clone https://github.com/rodolfoaltenrath/axia-embedded-os.git
cd axia-embedded-os
cargo run -p axia-simulator
```

Para iniciar con modo nocturno y alto contraste, usa `cargo run -p axia-simulator -- --night --high-contrast`. Añade `--appearance-store directorio` para restaurar las preferencias al iniciar y guardarlas periódicamente y al salir normalmente; los cambios aún no sincronizados pueden perderse si el proceso se interrumpe.

| Tecla | Qué pasa |
| --- | --- |
| `←` `→` o arrastrar el ratón | Cambia de pantalla |
| `1` `2` `3` | Va a inicio, motor o viaje |
| `N` | Día o noche |
| `H` | Alto contraste |
| `V` | Simula que falla el sensor de velocidad (pulsa otra vez para recuperar) |
| `P` | Simula la pantalla congelada; pulsa otra vez para recuperar la presentación |
| `R` | Empieza un viaje nuevo |
| `Esc` | Cierra |

### En qué estado está

**Experimental.** Funciona en el simulador y en máquinas ARM emuladas, y cada cambio se prueba
automáticamente en Linux y Windows. Todavía no arranca en el aparato real ni lee nada de un coche.
Consulta la [hoja de ruta](ROADMAP.md) (en portugués).

> **No lo uses mientras conduces.** Es un proyecto de estudio: los números son simulados y nada se ha
> validado en un vehículo.

[English](#english) · [Português](#portugues) · [Español](#espanol)

---

<div align="center">
<sub>Licensed under the <a href="LICENSE">GNU GPL v3</a>. The interface font is IBM Plex Sans, under the
<a href="assets/fonts/OFL.txt">SIL Open Font License</a>. A personal project with no ties to Peugeot,
Quiksilver or Multilaser; names and brands belong to their owners.</sub>
</div>
