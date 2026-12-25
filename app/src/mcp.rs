//! Minimal MCP client (stdio transport, tools only).

use crate::engine::CREATE_NO_WINDOW;
use crate::tools::{Source, Tool};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(60);

struct Server {
    name: String,
    config: Value,
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    replies: mpsc::Receiver<Value>,
    next: u64,
    specs: Vec<Value>,
}

/// PATH lookup that also finds npx.cmd and the like.
fn which(command: &str) -> Option<PathBuf> {
    let extensions = ["", ".exe", ".cmd", ".bat"];
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders = std::iter::once(PathBuf::new()).filter(|_| Path::new(command).is_absolute()).chain(std::env::split_paths(&path));
    folders
        .flat_map(|d| extensions.map(|e| d.join(format!("{command}{e}"))))
        .find(|p| p.is_file() && p.extension().is_some_and(|e| ["exe", "cmd", "bat"].iter().any(|x| e.eq_ignore_ascii_case(x))))
}

fn write(stdin: &Mutex<ChildStdin>, mut message: Value) -> Result<(), String> {
    message["jsonrpc"] = json!("2.0");
    let mut pipe = stdin.lock().unwrap();
    writeln!(pipe, "{message}").and_then(|_| pipe.flush()).map_err(|_| "the MCP server has stopped".into())
}

impl Server {
    fn start(name: &str, config: &Value) -> Result<Server, String> {
        let command = config["command"].as_str().ok_or("command がありません")?;
        let program = which(command).ok_or(format!("コマンドが見つかりません: {command}"))?;
        let args = config["args"].as_array().into_iter().flatten().filter_map(Value::as_str);
        let env = config["env"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k, v.as_str()?)));
        let mut child = Command::new(program)
            .args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, replies) = mpsc::channel();
        let back = stdin.clone();
        std::thread::spawn(move || {
            for line in stdout.split(b'\n').map_while(Result::ok) {
                let Ok(message) = serde_json::from_slice::<Value>(&line) else { continue };
                if message.get("method").is_none() {
                    if sender.send(message).is_err() {
                        break;
                    }
                } else if message.get("id").is_some() {
                    let answer = if message["method"] == "ping" {
                        json!({"id": message["id"], "result": {}})
                    } else {
                        json!({"id": message["id"], "error": {"code": -32601, "message": "unsupported"}})
                    };
                    let _ = write(&back, answer);
                }
            }
        });
        let mut server = Server { name: name.into(), config: config.clone(), child, stdin, replies, next: 0, specs: vec![] };
        server.request("initialize", json!({
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "dory", "version": env!("CARGO_PKG_VERSION")},
        }))?;
        write(&server.stdin, json!({"method": "notifications/initialized"}))?;
        let mut params = json!({});
        loop {
            let page = server.request("tools/list", params)?;
            server.specs.extend(page["tools"].as_array().cloned().unwrap_or_default());
            match page.get("nextCursor").filter(|c| c.is_string()) {
                Some(cursor) => params = json!({"cursor": cursor}),
                None => return Ok(server),
            }
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        write(&self.stdin, json!({"id": self.next, "method": method, "params": params}))?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let reply = self.replies.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => format!("MCP server {} did not answer within 60 seconds", self.name),
                mpsc::RecvTimeoutError::Disconnected => format!("MCP server {} has stopped", self.name),
            })?;
            if reply["id"] != self.next {
                continue; // late answer to a request that timed out
            }
            return match reply.get("error") {
                Some(e) => Err(e["message"].as_str().map_or_else(|| e.to_string(), String::from)),
                None => Ok(reply["result"].clone()),
            };
        }
    }

    fn listed(&self, key: &str, name: &str) -> bool {
        self.config[key].as_array().is_some_and(|a| a.iter().any(|v| v == name))
    }

    fn tools(&self) -> Vec<Tool> {
        self.specs
            .iter()
            .filter_map(|s| Some((s, s["name"].as_str()?)))
            .filter(|(_, name)| !self.listed("disabledTools", name))
            .map(|(s, name)| Tool {
                name: name.into(),
                description: s["description"].as_str().unwrap_or("").into(),
                schema: s["inputSchema"].clone(),
                needs_approval: !self.listed("autoApprove", name),
                source: Source::Mcp(self.name.clone()),
            })
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The servers in mcp.json, started on first use.
pub struct Hub {
    config: PathBuf,
    servers: Mutex<HashMap<String, Arc<Mutex<Server>>>>,
}

impl Hub {
    pub fn new(config: PathBuf) -> Hub {
        Hub { config, servers: Mutex::default() }
    }

    fn configs(&self) -> Result<Vec<(String, Value)>, String> {
        let Ok(text) = std::fs::read_to_string(&self.config) else { return Ok(vec![]) };
        let parsed: Value = serde_json::from_str(&text).map_err(|e| format!("mcp.json を読めません: {e}"))?;
        Ok(parsed["mcpServers"].as_object().into_iter().flatten().map(|(n, c)| (n.clone(), c.clone())).collect())
    }

    fn server(&self, name: &str, config: &Value) -> Result<Arc<Mutex<Server>>, String> {
        let mut servers = self.servers.lock().unwrap();
        // A server busy with another chat's call is alive.
        if let Some(s) = servers.get(name).filter(|s| s.try_lock().map_or(true, |mut s| matches!(s.child.try_wait(), Ok(None)))) {
            return Ok(s.clone());
        }
        let server = Arc::new(Mutex::new(Server::start(name, config)?));
        servers.insert(name.into(), server.clone());
        Ok(server)
    }

    pub fn tools(&self, notice: &dyn Fn(String)) -> Vec<Tool> {
        let configs = self.configs().unwrap_or_else(|e| {
            notice(e);
            vec![]
        });
        let mut found = Vec::new();
        for (name, config) in configs.iter().filter(|(_, c)| c["disabled"] != true) {
            match self.server(name, config) {
                Ok(server) => found.extend(server.lock().unwrap().tools()),
                Err(e) => notice(format!("MCPサーバー {name} を起動できません: {e}")),
            }
        }
        found
    }

    /// Every configured server with its tools, for the settings page.
    pub fn describe(&self) -> Vec<Value> {
        let describe = |(name, config): (String, Value)| {
            let command = std::iter::once(&config["command"]).chain(config["args"].as_array().into_iter().flatten()).filter_map(Value::as_str);
            let mut out = json!({"name": name, "command": command.collect::<Vec<_>>().join(" "), "enabled": config["disabled"] != true, "tools": []});
            if config["disabled"] != true {
                match self.server(&name, &config) {
                    Ok(server) => {
                        let server = server.lock().unwrap();
                        let mode = |n: &str| if server.listed("disabledTools", n) { "off" } else if server.listed("autoApprove", n) { "auto" } else { "ask" };
                        let tools = server.specs.iter().filter_map(|s| Some(json!({"name": s["name"], "description": s["description"], "mode": mode(s["name"].as_str()?)})));
                        out["tools"] = tools.collect();
                    }
                    Err(e) => out["error"] = json!(e),
                }
            }
            out
        };
        self.configs().unwrap_or_default().into_iter().map(describe).collect()
    }

    pub fn call(&self, server: &str, tool: &str, args: &Value) -> Result<String, String> {
        let server = self.servers.lock().unwrap().get(server).cloned().ok_or("the MCP server has stopped")?;
        let result = server.lock().unwrap().request("tools/call", json!({"name": tool, "arguments": args}))?;
        let parts = result["content"].as_array().into_iter().flatten().map(|c| match c["text"].as_str() {
            Some(text) => text.to_string(),
            None => format!("({} content omitted: this model reads text only)", c["type"].as_str().unwrap_or("other")),
        });
        let text = parts.collect::<Vec<_>>().join("\n");
        if result["isError"] == true {
            return Err(if text.is_empty() { "tool failed".into() } else { text });
        }
        Ok(if text.is_empty() { "(no output)".into() } else { text })
    }

    pub fn close(&self) {
        self.servers.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::temp;

    const SERVER: &str = r#"
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    r = {"initialize": {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {}},
         "tools/list": {"tools": [{"name": "echo", "description": "Echo", "inputSchema": {}}, {"name": "hidden", "inputSchema": {}}]}}.get(m["method"])
    if r is None:
        if m["params"]["arguments"].get("n") == 0: sys.exit()
        r = {"content": [{"type": "text", "text": "got " + json.dumps(m["params"]["arguments"])}, {"type": "image", "data": ""}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

    #[test]
    fn servers_start_answer_and_restart() {
        let dir = temp("mcp");
        std::fs::write(dir.join("server.py"), SERVER).unwrap();
        let config = json!({"mcpServers": {
            "demo": {"command": "python", "args": [dir.join("server.py")], "disabledTools": ["hidden"], "autoApprove": ["echo"]},
            "gone": {"command": "no-such-command"},
        }});
        std::fs::write(dir.join("mcp.json"), config.to_string()).unwrap();
        let hub = Hub::new(dir.join("mcp.json"));
        let notices = Mutex::new(Vec::new());
        let tools = hub.tools(&|n| notices.lock().unwrap().push(n));
        assert!(tools.len() == 1 && tools[0].name == "echo" && !tools[0].needs_approval);
        assert!(notices.lock().unwrap()[0].contains("gone"));
        assert_eq!(hub.call("demo", "echo", &json!({"n": 5})).unwrap(), "got {\"n\": 5}\n(image content omitted: this model reads text only)");
        assert!(hub.call("demo", "echo", &json!({"n": 0})).unwrap_err().contains("has stopped"));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(hub.tools(&|_| {}).len(), 1); // a stopped server is started again
        assert!(hub.call("demo", "echo", &json!({"n": 1})).is_ok());
        let listed = hub.describe();
        assert!(listed[0]["tools"][0]["mode"] == "auto" && listed[0]["tools"][1]["mode"] == "off" && listed[1]["error"].is_string());
    }
}
