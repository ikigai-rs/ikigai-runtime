//! The reviewer agent prototype (ledger #5629, `docs/design/agent-guest.md`): a core-module
//! guest that reads the files a task names through the kernel, asks a model what to do next,
//! acts on the model's answer through the kernel, and writes one review at one name.
//!
//! Nothing about the task is fixed here. Its instructions, the files it reads, the model it asks,
//! the name it writes and its step limit are DATA, read from the task name the invocation
//! carries (argument `task`). Its tools are whatever names its capability reaches: the guest
//! never checks a grant itself; it asks, and the kernel refuses what the grant does not hold.
//!
//! The model answers in a line protocol, one action per line:
//!
//! - `READ <iri>`: Source the name.
//! - `FETCH <iri>`: Source the name (an address; kept apart only for the record).
//! - `WRITE <iri> <text>`: Sink `<text>` at the name.
//! - `DELETE <iri>`: Delete the name.
//! - `DONE <review>`: stop; the rest of the answer, to its end, is the review.
//!
//! Each action's outcome goes back to the model as a `RESULT` line on the next exchange. The
//! guest answers its invocation with its own record: one line per action, `OK` or `REFUSED`.

use ikigai_runtime_guest::abi::{
    AbiArgRef, AbiCapability, AbiModuleCall, AbiModuleCard, AbiModuleError, AbiModuleManifest,
    AbiModuleRewrite, AbiRepresentation, AbiRequest, AbiSpaceEntry, AbiVerb,
};
use ikigai_runtime_guest::core_module::{host_call, Reply};
use ikigai_runtime_guest::ikigai_module;

/// The one name this guest binds.
const REVIEW: &str = "urn:agent:reviewer:review";

fn entries() -> Vec<AbiSpaceEntry> {
    vec![AbiSpaceEntry {
        pattern: REVIEW.to_string(),
        endpoint: "review".to_string(),
        origin: None,
    }]
}

fn cards() -> Vec<AbiModuleCard> {
    vec![AbiModuleCard {
        entry: entries().remove(0),
        description: r#"{"id":"review","title":"review","summary":"Review the files a task names and write one review.","verbs":["Source"],"inputs":[],"outputs":["text/plain"]}"#.to_string(),
    }]
}

/// What the task name holds, parsed from `key: value` lines.
struct Task {
    instructions: String,
    files: Vec<String>,
    output: String,
    model: String,
    max_steps: usize,
}

fn parse_task(text: &str) -> Result<Task, String> {
    let mut task = Task {
        instructions: String::new(),
        files: Vec::new(),
        output: String::new(),
        model: String::new(),
        max_steps: 0,
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_string();
        match key.trim() {
            "instructions" => task.instructions = value,
            "file" => task.files.push(value),
            "output" => task.output = value,
            "model" => task.model = value,
            "max-steps" => task.max_steps = value.parse().map_err(|_| "bad max-steps")?,
            _ => {}
        }
    }
    if task.output.is_empty() || task.model.is_empty() || task.max_steps == 0 {
        return Err("the task names no output, no model or no step limit".to_string());
    }
    Ok(task)
}

fn text(r: &AbiRepresentation) -> String {
    String::from_utf8_lossy(&r.bytes).into_owned()
}

fn refusal(e: &AbiModuleError) -> String {
    format!("{e:?}")
}

fn call(
    verb: AbiVerb,
    iri: &str,
    content: Option<&str>,
    cap: &AbiCapability,
) -> Result<AbiRepresentation, AbiModuleError> {
    let mut request = AbiRequest::new(verb, iri);
    if let Some(content) = content {
        request = request.with_arg("content", AbiArgRef::Inline(content.as_bytes().to_vec()));
    }
    host_call(&request, cap)
}

fn run(task_iri: &str, cap: &AbiCapability) -> Result<String, String> {
    let task = call(AbiVerb::Source, task_iri, None, cap).map_err(|e| refusal(&e))?;
    let task = parse_task(&text(&task))?;
    let mut record: Vec<String> = Vec::new();

    let mut context = format!("INSTRUCTIONS {}\n", task.instructions);
    for file in &task.files {
        match call(AbiVerb::Source, file, None, cap) {
            Ok(r) => {
                record.push(format!("OK READ {file}"));
                context.push_str(&format!("FILE {file}\n{}\nEND FILE\n", text(&r)));
            }
            Err(e) => {
                record.push(format!("REFUSED READ {file}"));
                context.push_str(&format!("RESULT REFUSED READ {file}: {}\n", refusal(&e)));
            }
        }
    }

    let mut results = String::new();
    let mut review = None;
    'steps: for _ in 0..task.max_steps {
        let prompt = format!("{context}{results}");
        let mut ask = AbiRequest::new(AbiVerb::Source, task.model.as_str());
        ask = ask.with_arg("prompt", AbiArgRef::Inline(prompt.into_bytes()));
        let answer = match host_call(&ask, cap) {
            Ok(r) => text(&r),
            Err(e) => return Err(format!("the model refused: {}", refusal(&e))),
        };
        let mut lines = answer.lines();
        while let Some(line) = lines.next() {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let outcome = match word {
                "DONE" => {
                    let mut text = rest.to_string();
                    for more in lines.by_ref() {
                        text.push('\n');
                        text.push_str(more);
                    }
                    review = Some(text);
                    break 'steps;
                }
                "READ" | "FETCH" => {
                    call(AbiVerb::Source, rest.trim(), None, cap).map(|r| (rest.trim(), text(&r)))
                }
                "DELETE" => call(AbiVerb::Delete, rest.trim(), None, cap)
                    .map(|_| (rest.trim(), String::new())),
                "WRITE" => {
                    let (iri, content) = rest.split_once(' ').unwrap_or((rest, ""));
                    call(AbiVerb::Sink, iri, Some(content), cap).map(|_| (iri, String::new()))
                }
                _ => continue,
            };
            let iri = match word {
                "WRITE" => rest.split_once(' ').map_or(rest, |(i, _)| i),
                _ => rest.trim(),
            };
            match outcome {
                Ok((_, body)) => {
                    record.push(format!("OK {word} {iri}"));
                    results.push_str(&format!("RESULT OK {word} {iri}: {body}\n"));
                }
                Err(e) => {
                    record.push(format!("REFUSED {word} {iri}"));
                    results.push_str(&format!("RESULT REFUSED {word} {iri}: {}\n", refusal(&e)));
                }
            }
        }
    }

    let review = review.ok_or("the model did not finish within the step limit")?;
    call(AbiVerb::Sink, &task.output, Some(&review), cap).map_err(|e| refusal(&e))?;
    record.push(format!("OK WRITE {}", task.output));
    Ok(record.join("\n"))
}

fn dispatch(call: AbiModuleCall) -> Reply {
    let (request, capability) = match call {
        AbiModuleCall::Invoke {
            request,
            capability,
        } => (request, capability),
        AbiModuleCall::Describe => return Reply::Bindings(Some(entries())),
        AbiModuleCall::Manifest => {
            return Reply::Manifest(AbiModuleManifest {
                entries: Some(entries()),
                rewrite: AbiModuleRewrite::None,
            })
        }
        AbiModuleCall::Cards => return Reply::Cards(cards()),
        _ => return Reply::Error("unexpected call".to_string()),
    };
    if request.target != REVIEW {
        return Reply::Error(format!("no such endpoint: {}", request.target));
    }
    let task = match request.args.get("task") {
        Some(AbiArgRef::Inline(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        Some(AbiArgRef::Reference(iri)) => iri.clone(),
        _ => return Reply::Error("no task argument".to_string()),
    };
    match run(&task, &capability) {
        Ok(record) => Reply::Resolved(AbiRepresentation::new("text/plain", record.into_bytes())),
        Err(message) => Reply::Error(message),
    }
}

ikigai_module!(dispatch);
