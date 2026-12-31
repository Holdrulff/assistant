use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::contacts::{Contacts, Person};
use crate::llm::ToolCall;
use crate::memory::{Memory, NewFact};
use crate::tasks::{Kind, Proposal, Tasks, unix_now};

/// What the model may ask for, in the format the API expects.
pub fn definitions(person: &Person) -> Value {
    let tool = |name: &str, description: &str, properties: Value, required: Value| {
        json!({ "type": "function", "function": {
            "name": name,
            "description": description,
            "parameters": {
                "type": "object",
                "properties": properties,
                "required": required,
            },
        }})
    };
    let mut tools = vec![
        tool(
            "remember",
            "Save one lasting fact about the person you are talking to, to know it in every \
             future conversation. Use it without being asked, and do not announce it. If it \
             changes a fact you already know, pass that fact's number in replaces.",
            json!({
                "kind": {
                    "type": "string",
                    "enum": ["profile", "preference", "event"],
                    "description": "profile: who they are, their people, work, tastes, projects. \
                                    preference: how they want you to answer. \
                                    event: an appointment or deadline.",
                },
                "text": {
                    "type": "string",
                    "description": "One short sentence that makes sense on its own, in the \
                                    person's language. No words like today or tomorrow.",
                },
                "due": {
                    "type": "string",
                    "description": "Only for event: local date, YYYY-MM-DD or YYYY-MM-DD HH:MM.",
                },
                "replaces": {
                    "type": "integer",
                    "description": "Number of the known fact that is no longer true.",
                },
            }),
            json!(["kind", "text"]),
        ),
        tool(
            "forget_fact",
            "Erase a known fact for good. Only when the person asks you to forget it.",
            json!({ "id": { "type": "integer", "description": "The fact's number." } }),
            json!(["id"]),
        ),
        tool(
            "search_memory",
            "Search everything this person and you ever wrote, and facts that did not fit or \
             changed. Use it before saying you do not know or do not remember something they \
             told you. It matches words, not meaning: give several, with synonyms.",
            json!({ "query": { "type": "string", "description": "Words to look for." } }),
            json!(["query"]),
        ),
    ];
    if *person == Person::Owner {
        tools.push(tool(
            "remind_me",
            "Set a reminder: at that time the program writes the text to your owner. Use it when \
             they ask to be reminded or warned. The answer says the day it was set for: check it \
             against what they asked.",
            json!({
                "when": {
                    "type": "string",
                    "description": "Local date and time, YYYY-MM-DD HH:MM. For one that repeats, \
                                    the first time.",
                },
                "text": {
                    "type": "string",
                    "description": "What to remind them of, in their language, as they should read \
                                    it then. No words like today or tomorrow.",
                },
                "repeat": {
                    "type": "string",
                    "enum": ["none", "daily", "weekdays", "weekly", "monthly"],
                },
            }),
            json!(["when", "text"]),
        ));
        tools.push(tool(
            "cancel_task",
            "Cancel something that is still to come. To change it, cancel it and set another.",
            json!({ "id": { "type": "integer", "description": "Its number." } }),
            json!(["id"]),
        ));
        let when = json!({
            "type": "string",
            "description": "Local date and time, YYYY-MM-DD HH:MM. Leave it out to send right \
                            after your owner confirms.",
        });
        tools.push(tool(
            "send_message",
            "Prepare a message from your owner to one person saved on the bot's phone. Only when \
             they ask you to tell or write something to someone. The program sends it after your \
             owner confirms.",
            json!({
                "to": { "type": "string", "description": "The person's name." },
                "text": {
                    "type": "string",
                    "description": "What the person will read, written as your owner would write \
                                    it to them, in the first person. The program puts your \
                                    owner's name in front.",
                },
                "when": when,
            }),
            json!(["to", "text"]),
        ));
        tools.push(tool(
            "ask_instinct",
            "Prepare a task for Instinct, another AI assistant that can act for your owner, for \
             example book or buy. Only when they ask for Instinct. The program sends it after \
             your owner confirms.",
            json!({
                "task": {
                    "type": "string",
                    "description": "The whole task, in your owner's words. Instinct knows \
                                    nothing about this conversation. Leave out when and how \
                                    often: the program takes care of that.",
                },
                "when": when,
                "repeat": {
                    "type": "string",
                    "enum": ["none", "daily", "weekdays", "weekly", "monthly"],
                },
            }),
            json!(["task"]),
        ));
    }
    Value::Array(tools)
}

#[derive(Deserialize)]
struct Remember {
    kind: String,
    text: String,
    due: Option<String>,
    replaces: Option<i64>,
}

#[derive(Deserialize)]
struct Number {
    id: i64,
}

#[derive(Deserialize)]
struct RemindMe {
    when: String,
    text: String,
    repeat: Option<String>,
}

#[derive(Deserialize)]
struct Search {
    query: String,
}

#[derive(Deserialize)]
struct SendMessage {
    to: String,
    text: String,
    when: Option<String>,
}

#[derive(Deserialize)]
struct AskInstinct {
    task: String,
    when: Option<String>,
    repeat: Option<String>,
}

/// What the tools work with. The person comes from the harness, never from the model.
pub struct Kit<'a> {
    pub memory: &'a mut Memory,
    pub tasks: &'a Tasks,
    pub contacts: &'a Contacts,
    pub person: &'a Person,
    pub utc_offset: &'a str,
    pub owner_name: &'a str,
}

/// Runs a tool and returns what the model should read. A mistake goes back as text, so the
/// model can try again.
pub fn run(kit: &mut Kit, call: &ToolCall) -> String {
    try_run(kit, call).unwrap_or_else(|error| format!("Error: {error:#}"))
}

fn try_run(kit: &mut Kit, call: &ToolCall) -> Result<String> {
    let (tasks, person) = (kit.tasks, kit.person);
    match call.function.name.as_str() {
        "remember" => {
            let asked: Remember = arguments(call)?;
            let fact = NewFact {
                kind: asked.kind,
                text: asked.text,
                due: given(asked.due),
                replaces: asked.replaces,
            };
            let id = kit.memory.remember(person, &fact)?;
            Ok(format!("Saved as #{id}."))
        }
        "forget_fact" => {
            let Number { id } = arguments(call)?;
            if !kit.memory.forget_fact(person, id)? {
                bail!("there is no fact #{id}");
            }
            Ok("Erased. The messages where they told you are still in the conversation.".into())
        }
        "search_memory" => {
            let Search { query } = arguments(call)?;
            let found = kit.memory.search(person, &query, kit.utc_offset)?;
            if found.is_empty() {
                return Ok("Nothing found. Try other words once, then say you do not know.".into());
            }
            Ok(found.join("\n"))
        }
        // Contacts do not get these, but a model can ask for a tool it was not given.
        "remind_me" if *person == Person::Owner => {
            let asked: RemindMe = arguments(call)?;
            let repeat = given(asked.repeat);
            let repeat = repeat.as_deref().unwrap_or("none");
            let task = tasks.add(&asked.when, &asked.text, repeat, unix_now()?)?;
            Ok(format!("Set: {}", tasks.describe(&task)?))
        }
        "cancel_task" if *person == Person::Owner => {
            let Number { id } = arguments(call)?;
            if !tasks.cancel(id)? {
                bail!("there is no task #{id} to cancel");
            }
            Ok("Cancelled.".into())
        }
        "send_message" if *person == Person::Owner => {
            let asked: SendMessage = arguments(call)?;
            let to = one_person(kit.contacts, &asked.to)?;
            if asked.text.trim().is_empty() {
                bail!("the text is empty");
            }
            propose(
                tasks,
                &Proposal {
                    kind: Kind::Send,
                    phone: to.key(),
                    name: to.name(),
                    text: &format!("Message from {}: {}", kit.owner_name, asked.text.trim()),
                    when: given(asked.when).as_deref(),
                    repeat: "none",
                },
            )
        }
        "ask_instinct" if *person == Person::Owner => {
            let asked: AskInstinct = arguments(call)?;
            if kit.contacts.instinct()?.is_none() {
                bail!("Instinct is not set up: its number goes in INSTINCT_NUMBER");
            }
            propose(
                tasks,
                &Proposal {
                    kind: Kind::Instinct,
                    phone: "",
                    name: "Instinct",
                    text: &asked.task,
                    when: given(asked.when).as_deref(),
                    repeat: given(asked.repeat).as_deref().unwrap_or("none"),
                },
            )
        }
        other => bail!("no such tool: {other}"),
    }
}

/// Models often fill what they do not need with empty text.
fn given(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

fn propose(tasks: &Tasks, proposal: &Proposal) -> Result<String> {
    tasks.propose(proposal, unix_now()?)?;
    Ok(
        "Prepared, not sent. The program now shows it to your owner and waits for their yes."
            .into(),
    )
}

fn one_person(contacts: &Contacts, name: &str) -> Result<Person> {
    let mut found = contacts.named(name)?;
    let Some(person) = found.pop() else {
        bail!("there is no contact named {name} saved on the bot's phone");
    };
    if person.is_instinct() {
        bail!("use ask_instinct for Instinct");
    }
    if !found.is_empty() {
        found.push(person);
        let names: Vec<_> = found.iter().take(5).map(Person::name).collect();
        bail!("which one? There are {}", names.join(", "));
    }
    Ok(person)
}

fn arguments<T: DeserializeOwned>(call: &ToolCall) -> Result<T> {
    serde_json::from_str(&call.function.arguments).context("invalid arguments")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::contacts::tests::contact;
    use crate::llm::FunctionCall;
    use crate::tasks::tests::tasks;

    pub fn call(name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: format!("id-{name}"),
            kind: "function".into(),
            function: FunctionCall {
                name: name.into(),
                arguments: arguments.to_string(),
            },
        }
    }

    fn book() -> Contacts {
        let book = Contacts::open(":memory:").unwrap();
        book.save("a", "1", "Ana Lima").unwrap();
        book.save("b", "2", "Ana Paula").unwrap();
        book.save("c", "3", "Instinct").unwrap();
        book
    }

    fn kit<'a>(
        memory: &'a mut Memory,
        tasks: &'a Tasks,
        contacts: &'a Contacts,
        person: &'a Person,
    ) -> Kit<'a> {
        Kit {
            memory,
            tasks,
            contacts,
            person,
            utc_offset: "-03:00",
            owner_name: "Joe",
        }
    }

    #[test]
    fn a_message_is_only_proposed_and_says_who_it_is_from() {
        let (mut m, t, book) = (Memory::open(":memory:").unwrap(), tasks(), book());
        let ask = |to: &str| {
            call(
                "send_message",
                json!({ "to": to, "text": "hi", "when": "" }),
            )
        };
        for (to, why) in [
            ("Ana", "Ana Paula"),
            ("Bia", "no contact"),
            ("Instinct", "ask_instinct"),
        ] {
            let answer = run(&mut kit(&mut m, &t, &book, &Person::Owner), &ask(to));
            assert!(
                answer.starts_with("Error") && answer.contains(why),
                "{answer}"
            );
        }
        assert_eq!(t.proposal().unwrap(), None);
        let answer = run(
            &mut kit(&mut m, &t, &book, &Person::Owner),
            &ask("ana lima"),
        );
        assert!(answer.contains("not sent"), "{answer}");
        let (task, _) = t.proposal().unwrap().unwrap();
        assert_eq!((task.phone.as_str(), task.name.as_str()), ("1", "Ana Lima"));
        assert_eq!(task.text, "Message from Joe: hi");
        assert!(t.active().unwrap().is_empty());
    }

    #[test]
    fn a_task_for_instinct_is_only_proposed() {
        let (mut m, t, book) = (Memory::open(":memory:").unwrap(), tasks(), book());
        let ask = call("ask_instinct", json!({ "task": "pay the bill" }));
        let ana = contact("1", "Ana Lima");
        assert!(run(&mut kit(&mut m, &t, &book, &ana), &ask).starts_with("Error"));
        assert_eq!(t.proposal().unwrap(), None);
        run(&mut kit(&mut m, &t, &book, &Person::Owner), &ask);
        let (task, _) = t.proposal().unwrap().unwrap();
        assert_eq!(
            (task.kind, task.text.as_str()),
            (Kind::Instinct, "pay the bill")
        );
        let send = call("send_message", json!({ "to": "Ana Lima", "text": "hi" }));
        assert!(run(&mut kit(&mut m, &t, &book, &ana), &send).starts_with("Error"));
    }

    fn ask(memory: &mut Memory, name: &str, arguments: Value) -> String {
        let call = call(name, arguments);
        run(&mut kit(memory, &tasks(), &book(), &Person::Owner), &call)
    }

    #[test]
    fn remembers_finds_and_forgets() {
        let mut m = Memory::open(":memory:").unwrap();
        // Models often fill optional fields with empty text.
        let new = json!({ "kind": "profile", "text": "Has a dog", "due": "" });
        assert!(ask(&mut m, "remember", new).contains("#1"));
        assert!(ask(&mut m, "search_memory", json!({ "query": "dog" })).contains("Has a dog"));
        assert!(ask(&mut m, "forget_fact", json!({ "id": 1 })).starts_with("Erased"));
        assert!(m.facts(&Person::Owner).unwrap().is_empty());
        let nothing = ask(&mut m, "search_memory", json!({ "query": "dog" }));
        assert!(nothing.starts_with("Nothing found"));
    }

    #[test]
    fn mistakes_go_back_to_the_model() {
        let mut m = Memory::open(":memory:").unwrap();
        let mut broken = call("remember", json!({}));
        broken.function.arguments = "{\"kind\": \"prof".into();
        assert!(
            run(&mut kit(&mut m, &tasks(), &book(), &Person::Owner), &broken).starts_with("Error")
        );
        assert!(ask(&mut m, "delete_everything", json!({})).starts_with("Error"));
        assert!(ask(&mut m, "forget_fact", json!({ "id": 9 })).starts_with("Error"));
        let bad = json!({ "kind": "event", "text": "Trip", "due": "soon" });
        assert!(ask(&mut m, "remember", bad).starts_with("Error"));
    }

    #[test]
    fn the_model_cannot_choose_the_person() {
        let mut m = Memory::open(":memory:").unwrap();
        ask(
            &mut m,
            "remember",
            json!({ "kind": "profile", "text": "owner secret" }),
        );
        let ana = contact("5511911112222", "Ana");
        let sneaky = call(
            "search_memory",
            json!({ "query": "secret", "person": "owner" }),
        );
        assert!(!run(&mut kit(&mut m, &tasks(), &book(), &ana), &sneaky).contains("owner secret"));
    }

    #[test]
    fn contacts_neither_see_nor_reach_reminders() {
        let ana = contact("5511911112222", "Ana");
        let seen = definitions(&ana).to_string();
        assert!(
            !seen.contains("remind_me")
                && !seen.contains("cancel_task")
                && !seen.contains("instinct")
        );
        let (mut m, t) = (Memory::open(":memory:").unwrap(), tasks());
        let soon = t.local(unix_now().unwrap() + 3_600).unwrap();
        let ask = call("remind_me", json!({ "when": soon, "text": "a" }));
        assert!(run(&mut kit(&mut m, &t, &book(), &ana), &ask).starts_with("Error"));
        assert!(t.active().unwrap().is_empty());
        assert!(!run(&mut kit(&mut m, &t, &book(), &Person::Owner), &ask).starts_with("Error"));
        let cancel = call("cancel_task", json!({ "id": 1 }));
        assert!(run(&mut kit(&mut m, &t, &book(), &ana), &cancel).starts_with("Error"));
        assert_eq!(t.active().unwrap().len(), 1);
        assert!(!run(&mut kit(&mut m, &t, &book(), &Person::Owner), &cancel).starts_with("Error"));
        assert!(t.active().unwrap().is_empty());
    }

    #[test]
    fn every_defined_tool_exists() {
        let mut m = Memory::open(":memory:").unwrap();
        let tools = definitions(&Person::Owner);
        let tools = tools.as_array().unwrap();
        assert_eq!(tools.len(), 7);
        for tool in tools {
            let name = tool["function"]["name"].as_str().unwrap();
            assert!(
                !ask(&mut m, name, json!({})).contains("no such tool"),
                "{name}"
            );
        }
    }
}
