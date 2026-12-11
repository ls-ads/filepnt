use std::io::{self, BufRead, Write};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::inventory::Inventory;

const PROTOCOL: &str = "2025-11-25";

pub fn serve(inventory: &mut Inventory) -> Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let response = match serde_json::from_str::<Value>(&line?) {
            Ok(request) => dispatch(inventory, &request),
            Err(_) => Some(error(Value::Null, -32700, "Parse error")),
        };
        if let Some(response) = response {
            writeln!(output, "{response}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn dispatch(inventory: &mut Inventory, request: &Value) -> Option<Value> {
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
        "tools/list" => json!({"tools": [
            {"name": "index", "description": "Snapshot metadata for the configured root.",
                "inputSchema": {"type": "object", "additionalProperties": false}},
            {"name": "list_files", "description": "List the latest completed inventory.",
                "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                    "after": {"type": "integer", "minimum": 0},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                }}},
            {"name": "list_events", "description": "Show the latest scan and file changes.",
                "inputSchema": {"type": "object", "additionalProperties": false, "properties": {
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100}
                }}}
        ]}),
        "tools/call" => {
            let params = &request["params"];
            match call(inventory, params) {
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

fn call(inventory: &mut Inventory, params: &Value) -> Result<Value> {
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
        _ => bail!("unknown Filepnt tool"),
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
