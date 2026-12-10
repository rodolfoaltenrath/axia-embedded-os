# HAL

A crate `no_std` define `Platform`: comandos lógicos não bloqueantes, uma amostra opcional de telemetria, acesso ao framebuffer persistente e apresentação. Ela não contém registradores nem drivers.

O framebuffer deve preservar seu conteúdo entre iterações e após falhas de apresentação. `present` deve permitir nova tentativa após erro. O núcleo processa no máximo 32 comandos por iteração; quando o limite é atingido, deve ser chamado novamente antes de considerar espera. A telemetria é uma amostra completa, sem fila obrigatória. Cada leitura deve carregar seu próprio instante de aquisição no mesmo relógio monotônico fornecido pela plataforma, e não o instante em que um dado antigo foi retirado de uma fila. Sem horário confiável, a leitura é tratada como desatualizada. Uma amostra continua sendo um retrato completo: a plataforma deve conservar os valores e horários das outras fontes ao atualizar um campo.

`run_once` não implementa espera nem prova que dormir seja seguro: a futura plataforma precisa verificar filas e armar o despertar atomicamente em relação às interrupções, para que um evento entre a verificação e o sono não seja perdido. Falhas de entrada e telemetria, concorrência e acesso a DMA ainda precisam de contratos específicos antes de drivers reais. A instância de núcleo e a plataforma devem permanecer associadas ao mesmo framebuffer persistente; uma troca de buffer ou plataforma requer reinicialização ou um mecanismo explícito de invalidação ainda não implementado.

O resultado de `run_once` informa o próximo prazo de expiração de telemetria. Uma plataforma que dorme deve programar o despertar para esse prazo, além de reagir a eventos e novas amostras; a expiração só é processada quando o núcleo volta a executar. A bancada QEMU testa um disparo único para um prazo controlado; seu relógio lógico de teste não é um temporizador de produção e não lida com despertares intermediários. O próximo prazo é o menor prazo de uma leitura válida. Os limites individuais são configuráveis, mas os padrões são provisórios e não representam especificações dos sensores reais.




`Queue<T, N>` fornece uma FIFO de capacidade fixa, sem heap, e devolve o elemento ao produtor quando está cheia. A fila não é sincronizada: compartilhar com interrupções requer proteção específica da plataforma. O simulador limita a fila a 64 comandos e informa erro se o limite for excedido; a bancada Cortex-M3 testa uma fila de oito comandos protegida por seção crítica. A política final para saturação e os mecanismos de sincronização dependem da plataforma e da origem dos eventos.
