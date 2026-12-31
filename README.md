# Assistente pessoal

[![CI](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml/badge.svg)](https://github.com/Holdrulff/assistant/actions/workflows/ci.yml)

Harness em Rust que conversa comigo pelo WhatsApp usando o DeepSeek, com memória. Etapa atual: **2, WhatsApp**. O plano completo está em [PERSONAL_HARNESS_SPEC.md](PERSONAL_HARNESS_SPEC.md).

> Usa um cliente não oficial. Pode violar os termos do WhatsApp e o número pode ser suspenso. Conecte um número secundário, nunca o principal.

## Usar

1. Copie `.env.example` para `.env` e preencha:
   - `DEEPSEEK_API_KEY`
   - `ALLOWED_WHATSAPP_NUMBER`: o seu número principal, de onde você escreve. O bot só responde a ele.
2. Suba e espere o QR aparecer:

```powershell
docker compose up --build
```

3. No celular do **número do bot**: WhatsApp > Aparelhos conectados > Conectar aparelho. Escaneie o QR. Só é preciso uma vez.
4. Do seu número principal, mande uma mensagem de texto para o número do bot.

Ctrl+C desliga. Para deixar em segundo plano, use `docker compose up -d`; para ver o que acontece, `docker compose logs -f`.

Para conversar sem WhatsApp:

```powershell
docker compose run --rm assistant terminal
```

Para apagar a memória **e a conexão com o WhatsApp** (não tem volta):

```powershell
docker compose down -v
```

## Proteção contra ban

Nada garante que o número não será banido: a biblioteca não é oficial. O bot reduz o risco assim:

- Só responde a você, nunca começa conversa, ignora grupos e status.
- Espera de 10 a 15 s antes de cada resposta, com teto de 60 por hora e 300 por dia (`MAX_SENDS_PER_HOUR`, `MAX_SENDS_PER_DAY`). Acima disso a resposta espera, não se perde. Os números são escolha nossa: o WhatsApp não publica os dele.
- Não repete envio que falhou e para depois de 3 falhas seguidas.
- Para na hora se o WhatsApp avisar de ban, restrição, recusa 463 ou sessão duplicada. **Não ligue de novo sem olhar o WhatsApp no celular do bot**: insistir piora.

O Docker não religa o bot sozinho, de propósito. Não adicione `restart: always`.

## Testar

Sem chave e sem custo, com modelo e servidor falsos. O GitHub roda o mesmo a cada push, mais formatação e `clippy`.

```powershell
docker build --target test --progress plain .
```

## Como o código se divide

| Arquivo | Faz |
|---|---|
| `src/main.rs` | Monta as peças e escolhe WhatsApp ou terminal |
| `src/whatsapp.rs` | Conexão, QR, filtro de remetente e parada em caso de ban |
| `src/inbox.rs` | Caixa de entrada: cada mensagem recebida e seu estado |
| `src/worker.rs` | Responde a caixa de entrada, uma por vez |
| `src/pacer.rs` | Limite de envios por hora e por dia |
| `src/terminal.rs` | Conversa sem WhatsApp |
| `src/harness.rs` | Junta memória, modelo e teto de gasto |
| `src/llm.rs` | Fala com a DeepSeek |
| `src/memory.rs` | Mensagens e gastos em SQLite |
| `src/config.rs` | Lê as configurações do ambiente |

Os testes ficam no fim de cada arquivo. Os da memória estão em `harness.rs`, que a usa de verdade.

## Custo

- Teto padrão: US$ 0,10 por dia. O dia vira à meia-noite UTC (21h em Brasília).
- Antes de cada chamada, o pior custo possível é reservado; depois, trocado pelo real. Se a chamada falha, a reserva fica, porque a DeepSeek pode ter cobrado.
- Os preços padrão são os de pico e ignoram o desconto de cache, então o gasto real tende a ser menor. Confira os [preços atuais](https://api-docs.deepseek.com/quick_start/pricing/).

## O que acontece quando algo falha

- **Mensagem repetida:** entra uma vez só.
- **Programa caiu antes de responder:** a mensagem está gravada e é respondida quando ele volta.
- **Programa caiu durante o envio:** não dá para saber se chegou. Fica como `failed` e não é reenviada, para não chegar em dobro.
- **DeepSeek falhou:** você recebe um aviso curto; o detalhe fica no log.

## Limites atuais

- Só mensagens de texto. Áudio, imagem e arquivo são ignorados.
- Sem ferramentas ainda.
- O modelo vê as últimas 12 mensagens. As antigas ficam no banco, mas ele não as lê.
- Não volta sozinho quando o PC reinicia: rode `docker compose up -d`.
- O banco e a conexão ficam sem criptografia no volume do Docker.
