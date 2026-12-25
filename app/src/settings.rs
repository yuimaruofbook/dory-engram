//! The settings page: model options, skills, MCP servers and the text files behind them.

use crate::app::{App, open_folder};
use crate::memory::parse_facts;
use crate::skills;
use crate::tools::{recycle, text};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

const MAX_SKILL: u64 = 50_000_000;

#[derive(Debug, PartialEq)]
pub struct ModelConfig {
    pub path: PathBuf,
    pub n_ctx: usize,
}

/// The chosen model, else DORY2_MODEL, else the first .gguf in models/.
pub fn model_config(settings: &Value, root: &Path) -> ModelConfig {
    let bundled = || {
        let mut found: Vec<PathBuf> = std::fs::read_dir(root.join("models")).into_iter().flatten().flatten().map(|e| e.path()).collect();
        found.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")));
        found.sort();
        found.into_iter().next().unwrap_or_default()
    };
    let chosen = settings["model"].as_str().filter(|m| !m.is_empty()).map(PathBuf::from);
    ModelConfig {
        path: chosen.or_else(|| std::env::var_os("DORY2_MODEL").map(PathBuf::from)).unwrap_or_else(bundled),
        n_ctx: settings["n_ctx"].as_u64().unwrap_or(16384) as usize,
    }
}

/// Text files the page may edit. Nothing else in the folder can be named.
fn document(root: &Path, name: &str) -> Result<PathBuf> {
    match name {
        "agent" => Ok(root.join("AGENT.md")),
        "facts" => Ok(root.join(r"facts\demo.txt")),
        "mcp" => Ok(root.join("mcp.json")),
        _ => Err(format!("unknown document {name}")),
    }
}

fn check_document(name: &str, content: &str) -> Result<()> {
    match name {
        "facts" => parse_facts(content).map(drop),
        "mcp" => {
            let parsed: Value = serde_json::from_str(content).map_err(|e| format!("JSONの書式が正しくありません: {e}"))?;
            let servers = parsed["mcpServers"].as_object().ok_or("\"mcpServers\" がありません")?;
            match servers.iter().find(|(_, s)| !s["command"].is_string()) {
                Some((name, _)) => Err(format!("{name} に \"command\" がありません")),
                None => Ok(()),
            }
        }
        _ if content.trim().is_empty() => Err("空にはできません".into()),
        _ => Ok(()),
    }
}

/// Write beside the file first, so a failure never leaves half a file.
pub fn write(path: &Path, content: &str) -> Result<()> {
    let part = path.with_extension("part");
    std::fs::write(&part, content).and_then(|_| std::fs::rename(&part, path)).map_err(|e| e.to_string())
}

fn size(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|e| if e.file_type().is_ok_and(|t| t.is_dir()) { size(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) }).sum()
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (kind, target) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn add_skill(folder: &Path, source: &Path) -> Result<String> {
    if !source.join("SKILL.md").is_file() {
        return Err("SKILL.md を含むフォルダを選んでください".into());
    }
    if size(source) > MAX_SKILL {
        return Err("スキルが大きすぎます（上限50MB）".into());
    }
    let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let target = folder.join(&name);
    if target.exists() {
        return Err(format!("{name} はすでにあります"));
    }
    if let Err(e) = copy(source, &target) {
        let _ = std::fs::remove_dir_all(&target);
        return Err(e.to_string());
    }
    let mut all = skills::entries(folder);
    // Off until the user has written when to use it: an empty condition would match everything.
    all.push(json!({"name": name, "when": "", "enabled": false}));
    skills::save(folder, &all)?;
    Ok(name)
}

pub fn handle(app: &App, command: &str, r: &Value) -> Result<Value> {
    let folder = app.root.join("skills");
    match command {
        "settings" => {
            let model = app.model_config();
            Ok(json!({
                "model": model.path, "model_found": model.path.is_file(), "engine_found": app.root.join(r"bin\dory_engine.dll").is_file(),
                "n_ctx": model.n_ctx, "idle_minutes": app.idle_minutes(), "version": env!("CARGO_PKG_VERSION"), "root": app.root,
            }))
        }
        "save_settings" => {
            let mut change = json!({});
            if let Some(n) = r["n_ctx"].as_u64() {
                if ![8192, 16384, 32768].contains(&n) {
                    return Err("文脈の長さが正しくありません".into());
                }
                change["n_ctx"] = json!(n);
            }
            if let Some(n) = r["idle_minutes"].as_u64() {
                change["idle_minutes"] = json!(n.min(1440));
            }
            if r["pick_model"] == true {
                let Some(file) = rfd::FileDialog::new().set_title("モデルを選択").add_filter("GGUF", &["gguf"]).pick_file() else {
                    return Ok(Value::Null);
                };
                change["model"] = json!(file);
            }
            if change.get("model").is_some() || change.get("n_ctx").is_some() {
                app.restart_engine()?;
            }
            app.update_settings(change)?;
            Ok(Value::Null)
        }
        "document" => Ok(json!(std::fs::read_to_string(document(&app.root, text(r, "name"))?).unwrap_or_default())),
        "save_document" => {
            let (name, content) = (text(r, "name"), text(r, "content"));
            check_document(name, content)?;
            match name {
                "facts" => app.restart_engine()?, // the engine learns the facts when it starts
                "mcp" => app.restart_servers()?,
                _ => {}
            }
            write(&document(&app.root, name)?, content)?;
            Ok(Value::Null)
        }
        "skills" => Ok(json!(skills::describe(&folder))),
        "save_skills" => {
            let list = r["skills"].as_array().ok_or("bad list")?;
            let known: Vec<Value> = skills::entries(&folder);
            let same = |a: &[Value], b: &[Value]| a.len() == b.len() && a.iter().all(|x| b.iter().any(|y| x["name"] == y["name"]));
            if !same(list, &known) || !same(&known, list) {
                return Err("一覧が古くなっています。開き直してください".into());
            }
            for skill in list {
                skills::condition(text(skill, "when")).map_err(|e| format!("{}: 条件の正規表現が正しくありません: {e}", text(skill, "name")))?;
                if skill["enabled"] != false && text(skill, "when").trim().is_empty() {
                    return Err(format!("{}: 使用条件を入力してください", text(skill, "name")));
                }
            }
            skills::save(&folder, list)?;
            Ok(Value::Null)
        }
        "test_skill" => Ok(json!(skills::pick(&folder, text(r, "text"), None).map(|s| s.name))),
        "add_skill" => match rfd::FileDialog::new().set_title("SKILL.md を含むフォルダを選択").pick_folder() {
            Some(source) => add_skill(&folder, &source).map(|n| json!(n)),
            None => Ok(Value::Null),
        },
        "remove_skill" => {
            let mut all = skills::entries(&folder);
            let at = all.iter().position(|s| s["name"] == r["name"]).ok_or("not installed")?;
            recycle(&folder.join(text(&all[at], "name")))?;
            all.remove(at);
            skills::save(&folder, &all)?;
            Ok(Value::Null)
        }
        "open_skill" => {
            let known = skills::entries(&folder).iter().any(|s| s["name"] == r["name"]);
            open_folder(&if known { folder.join(text(r, "name")) } else { folder })
        }
        "servers" => Ok(json!(app.hub.describe())),
        _ => Err(format!("unknown command {command}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::temp;

    #[test]
    fn documents_are_checked_before_saving() {
        assert!(document(Path::new("x"), "../main").is_err());
        assert!(check_document("facts", "no separator").is_err() && check_document("facts", "q ||| a").is_ok());
        for bad in ["{", "{}", r#"{"mcpServers": {"a": {}}}"#] {
            assert!(check_document("mcp", bad).is_err(), "{bad}");
        }
        assert!(check_document("mcp", r#"{"mcpServers": {"a": {"command": "x"}}}"#).is_ok());
        assert!(check_document("agent", " \n").is_err());
    }

    #[test]
    fn a_new_skill_stays_off_until_it_has_a_condition() {
        let dir = temp("skills");
        let (folder, source) = (dir.join("skills"), dir.join("from/my-skill"));
        std::fs::create_dir_all(source.join("references")).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        assert!(add_skill(&folder, &source).is_err()); // no SKILL.md
        std::fs::write(source.join("SKILL.md"), "---\nname: my-skill\ndescription: \"Does things\"\n---\nbody").unwrap();
        std::fs::write(source.join("references/a.md"), "x").unwrap();
        assert_eq!(add_skill(&folder, &source).unwrap(), "my-skill");
        assert!(add_skill(&folder, &source).is_err()); // already there
        assert!(folder.join("my-skill/references/a.md").is_file());
        assert!(skills::pick(&folder, "anything", None).is_none());
        let listed = skills::describe(&folder);
        assert!(listed[0]["description"] == "Does things" && listed[0]["enabled"] == false);
        skills::save(&folder, &[json!({"name": "my-skill", "when": "thing", "enabled": true})]).unwrap();
        assert!(skills::pick(&folder, "anything", None).is_some());
    }

    #[test]
    fn the_model_is_found_in_order() {
        let root = temp("models");
        std::fs::create_dir(root.join("models")).unwrap();
        std::fs::write(root.join("models/b.gguf"), "").unwrap();
        std::fs::write(root.join("models/a.txt"), "").unwrap();
        assert_eq!(model_config(&json!({"model": "C:/x.gguf", "n_ctx": 8192}), &root), ModelConfig { path: "C:/x.gguf".into(), n_ctx: 8192 });
        if std::env::var_os("DORY2_MODEL").is_none() {
            assert_eq!(model_config(&json!({}), &root).path, root.join("models/b.gguf"));
        }
    }
}
