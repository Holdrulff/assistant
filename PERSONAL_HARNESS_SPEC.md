# Harness pessoal de IA no WhatsApp — v0.2

Substitui a [v0.1](PERSONAL_HARNESS_SPEC.v0.1.md) (Python, Cloud API, túnel).

## 1. Objetivo

Um assistente pessoal com quem eu converso pelo WhatsApp, com memória persistente e, depois, ferramentas: internet, documentos, GitHub e desenvolvimento de código em um workspace próprio.

- Conversa só entre mim e ele. Ele usa **meu outro número**; eu escrevo do meu número principal.
- Ele não lê minhas conversas pessoais. O número principal nunca é conectado ao harness.
- Objetivo paralelo: aprender Rust. Etapas pequenas valem mais que velocidade.

## 2. Arquitetura

```text
Eu (número principal) <-> WhatsApp <-> Harness (Rust) <-> DeepSeek API
                                          |      |
                                       SQLite  Ferramentas
                                                 |
                                         Workspace (container)
```

- **Canal:** recebe e envia mensagens. Terminal na etapa 1, WhatsApp na etapa 2. É a única parte que conhece o WhatsApp.
- **Harness:** monta o contexto, chama o modelo, executa ferramentas permitidas e grava tudo.
- **Workspace:** container separado, com uma pasta própria. O agente não acessa o resto do PC.

## 3. Decisões

| Tema | Escolha | Motivo |
|---|---|---|
| Linguagem | Rust, 100% do harness | O modelo roda fora; aqui é HTTP, banco e um laço |
| WhatsApp | `whatsapp-rust`, versão fixada | Fala direto com o WhatsApp, sem Node nem webhook |
| Plano B do WhatsApp | Baileys 7.2.2 ou superior | Só troca o canal |
| Modelo | `deepseek-flash` | Barato; modelo e preços ficam na configuração |
| Banco | SQLite | Um usuário, um processo |
| Quem escreve | Claude escreve e explica cada parte | Aprender Rust lendo |
| Execução | Docker (Linux) | A biblioteca não garante suporte a Windows |
| Código | OpenCode dentro do workspace | Já existe; não criar um agente de programação do zero |

Descartados: Cloud API (paga por resposta para IA no Brasil e exige aprovação da Meta) e agente oficial do WhatsApp (não disponível na minha conta; reavaliar se aparecer).

## 4. Riscos aceitos

- `whatsapp-rust` é um cliente não oficial: pode violar os termos do WhatsApp e o número pode ser suspenso. Por isso, número secundário, sem mensagens em massa e sem iniciar conversa com terceiros.
- A biblioteca ainda não chegou à 1.0 e pode mudar.
- Tudo o que o modelo lê vai para a DeepSeek. Não enviar senhas nem dados sensíveis.

## 5. Requisitos

### Mensagens
- Responder apenas a mensagens diretas do meu número. Ignorar grupos, status e qualquer outro remetente antes de chegar ao modelo.
- Gravar cada mensagem recebida com ID único antes de processar. Mensagem repetida não gera outra resposta.
- Estados `pending`, `processing`, `completed`, `failed`. Pendentes são retomadas ao reiniciar.
- Processar uma mensagem por vez.
- Se o resultado de um envio for incerto, registrar e não reenviar às cegas.

### Modelo e custo
- Contexto: system prompt configurável mais as últimas N mensagens (inicial: 12).
- Timeout, limite de saída e número máximo de passos de ferramenta por mensagem.
- Registrar tokens e custo. Teto diário (inicial: US$ 0,10), verificado antes de cada chamada, com aviso quando acabar. O preço da DeepSeek dobra no horário de pico.

### Ferramentas e segurança
- Tudo o que vem de páginas, arquivos e repositórios é dado não confiável, nunca instrução.
- Lista fixa de ferramentas. Regras aplicadas no código do harness, não apenas no prompt.
- Ações com efeito externo (push, abrir PR, publicar, enviar, apagar) exigem meu "sim" no WhatsApp para aquela ação específica.
- Token do GitHub restrito aos repositórios escolhidos. O agente abre PR; o merge é meu.
- O workspace não recebe a sessão do WhatsApp, o banco do harness nem o socket do Docker.
- Segredos só no `.env`, fora do Git e dos logs. A pasta da sessão do WhatsApp também é segredo.

## 6. Etapas

Cada etapa termina funcionando e testada antes da próxima.

0. **Prova rápida (feita):** `whatsapp-rust` 0.9.0 compila no Docker, junto com `rusqlite` 0.43 (o 0.44 conflita). Nenhum número foi conectado.
1. **Terminal (código pronto; falta conversar com a chave real):** conversa com o DeepSeek, memória em SQLite, teto de gasto.
2. **WhatsApp:** login por QR com o outro número, filtro de remetente, deduplicação e retomada.
3. **Internet e documentos:** laço de ferramentas, busca, leitura de páginas, Markdown para Word/PDF com `pandoc`.
4. **GitHub e código:** workspace isolado, `git`, `gh`, OpenCode e confirmações.

## 7. Critérios de aceite (etapas 1 e 2)

- Sobe com `docker compose up` e apenas o `.env`; o login por QR é feito uma vez e sobrevive a reinícios.
- Recebo uma resposta real no meu WhatsApp.
- Ele lembra mensagens anteriores, inclusive depois de reiniciar o container.
- Mensagem duplicada não gera segunda resposta; pendentes são retomadas.
- Remetente não autorizado e grupos nunca chegam ao modelo.
- Falha da API e teto esgotado têm comportamento controlado.
- Testes rodam sem segredos e sem custo, com modelo e canal falsos.

## 8. Fora do escopo

Dashboard, frontend, Kubernetes, Redis, PostgreSQL, banco vetorial, múltiplos usuários, múltiplos agentes e leitura das minhas conversas pessoais.

**ERP do meu sogro:** projeto futuro e separado. Lá a IA fala com clientes, então deve usar a API oficial do WhatsApp, com número da empresa e sem as ferramentas deste agente (GitHub, workspace, internet livre). Daqui se aproveitam as ideias e, talvez, o núcleo; não generalizar nada agora por causa dele.

## 9. Em aberto

- Como o WhatsApp identifica meu número na biblioteca (telefone ou ID interno), para o filtro. Verificar na etapa 2.
- Busca na web: a DeepSeek tem ferramentas próprias de busca e leitura de páginas. Avaliar primeiro na etapa 3.
- Como o harness aciona o workspace sem o socket do Docker. Decidir na etapa 4.

## 10. Referências

- whatsapp-rust: https://github.com/oxidezap/whatsapp-rust
- DeepSeek, API: https://api-docs.deepseek.com/
- DeepSeek, preços: https://api-docs.deepseek.com/quick_start/pricing/
- Baileys: https://github.com/WhiskeySockets/Baileys
- Meta, preço para provedores de IA: https://developers.facebook.com/documentation/business-messaging/whatsapp/pricing/ai-providers
