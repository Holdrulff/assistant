# Personal WhatsApp AI Harness — MVP v0.1

## 1. Objetivo

Implemente um assistente pessoal de IA com o qual eu possa conversar pelo meu WhatsApp particular. O harness deve rodar localmente no meu PC (Windows 11 com WSL2 e Docker), consumir a API do DeepSeek Flash e manter memória conversacional persistente.

A prioridade é obter uma conversa real de ponta a ponta o mais rapidamente possível. Não transforme este MVP em um SaaS ou em um sistema distribuído.

## 2. Arquitetura e decisões

```text
Meu WhatsApp pessoal <-> WhatsApp Cloud API
                               |
                        HTTPS webhook
                               |
                       Cloudflare Tunnel
                               |
                  Harness local (FastAPI/Docker)
                       |                |
                  SQLite          DeepSeek Flash API
```

- **Python + FastAPI:** servidor HTTP e orquestração do harness.
- **SQLite:** histórico, deduplicação básica e registro do consumo.
- **DeepSeek Flash:** inferência remota via API compatível com OpenAI; base URL `https://api.deepseek.com`, modelo `deepseek-flash`. Não baixar nem executar os pesos do modelo localmente.
- **Meta WhatsApp Cloud API:** usar o número de teste fornecido pela Meta como remetente do bot. Meu número particular será o destinatário autorizado.
- **Cloudflare Tunnel:** publicar temporariamente o endpoint HTTPS local necessário para os webhooks; não publicar a porta do banco.
- **Docker Compose:** iniciar o harness e manter o banco em volume persistente. O túnel pode rodar em separado para facilitar a configuração inicial.

## 3. Fluxo funcional

1. Envio uma mensagem de texto do meu WhatsApp pessoal ao número de teste da Meta.
2. A Meta entrega um evento ao endpoint `POST /webhook`.
3. O harness verifica a assinatura do payload bruto, valida o remetente autorizado, extrai as mensagens e registra cada evento em SQLite pelo ID único da Meta (`wamid`).
4. O webhook responde rapidamente com HTTP 200 após a persistência; o processamento da inferência ocorre fora da requisição, por um worker simples dentro do próprio serviço.
5. O worker recupera o contexto daquela conversa e monta o prompt usando o system prompt configurável e as últimas N mensagens (sugestão inicial: 12).
6. Consulta o DeepSeek Flash uma vez por tentativa, com timeout, limite de saída e orçamento configuráveis.
7. Registra a resposta e o uso de tokens. Envia a mensagem pelo endpoint oficial da Graph API.
8. Registra o resultado do envio. Se uma tentativa falhar, aplica política de retry limitada e recupera mensagens pendentes ao reiniciar o container.

Implemente a verificação do webhook `GET /webhook`: comparar `hub.verify_token` com o token configurado, conferir `hub.mode` e devolver `hub.challenge`.

## 4. Requisitos mínimos

- Aceitar somente mensagens de texto recebidas do número autorizado; ignorar notificações de status e tipos não suportados.
- Verificar `X-Hub-Signature-256` com HMAC-SHA256 e comparação em tempo constante.
- Persistir mensagens por conversa, identificando o remetente e o número do bot. Não misturar contextos.
- Usar um índice UNIQUE para o ID da mensagem recebida e manter estados de processamento (`pending`, `processing`, `completed`, `failed`); não marcar como concluída antes do processamento.
- Processar uma mensagem por vez no MVP, sem Redis, SQS ou locks distribuídos.
- Enviar uma resposta por mensagem em condições normais. Não prometer entrega exatamente uma vez na API externa: uma falha após o envio pode tornar seu resultado incerto; registrar esse caso para inspeção em vez de reenviar cegamente.
- Limitar o tamanho do contexto e da resposta; registrar tokens de entrada, saída e custo estimado com preços configuráveis.
- Definir um teto diário inicial de inferência e fallback sem IA quando o limite for excedido. Contabilizar tentativas e reservar margem antes de cada inferência.
- Nunca registrar tokens de acesso, chaves, assinaturas ou payloads integrais sensíveis nos logs. Não versionar segredos.
- Disponibilizar `GET /health` e logs estruturados.
- Tratar conteúdo de mensagens como dados não confiáveis. Nesta versão, o assistente não executa comandos no PC nem acessa arquivos, contas ou ferramentas externas.

## 5. Organização sugerida

```text
personal-harness/
├── app/
│   ├── main.py         # FastAPI, webhook e health check
│   ├── harness.py      # processamento e montagem do contexto
│   ├── whatsapp.py     # validação e envio via Meta
│   ├── llm.py          # cliente DeepSeek e limites
│   ├── memory.py       # SQLite e persistência
│   └── config.py       # configuração via ambiente
├── tests/
├── data/               # volume local; não versionar
├── .env.example
├── .gitignore
├── Dockerfile
├── docker-compose.yml
├── requirements.txt
└── README.md
```

Variáveis esperadas no `.env.example` (sem valores secretos):

```dotenv
DEEPSEEK_API_KEY=
DEEPSEEK_BASE_URL=https://api.deepseek.com
DEEPSEEK_MODEL=deepseek-flash
META_ACCESS_TOKEN=
META_PHONE_NUMBER_ID=
META_APP_SECRET=
META_VERIFY_TOKEN=
META_GRAPH_API_VERSION=
ALLOWED_WHATSAPP_NUMBER=
SQLITE_PATH=/data/harness.db
MAX_HISTORY_MESSAGES=12
MAX_OUTPUT_TOKENS=512
DAILY_BUDGET_USD=0.10
```

O orçamento e os limites acima são valores iniciais sugeridos e editáveis. Verificar a versão suportada da Graph API, o formato atual da identidade do remetente e os preços do modelo na documentação antes de codificar.

## 6. Ordem de implementação (não pular etapas)

1. Criar o repositório, ambiente, Dockerfile e Compose.
2. Implementar SQLite e o cliente DeepSeek; testar uma conversa local com provedor real opcional.
3. Implementar webhook e testes com payloads sintéticos, usando modelos e sender mockados.
4. Criar um app na Meta for Developers, adicionar WhatsApp e cadastrar meu número como destinatário de teste. Obter credenciais do ambiente de teste e preencher o `.env` localmente.
5. Executar `docker compose up --build` e abrir um túnel local, por exemplo `cloudflared tunnel --url http://localhost:8000`.
6. Configurar a URL HTTPS do túnel mais `/webhook` na Meta; validar o token e assinar os eventos de mensagens. A URL de um Quick Tunnel pode mudar a cada reinício.
7. Enviar mensagem real ao número de teste e confirmar resposta no meu WhatsApp. Documentar os passos e a necessidade de renovar credenciais temporárias.

## 7. Critérios de aceite

- Consigo subir o projeto com Docker Compose e apenas as credenciais do `.env`.
- Recebo uma resposta real do DeepSeek no meu WhatsApp pessoal.
- O assistente lembra informações de mensagens anteriores, inclusive após reiniciar o container.
- Um webhook duplicado não cria outra resposta persistida; eventos pendentes são recuperáveis.
- Mensagens de remetentes não autorizados não chegam ao modelo.
- Falhas na API e orçamento esgotado produzem comportamento controlado.
- O README explica configuração, execução, testes, custo e limitações atuais.

## 8. Fora do escopo

Não implementar dashboard, frontend, Kubernetes, Terraform, SQS, Redis, PostgreSQL, RAG, banco vetorial, múltiplos agentes, automações no computador ou integração não oficial com sessões pessoais do WhatsApp.

Depois que o MVP estiver funcional, poderemos evoluir para memória em camadas (recente, resumo, fatos duráveis), ferramentas com autorização explícita, melhores controles de custo, observabilidade, filas e avaliações de resiliência.

## 9. Instrução ao Claude Code

Inspecione o workspace e implemente o menor sistema funcional que atende aos critérios acima. Não apenas descreva o plano: crie os arquivos, execute os testes locais e documente os comandos. Use mocks para testar sem segredos ou custos; deixe as configurações reais da Meta e DeepSeek para serem preenchidas por mim. Não invente credenciais, não solicite que eu exponha segredos no chat e não adicione dependências ou infraestrutura desnecessárias. Se uma decisão não estiver especificada, escolha a alternativa mais simples e registre-a no README.

## 10. Referências oficiais

- DeepSeek — API: https://api-docs.deepseek.com/
- DeepSeek — modelos e preços: https://api-docs.deepseek.com/quick_start/pricing/
- Meta — WhatsApp Cloud API, Get Started: https://developers.facebook.com/documentation/business-messaging/whatsapp/get-started/
- Meta — webhook de teste: https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/set-up-whatsapp-echo-bot
- Cloudflare — Quick Tunnels: https://developers.cloudflare.com/tunnel/get-started/quick-tunnels/
