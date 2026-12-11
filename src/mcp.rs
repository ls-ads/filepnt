use std::{
    io::{self, BufRead, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::{inventory::Inventory, policy};

const PROTOCOL: &str = "2025-11-25";

pub fn serve(inventory: &mut Inventory, allow_env_names: bool) -> Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let response = match serde_json::from_str::<Value>(&line?) {
            Ok(request) => dispatch(inventory, &request, allow_env_names),
            Err(_) => Some(error(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn dispatch(inventory: &mut Inventory, request: &Value, allow_env_names: bool) -> Option<Value> {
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
        "initialize" => json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "filepnt", "version": env!("CARGO_PKG_VERSION")},
        }),
        "ping" => json!({}),
        "tools/list" => {
            let mut tools = vec![
                json!({"name": "index", "description": "Snapshot metadata for the configured root.",
                "inputSchema": {"type": "object", "additionalProperties": false}}),
                json!({"name": "list_files", "description": "List the latest completed inventory.",
                "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                    "after": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                }}}),
                json!({"name": "list_events", "description": "Show the latest scan and file changes.",
                "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                }}}),
            ];
            if allow_env_names {
                tools.push(json!({"name": "env_names", "description": "List variable names in a dotenv file, including ignored dotenv files. Values stay local.",
                    "inputSchema": {"type": "object", "additionalProperties": false, "required": ["path"], "properties": {
                        "path": {"type": "string", "description": "Root-relative dotenv path"}
                    }}}));
            }
            json!({"tools": tools})
        }
        "tools/call" => {
            let params = &request["params"];
            match call(inventory, params, allow_env_names) {
                Ok(value) => json!({"content": [{"type": "text", "text": value.to_string()}]}),
                Err(err) => {
                    json!({"isError": true, "content": [{"type": "text", "text": format!("{err:#}")}]})
                }
            }
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn call(inventory: &mut Inventory, params: &Value, allow_env_names: bool) -> Result<Value> {
    let arguments = &params["arguments"];
    let limit = match arguments.get("limit") {
        None => 50,
        Some(value) => match value.as_u64() {
            Some(limit @ 1..=100) => limit as u32,
            _ => bail!("limit must be an integer from 1 to 100"),
        },
    };
    match params["name"].as_str() {
        Some("index") => inventory.scan("mcp"),
        Some("list_files") => {
            let after = match arguments.get("after") {
                None => 0,
                Some(value) => match value.as_i64() {
                    Some(after) if after >= 0 => after,
                    _ => bail!("after must be a nonnegative integer"),
                },
            };
            inventory.files(after, limit)
        }
        Some("list_events") => inventory.history(limit),
        Some("env_names") if allow_env_names => {
            let path = arguments["path"]
                .as_str()
                .context("path must be a string")?;
            policy::env_names(inventory.root(), Path::new(path))
        }
        _ => bail!("unknown Filepnt tool"),
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
