# Assistente pessoal

Harness em Rust que conversa comigo usando o DeepSeek. Etapa atual: **1, conversa no terminal com memória**. O plano completo está em [PERSONAL_HARNESS_SPEC.md](PERSONAL_HARNESS_SPEC.md).

## Usar

1. Copie `.env.example` para `.env` e preencha `DEEPSEEK_API_KEY`.
2. Abra a conversa:

```powershell
docker compose run --rm --build assistant
```

Para sair: `/sair`. A conversa fica guardada e continua na próxima vez.

Para apagar toda a memória (não tem volta):

```powershell
docker compose down -v
```

## Testar

Sem chave e sem custo, com um modelo falso:

```powershell
docker build --target test --progress plain .
```

## Como o código se divide

| Arquivo | Faz |
|---|---|
| `src/main.rs` | Lê o terminal e mostra a resposta |
| `src/harness.rs` | Junta memória, modelo e teto de gasto; contém os testes |
| `src/llm.rs` | Fala com a DeepSeek |
| `src/memory.rs` | Mensagens e gastos em SQLite |
| `src/config.rs` | Lê as configurações do ambiente |

## Custo

- Teto padrão: US$ 0,10 por dia. O dia vira à meia-noite UTC (21h em Brasília).
- Antes de cada chamada, o pior custo possível é reservado; depois, trocado pelo real. Se a chamada falha, a reserva fica, porque a DeepSeek pode ter cobrado.
- Os preços padrão são os de pico e ignoram o desconto de cache, então o gasto real tende a ser menor. Confira os [preços atuais](https://api-docs.deepseek.com/quick_start/pricing/).

## Limites atuais

- Só terminal, sem WhatsApp e sem ferramentas.
- O modelo vê as últimas 12 mensagens. As antigas ficam no banco, mas ele não as lê.
- Se uma chamada falha, a pergunta não é guardada: mande de novo.
