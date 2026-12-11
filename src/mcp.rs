use std::{
    io::{self, BufRead, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::{inventory::Inventory, organize, policy};

const PROTOCOL: &str = "2025-11-25";

#[derive(Clone, Copy)]
pub struct Permissions {
    pub env_names: bool,
    pub content: bool,
    pub vision: bool,
    pub apply: bool,
    pub schedule: bool,
}

pub fn serve(inventory: &mut Inventory, permissions: Permissions) -> Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let response = match serde_json::from_str::<Value>(&line?) {
            Ok(request) => dispatch(inventory, &request, permissions),
            Err(_) => Some(error(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name":name,"description":description,"inputSchema":{
        "type":"object","properties":properties,"required":required,"additionalProperties":false
    }})
}

fn tools(p: Permissions) -> Value {
    let id = json!({"type":"integer","minimum":1});
    let cursor = json!({"type":"integer","minimum":0});
    let text = json!({"type":"string"});
    let limit = json!({"type":"integer","minimum":1,"maximum":100});
    let mut tools = vec![
        tool(
            "index",
            "Snapshot metadata for the configured root.",
            json!({}),
            &[],
        ),
        tool(
            "start_index",
            "Start a background metadata scan.",
            json!({}),
            &[],
        ),
        tool(
            "run_status",
            "Poll an inventory run.",
            json!({"run_id":id}),
            &["run_id"],
        ),
        tool(
            "list_files",
            "Page through the completed inventory.",
            json!({"after":cursor,"limit":limit}),
            &[],
        ),
        tool(
            "list_events",
            "Read recent scan and change events.",
            json!({"limit":limit}),
            &[],
        ),
        tool(
            "list_schemes",
            "List presets and ordered components.",
            json!({}),
            &[],
        ),
        tool(
            "list_plans",
            "List recent organization and undo plans.",
            json!({"limit":limit}),
            &[],
        ),
        tool(
            "plan_organization",
            "Index the root and preview an organization scheme.",
            json!({"scheme":text,"order":text}),
            &["scheme"],
        ),
        tool(
            "show_plan",
            "Page through a saved organization or undo plan.",
            json!({"plan_id":id,"after":cursor}),
            &["plan_id"],
        ),
        tool(
            "plan_undo",
            "Index the root and preview reversing a plan.",
            json!({"plan_id":id}),
            &["plan_id"],
        ),
        tool(
            "list_jobs",
            "List metadata-only scheduled scans.",
            json!({}),
            &[],
        ),
    ];
    if p.env_names {
        tools.push(tool(
            "env_names",
            "Return names from a root-relative dotenv file, including an ignored file.",
            json!({"path":text}),
            &["path"],
        ));
    }
    if p.content {
        tools.push(tool("read_file","Return a bounded text page and revision, or extraction status.",
            json!({"file_id":id,"offset":cursor,"limit":{"type":"integer","minimum":1,"maximum":12000},"image":{"type":"boolean"}}),&["file_id"]));
        tools.push(tool(
            "annotate_file",
            "Save model-derived metadata for a read revision.",
            json!({"file_id":id,"annotation":{"type":"object","additionalProperties":false,
                "required":["revision","summary","tags","sexual_content","model"],
                "properties":{"revision":text,"summary":text,"tags":{"type":"array","items":text},
                "sexual_content":{"enum":["unknown","present","absent"]},"model":text}}}),
            &["file_id", "annotation"],
        ));
    }
    if p.apply {
        tools.push(tool(
            "apply_plan",
            "Apply a reviewed and current move plan.",
            json!({"plan_id":id}),
            &["plan_id"],
        ));
    }
    if p.schedule {
        tools.push(tool(
            "install",
            "Schedule metadata-only scans.",
            json!({"minutes":{"type":"integer","minimum":1,"maximum":1440}}),
            &["minutes"],
        ));
        tools.push(tool(
            "uninstall",
            "Remove a scheduled scan.",
            json!({"job_id":text}),
            &["job_id"],
        ));
    }
    json!({"tools":tools})
}

fn dispatch(inventory: &mut Inventory, request: &Value, permissions: Permissions) -> Option<Value> {
    let id = request.get("id");
    let method = request["method"].as_str();
    if request["jsonrpc"] != "2.0" || method.is_none() {
        return Some(error(
            id.cloned().unwrap_or(Value::Null),
            -32600,
            "Invalid request",
        ));
    }
    let id = id?.clone();
    let result = match method? {
        "initialize" => json!({"protocolVersion":PROTOCOL,"capabilities":{"tools":{}},
            "serverInfo":{"name":"filepnt","version":env!("CARGO_PKG_VERSION")}}),
        "ping" => json!({}),
        "tools/list" => tools(permissions),
        "tools/call" => match call(inventory, &request["params"], permissions) {
            Ok(mut value) => {
                let image = value
                    .as_object_mut()
                    .and_then(|object| object.remove("image"));
                let mut content = vec![json!({"type":"text","text":value.to_string()})];
                if let Some(image) = image.filter(|image| !image.is_null()) {
                    content.push(image);
                }
                json!({"content":content})
            }
            Err(err) => {
                json!({"isError":true,"content":[{"type":"text","text":format!("{err:#}")}]})
            }
        },
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn call(inventory: &mut Inventory, params: &Value, p: Permissions) -> Result<Value> {
    let arguments = &params["arguments"];
    let string = |key: &str| {
        arguments[key]
            .as_str()
            .with_context(|| format!("{key} must be a string"))
    };
    let id = |key: &str| {
        arguments[key]
            .as_i64()
            .filter(|id| *id > 0)
            .with_context(|| format!("{key} must be a positive integer"))
    };
    let integer = |key: &str, default: u64, min: u64, max: u64| match arguments.get(key) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .filter(|v| (min..=max).contains(v))
            .with_context(|| format!("{key} must be an integer in {min}..={max}")),
    };
    let cursor = || Ok::<_, anyhow::Error>(integer("after", 0, 0, i64::MAX as u64)? as i64);
    match params["name"].as_str() {
        Some("index") => inventory.scan("mcp"),
        Some("start_index") => inventory.start_index(),
        Some("run_status") => inventory.run_status(id("run_id")?),
        Some("list_files") => inventory.files(cursor()?, integer("limit", 50, 1, 100)? as u32),
        Some("list_events") => inventory.history(integer("limit", 50, 1, 100)? as u32),
        Some("list_schemes") => Ok(organize::schemes()),
        Some("list_plans") => inventory.plans(integer("limit", 50, 1, 100)? as u32),
        Some("plan_organization") => {
            inventory.plan(string("scheme")?, arguments["order"].as_str(), "mcp")
        }
        Some("show_plan") => inventory.show_plan(id("plan_id")?, cursor()?),
        Some("plan_undo") => inventory.undo(id("plan_id")?, "mcp"),
        Some("list_jobs") => inventory.jobs(),
        Some("env_names") if p.env_names => {
            policy::env_names(inventory.root(), Path::new(string("path")?))
        }
        Some("read_file") if p.content => inventory.read_file(
            id("file_id")?,
            integer("offset", 0, 0, 524288)? as usize,
            integer("limit", 4000, 1, 12000)? as usize,
            p.vision && arguments["image"] == true,
        ),
        Some("annotate_file") if p.content => inventory.annotate_file(
            id("file_id")?,
            serde_json::from_value(arguments["annotation"].clone())?,
            "mcp",
        ),
        Some("apply_plan") if p.apply => inventory.apply(id("plan_id")?, "mcp"),
        Some("install") if p.schedule => {
            inventory.install(integer("minutes", 0, 1, 1440)? as u32, "mcp")
        }
        Some("uninstall") if p.schedule => inventory.uninstall(string("job_id")?, "mcp"),
        _ => bail!("unknown or disabled Filepnt tool"),
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
