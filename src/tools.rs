use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::contacts::Person;
use crate::llm::ToolCall;
use crate::memory::{Memory, NewFact};
use crate::tasks::{Tasks, unix_now};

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
            "Cancel a reminder. To change one, cancel it and set another.",
            json!({ "id": { "type": "integer", "description": "The reminder's number." } }),
            json!(["id"]),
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

/// Runs a tool and returns what the model should read. The person comes from the harness,
/// never from the model. A mistake goes back as text, so the model can try again.
pub fn run(
    memory: &mut Memory,
    tasks: &Tasks,
    person: &Person,
    utc_offset: &str,
    call: &ToolCall,
) -> String {
    try_run(memory, tasks, person, utc_offset, call)
        .unwrap_or_else(|error| format!("Error: {error:#}"))
}

fn try_run(
    memory: &mut Memory,
    tasks: &Tasks,
    person: &Person,
    utc_offset: &str,
    call: &ToolCall,
) -> Result<String> {
    match call.function.name.as_str() {
        "remember" => {
            let asked: Remember = arguments(call)?;
            let fact = NewFact {
                kind: asked.kind,
                text: asked.text,
                due: asked.due.filter(|due| !due.trim().is_empty()),
                replaces: asked.replaces,
            };
            let id = memory.remember(person, &fact)?;
            Ok(format!("Saved as #{id}."))
        }
        "forget_fact" => {
            let Number { id } = arguments(call)?;
            if !memory.forget_fact(person, id)? {
                bail!("there is no fact #{id}");
            }
            Ok("Erased. The messages where they told you are still in the conversation.".into())
        }
        "search_memory" => {
            let Search { query } = arguments(call)?;
            let found = memory.search(person, &query, utc_offset)?;
            if found.is_empty() {
                return Ok("Nothing found. Try other words once, then say you do not know.".into());
            }
            Ok(found.join("\n"))
        }
        // Contacts do not get these, but a model can ask for a tool it was not given.
        "remind_me" if *person == Person::Owner => {
            let asked: RemindMe = arguments(call)?;
            let repeat = asked.repeat.filter(|repeat| !repeat.is_empty());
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
        other => bail!("no such tool: {other}"),
    }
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

    fn ask(memory: &mut Memory, name: &str, arguments: Value) -> String {
        let call = call(name, arguments);
        run(memory, &tasks(), &Person::Owner, "-03:00", &call)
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
        let zone = "-03:00";
        assert!(run(&mut m, &tasks(), &Person::Owner, zone, &broken).starts_with("Error"));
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
        assert!(!run(&mut m, &tasks(), &ana, "-03:00", &sneaky).contains("owner secret"));
    }

    #[test]
    fn contacts_neither_see_nor_reach_reminders() {
        let ana = contact("5511911112222", "Ana");
        let seen = definitions(&ana).to_string();
        assert!(!seen.contains("remind_me") && !seen.contains("cancel_task"));
        let (mut m, t) = (Memory::open(":memory:").unwrap(), tasks());
        let soon = t.local(unix_now().unwrap() + 3_600).unwrap();
        let ask = call("remind_me", json!({ "when": soon, "text": "a" }));
        assert!(run(&mut m, &t, &ana, "-03:00", &ask).starts_with("Error"));
        assert!(t.active().unwrap().is_empty());
        assert!(!run(&mut m, &t, &Person::Owner, "-03:00", &ask).starts_with("Error"));
        let cancel = call("cancel_task", json!({ "id": 1 }));
        assert!(run(&mut m, &t, &ana, "-03:00", &cancel).starts_with("Error"));
        assert_eq!(t.active().unwrap().len(), 1);
        assert!(!run(&mut m, &t, &Person::Owner, "-03:00", &cancel).starts_with("Error"));
        assert!(t.active().unwrap().is_empty());
    }

    #[test]
    fn every_defined_tool_exists() {
        let mut m = Memory::open(":memory:").unwrap();
        let tools = definitions(&Person::Owner);
        let tools = tools.as_array().unwrap();
        assert_eq!(tools.len(), 5);
        for tool in tools {
            let name = tool["function"]["name"].as_str().unwrap();
            assert!(
                !ask(&mut m, name, json!({})).contains("no such tool"),
                "{name}"
            );
        }
    }
}
