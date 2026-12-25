//! Sessions: chat files, the runs working on them, and the shared model and MCP servers.

use crate::agent::{Agent, Fail, Host, Mode};
use crate::engine::{Engine, Model, Rng};
use crate::mcp::Hub;
use crate::settings::{self, ModelConfig, model_config};
use crate::skills;
use crate::tools::{Workspace, file_tools, slice, text};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, UNIX_EPOCH};

const IDLE_MINUTES: u64 = 5;
const MODES: [(&str, Mode); 3] = [("ask", Mode::Ask), ("edits", Mode::Edits), ("plan", Mode::Plan)];

type Result<T> = std::result::Result<T, String>;

enum Job {
    Message { text: String, files: Vec<String>, think: bool },
    Compact,
}

/// The work on one chat: the current job, and messages sent meanwhile.
#[derive(Default)]
struct Run {
    queue: VecDeque<Job>,
    cancel: Arc<AtomicBool>,
    approval: Option<mpsc::Sender<bool>>,
}

pub struct App {
    pub root: PathBuf,
    data: PathBuf,
    send: Box<dyn Fn(Value) + Send + Sync>,
    engine: Mutex<Option<Engine>>,
    used: Mutex<Instant>,
    pub hub: Hub,
    /// Windows refuses to replace or delete a file that another thread is reading.
    files: Mutex<()>,
    runs: Mutex<HashMap<String, Run>>,
    workspace: Mutex<Workspace>,
    mode: AtomicU8,
    settings: Mutex<Value>,
}

pub fn open_folder(path: &Path) -> Result<Value> {
    std::process::Command::new("explorer").arg(path).spawn().map_err(|e| e.to_string())?;
    Ok(Value::Null)
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

impl App {
    pub fn new(root: PathBuf, data: PathBuf, send: Box<dyn Fn(Value) + Send + Sync>) -> Result<Arc<App>> {
        std::fs::create_dir_all(data.join("chats")).map_err(|e| e.to_string())?;
        let settings: Value = std::fs::read(data.join("settings.json")).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
        let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Dory");
        // The saved folder may be on a drive that is gone.
        let workspace = settings["workspace"].as_str().and_then(|p| Workspace::open(p.as_ref()).ok()).map_or_else(|| Workspace::open(&home), Ok)?;
        let mode = MODES.iter().position(|m| settings["mode"] == m.0).unwrap_or(0) as u8;
        let app = Arc::new(App {
            hub: Hub::new(root.join("mcp.json")),
            root,
            data,
            send,
            engine: Mutex::default(),
            used: Mutex::new(Instant::now()),
            files: Mutex::default(),
            runs: Mutex::default(),
            workspace: Mutex::new(workspace),
            mode: AtomicU8::new(mode),
            settings: Mutex::new(if settings.is_object() { settings } else { json!({}) }),
        });
        let watched = Arc::downgrade(&app);
        std::thread::spawn(move || {
            while let Some(app) = watched.upgrade() {
                app.unload_if_idle();
                drop(app);
                std::thread::sleep(Duration::from_secs(15));
            }
        });
        Ok(app)
    }

    pub fn model_config(&self) -> ModelConfig {
        model_config(&self.settings.lock().unwrap(), &self.root)
    }

    /// 0 keeps the model loaded.
    pub fn idle_minutes(&self) -> u64 {
        self.settings.lock().unwrap()["idle_minutes"].as_u64().unwrap_or(IDLE_MINUTES)
    }

    pub fn update_settings(&self, change: Value) -> Result<()> {
        let mut settings = self.settings.lock().unwrap();
        for (key, value) in change.as_object().into_iter().flatten() {
            settings[key] = value.clone();
        }
        settings::write(&self.data.join("settings.json"), &settings.to_string())
    }

    fn all_idle(&self) -> Result<()> {
        if self.runs.lock().unwrap().is_empty() { Ok(()) } else { Err("実行中のセッションが終わってから変更してください".into()) }
    }

    /// The next message starts the engine again with the new settings.
    pub fn restart_engine(&self) -> Result<()> {
        self.all_idle()?;
        *self.engine.lock().unwrap() = None;
        Ok(())
    }

    pub fn restart_servers(&self) -> Result<()> {
        self.all_idle()?;
        self.hub.close();
        Ok(())
    }

    fn unload_if_idle(&self) {
        let minutes = self.idle_minutes();
        let limit = Duration::from_secs(minutes * 60);
        if minutes > 0 && self.runs.lock().unwrap().is_empty() && self.used.lock().unwrap().elapsed() >= limit {
            if let Ok(mut engine) = self.engine.try_lock() {
                *engine = None;
            }
            self.hub.close();
        }
    }

    fn emit(&self, chat: &str, mut event: Value) {
        event["chat"] = json!(chat);
        (self.send)(event);
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid session id".into());
        }
        Ok(self.data.join("chats").join(format!("{id}.json")))
    }

    fn read(&self, id: &str) -> Result<Value> {
        let path = self.path(id)?;
        let _guard = self.files.lock().unwrap();
        serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }

    /// `change` edits the stored chat in place, so a rename and a running reply cannot undo each other.
    fn store(&self, id: &str, new: bool, change: impl FnOnce(&mut Value)) -> Result<()> {
        let path = self.path(id)?;
        let _guard = self.files.lock().unwrap();
        let mut chat = match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).map_err(|e| e.to_string())?,
            Err(_) if new => json!({"id": id}),
            Err(_) => return Ok(()), // deleted while its reply was running
        };
        change(&mut chat);
        let part = path.with_extension("part");
        std::fs::write(&part, chat.to_string()).and_then(|_| std::fs::rename(&part, &path)).map_err(|e| e.to_string())
    }

    fn state_of(&self, id: &str) -> &'static str {
        match self.runs.lock().unwrap().get(id) {
            Some(r) if r.approval.is_some() => "approval",
            Some(_) => "running",
            None => "idle",
        }
    }

    // shortcut: parses every chat file to list them; keep an index once there are thousands.
    fn chats(&self) -> Vec<Value> {
        let folder = std::fs::read_dir(self.data.join("chats")).into_iter().flatten().flatten();
        let mut chats: Vec<Value> = folder
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| {
                let id = e.path().file_stem()?.to_string_lossy().into_owned();
                let chat = self.read(&id).ok()?;
                let updated = e.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
                Some(json!({"id": id, "title": chat["title"], "updated": updated, "workspace": chat["workspace"], "state": self.state_of(&id)}))
            })
            .collect();
        chats.sort_by_key(|c| std::cmp::Reverse(c["updated"].as_u64()));
        chats
    }

    fn workspace_of(&self, chat: &Value) -> Result<Workspace> {
        match chat["workspace"].as_str() {
            Some(path) if PathBuf::from(path).is_dir() => Workspace::open(path.as_ref()),
            Some(path) => Err(format!("作業フォルダが見つかりません: {path}")),
            None => Ok(self.workspace.lock().unwrap().clone()),
        }
    }

    /// The folder of the session on screen, or the current one before a session exists.
    fn shown(&self, request: &Value) -> Result<Workspace> {
        match request["id"].as_str() {
            Some(id) => self.workspace_of(&self.read(id)?),
            None => Ok(self.workspace.lock().unwrap().clone()),
        }
    }

    /// One request from the window.
    pub fn handle(self: &Arc<App>, command: &str, query: &str, body: &[u8]) -> Result<Value> {
        if command == "upload" {
            // query: the session id (may be empty), then the percent-encoded name
            let (id, name) = query.split_once('/').ok_or("bad upload")?;
            let workspace = self.shown(&if id.is_empty() { json!({}) } else { json!({"id": id}) })?;
            return Ok(json!(workspace.add_document(&percent_decode(name), body)?));
        }
        let r: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
        let id = text(&r, "id");
        match command {
            "state" => Ok(json!({
                "chats": self.chats(), "workspace": self.workspace.lock().unwrap().root,
                "mode": MODES[self.mode.load(Ordering::Relaxed) as usize].0, "skills": skills::names(&self.root.join("skills")),
            })),
            "chat" => {
                let mut chat = self.read(id)?;
                chat["state"] = json!(self.state_of(id));
                Ok(chat)
            }
            "send" => {
                let message = text(&r, "text").trim().to_string();
                if message.is_empty() {
                    return Err("empty message".into());
                }
                let id = if id.is_empty() { self.create(&message)? } else { self.read(id)?; id.to_string() };
                self.enqueue(&id, Job::Message { text: message, files: strings(&r["files"]), think: r["think"] == true });
                Ok(json!(id))
            }
            "compact" => {
                self.read(id)?;
                self.enqueue(id, Job::Compact);
                Ok(json!(null))
            }
            "stop" => {
                self.stop(id);
                Ok(json!(null))
            }
            "approve" => {
                let sender = self.runs.lock().unwrap().get_mut(id).and_then(|run| run.approval.take()).ok_or("nothing to approve")?;
                sender.send(r["ok"] == true).map_err(|e| e.to_string())?;
                Ok(json!(null))
            }
            "rename" => {
                self.store(id, false, |chat| chat["title"] = json!(slice(text(&r, "title").trim(), 0, 80)))?;
                Ok(json!(null))
            }
            "delete" => {
                self.stop(id);
                let path = self.path(id)?;
                let _guard = self.files.lock().unwrap();
                std::fs::remove_file(path).map_err(|e| e.to_string())?;
                Ok(json!(null))
            }
            "mode" => {
                let i = MODES.iter().position(|m| r["mode"] == m.0).ok_or("unknown mode")?;
                self.mode.store(i as u8, Ordering::Relaxed);
                self.update_settings(json!({"mode": MODES[i].0}))?;
                Ok(json!(null))
            }
            "pick_workspace" => {
                let current = self.workspace.lock().unwrap().root.clone();
                if let Some(folder) = rfd::FileDialog::new().set_title("作業フォルダを選択").set_directory(current).pick_folder() {
                    self.set_workspace(&folder)?;
                }
                Ok(json!(self.workspace.lock().unwrap().root))
            }
            "set_workspace" => {
                let folder = PathBuf::from(text(&r, "path"));
                if !folder.is_dir() {
                    return Err("フォルダが見つかりません".into());
                }
                self.set_workspace(&folder)?;
                Ok(json!(null))
            }
            "files" => {
                let ws = self.shown(&r)?;
                let mut paths: Vec<String> = ws.walk(&ws.root, 3000).iter().map(|p| ws.rel(p)).collect();
                paths.sort_by_key(|p| p.to_lowercase());
                Ok(json!(paths))
            }
            "entries" => Ok(json!(self.shown(&r)?.entries(text(&r, "path"))?)),
            "read" => {
                let ws = self.shown(&r)?;
                Ok(json!(slice(&crate::tools::read_document(&ws.locate(text(&r, "path"))?)?, 0, 200_000)))
            }
            "reveal" => {
                open_folder(&self.shown(&r)?.root)
            }
            _ => settings::handle(self, command, &r),
        }
    }

    fn set_workspace(&self, folder: &Path) -> Result<()> {
        let workspace = Workspace::open(folder)?;
        self.update_settings(json!({"workspace": workspace.root}))?;
        *self.workspace.lock().unwrap() = workspace;
        Ok(())
    }

    fn create(&self, message: &str) -> Result<String> {
        let mut rng = Rng::new();
        let id = format!("{:016x}{:016x}", rng.next(), rng.next());
        let root = self.workspace.lock().unwrap().root.clone();
        let title = slice(message.lines().next().unwrap_or(""), 0, 40);
        self.store(&id, true, |chat| {
            chat["title"] = json!(title);
            chat["workspace"] = json!(root);
            chat["messages"] = json!([]);
        })?;
        Ok(id)
    }

    fn enqueue(self: &Arc<App>, id: &str, job: Job) {
        let mut runs = self.runs.lock().unwrap();
        let idle = !runs.contains_key(id);
        runs.entry(id.into()).or_default().queue.push_back(job);
        if idle {
            let (app, id) = (self.clone(), id.to_string());
            std::thread::spawn(move || app.work(&id));
        }
    }

    pub fn stop(&self, id: &str) {
        if let Some(run) = self.runs.lock().unwrap().get_mut(id) {
            run.queue.clear();
            run.cancel.store(true, Ordering::Relaxed);
            run.approval = None; // wakes a run that waits for an answer
        }
    }

    /// Stop everything and give running replies a moment to save what they have.
    pub fn shut_down(&self) {
        let ids: Vec<String> = self.runs.lock().unwrap().keys().cloned().collect();
        ids.iter().for_each(|id| self.stop(id));
        let start = Instant::now();
        while !self.runs.lock().unwrap().is_empty() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn work(self: &Arc<App>, id: &str) {
        loop {
            let (job, cancel) = {
                let mut runs = self.runs.lock().unwrap();
                let run = runs.get_mut(id).expect("only this thread removes the run");
                let Some(job) = run.queue.pop_front() else {
                    runs.remove(id);
                    break;
                };
                run.cancel = Arc::default();
                (job, run.cancel.clone())
            };
            self.emit(id, json!({"state": "running"}));
            match self.perform(id, job, cancel) {
                Ok(()) => {}
                Err(Fail::Cancelled) => self.emit(id, json!({"stopped": true})),
                Err(Fail::Error(e)) => self.emit(id, json!({"error": e})),
            }
        }
        *self.used.lock().unwrap() = Instant::now();
        self.emit(id, json!({"state": "idle"}));
    }

    fn perform(self: &Arc<App>, id: &str, job: Job, cancel: Arc<AtomicBool>) -> std::result::Result<(), Fail> {
        let mut chat = self.read(id)?;
        let workspace = self.workspace_of(&chat)?;
        let host = RunHost { app: self, id, cancel };
        let Job::Message { text: message, files, think } = job else {
            return Agent { host: &host, root: &self.root, workspace, tools: vec![], skill: None, chat: &mut chat }.compact();
        };
        let messages = chat["messages"].as_array_mut().ok_or("damaged session file".to_string())?;
        let previous = messages.iter().rev().find(|m| m["role"] == "user").and_then(|m| m["skill"].as_str());
        let skill = skills::pick(&self.root.join("skills"), &message, previous);
        let mut entry = json!({"role": "user", "content": message});
        if !files.is_empty() {
            entry["context"] = json!(workspace.attach(&files)?);
            entry["files"] = json!(files);
        }
        if let Some(skill) = &skill {
            entry["skill"] = json!(skill.name);
        }
        self.emit(id, json!({"user": entry}));
        messages.push(entry);
        host.save(&chat);
        let mut tools = file_tools();
        tools.extend(skill.iter().flat_map(|s| s.tools()));
        for tool in self.hub.tools(&|notice| self.emit(id, json!({"notice": notice}))) {
            if !tools.iter().any(|t| t.name == tool.name) {
                tools.push(tool); // built-in tools come first and win
            }
        }
        if host.mode() == Mode::Plan {
            tools.retain(|t| !t.needs_approval);
        }
        Agent { host: &host, root: &self.root, workspace, tools, skill, chat: &mut chat }.run(think)
    }
}

struct RunHost<'a> {
    app: &'a Arc<App>,
    id: &'a str,
    cancel: Arc<AtomicBool>,
}

impl Host for RunHost<'_> {
    fn emit(&self, event: Value) {
        self.app.emit(self.id, event);
    }

    fn approve(&self) -> std::result::Result<bool, Fail> {
        let (sender, answer) = mpsc::channel();
        if let Some(run) = self.app.runs.lock().unwrap().get_mut(self.id) {
            if !self.cancelled() {
                run.approval = Some(sender);
            }
        }
        self.emit(json!({"state": "approval"}));
        let result = answer.recv().map_err(|_| Fail::Cancelled);
        self.emit(json!({"state": "running"}));
        result
    }

    fn save(&self, chat: &Value) {
        let stored = self.app.store(self.id, false, |file| {
            for key in ["messages", "summary", "covered", "context"] {
                if let Some(value) = chat.get(key) {
                    file[key] = value.clone();
                }
            }
        });
        if let Err(e) = stored {
            self.emit(json!({"notice": format!("セッションを保存できません: {e}")}));
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn mode(&self) -> Mode {
        MODES[self.app.mode.load(Ordering::Relaxed) as usize].1
    }

    fn model(&self, f: &mut dyn FnMut(&mut dyn Model) -> Result<()>) -> Result<()> {
        let mut slot = self.app.engine.try_lock().or_else(|_| {
            self.emit(json!({"status": "他のセッションの応答を待っています"}));
            self.app.engine.lock().inspect(|_| self.emit(json!({"status": "考えています"})))
        }).map_err(|_| "engine lock")?;
        if !slot.as_mut().is_some_and(|e| e.alive()) {
            self.emit(json!({"status": "モデルを読み込んでいます"}));
            let model = self.app.model_config();
            *slot = Some(Engine::start(&self.app.root, &model.path, model.n_ctx)?);
            self.emit(json!({"status": "考えています"}));
        }
        let result = f(slot.as_mut().expect("just started"));
        *self.app.used.lock().unwrap() = Instant::now();
        result
    }

    fn mcp(&self, server: &str, tool: &str, args: &Value) -> Result<String> {
        self.app.hub.call(server, tool, args)
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => { out.push(byte); i += 3 }
            (byte, _) => { out.push(byte); i += 1 }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::temp;

    fn app(name: &str) -> (Arc<App>, Arc<Mutex<Vec<Value>>>) {
        let dir = temp(name);
        std::fs::write(dir.join("settings.json"), json!({"workspace": dir.join("ws")}).to_string()).unwrap();
        std::fs::create_dir(dir.join("ws")).unwrap();
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = events.clone();
        (App::new(dir.clone(), dir, Box::new(move |e| log.lock().unwrap().push(e))).unwrap(), events)
    }

    fn call(app: &Arc<App>, command: &str, body: Value) -> Result<Value> {
        app.handle(command, "", body.to_string().as_bytes())
    }

    #[test]
    fn sessions_are_listed_renamed_and_deleted() {
        let (app, _) = app("sessions");
        let id = app.create("最初の依頼\n二行目").unwrap();
        // a running reply saves its messages; a rename meanwhile must survive
        call(&app, "rename", json!({"id": id, "title": "新しい名前"})).unwrap();
        let host = RunHost { app: &app, id: &id, cancel: Arc::default() };
        host.save(&json!({"title": "古い名前", "messages": [{"role": "user", "content": "x"}]}));
        let state = call(&app, "state", json!({})).unwrap();
        assert_eq!(state["chats"][0]["title"], "新しい名前");
        assert_eq!(app.read(&id).unwrap()["messages"][0]["content"], "x");
        call(&app, "delete", json!({"id": id})).unwrap();
        host.save(&json!({"messages": []})); // must not bring the file back
        assert!(call(&app, "state", json!({})).unwrap()["chats"].as_array().unwrap().is_empty());
        for bad in ["../settings", "", "zz"] {
            assert!(call(&app, "chat", json!({"id": bad})).is_err());
        }
    }

    #[test]
    fn a_waiting_approval_is_answered_or_stopped() {
        let (app, _) = app("approval");
        app.runs.lock().unwrap().insert("c".into(), Run::default());
        for (answer, expected) in [(Some(true), Ok(true)), (Some(false), Ok(false)), (None, Err(Fail::Cancelled))] {
            let cancel = app.runs.lock().unwrap()["c"].cancel.clone();
            std::thread::scope(|s| {
                let waiting = s.spawn(|| RunHost { app: &app, id: "c", cancel }.approve());
                while app.state_of("c") != "approval" {
                    std::thread::yield_now();
                }
                match answer {
                    Some(ok) => drop(call(&app, "approve", json!({"id": "c", "ok": ok})).unwrap()),
                    None => app.stop("c"),
                }
                assert_eq!(waiting.join().unwrap(), expected);
            });
        }
    }

    #[test]
    fn a_failed_start_is_reported_and_frees_the_session() {
        let (app, events) = app("failure");
        let id = call(&app, "send", json!({"text": "hi", "files": ["missing.txt"]})).unwrap();
        while app.state_of(id.as_str().unwrap()) != "idle" {
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(50));
        let events = events.lock().unwrap();
        assert!(events.iter().any(|e| e["error"].as_str().is_some_and(|e| e.contains("not found"))));
        assert_eq!(events.last().unwrap()["state"], "idle");
    }

    #[test]
    fn uploads_land_in_the_workspace() {
        let (app, _) = app("upload");
        assert_eq!(app.handle("upload", "/%E3%83%A1%E3%83%A2.txt", b"x").unwrap(), "資料/メモ.txt");
        assert_eq!(call(&app, "files", json!({})).unwrap(), json!(["資料/メモ.txt"]));
        assert!(call(&app, "read", json!({"path": "../settings.json"})).is_err());
    }
}
