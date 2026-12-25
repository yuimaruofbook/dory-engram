//! Skills: at most one per message, the first in skills.json whose condition matches.

use crate::engine::CREATE_NO_WINDOW;
use crate::tools::{Source, Tool, Workspace, slice, text};
use regex::{Regex, RegexBuilder};
use serde_json::{Value, json};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::LazyLock;

/// Characters loaded up front, about a fifth of the context; read_skill gives the rest.
const BODY: usize = 12_000;
const DESIGN: &str = "ui-ux-pro-max";
const DOMAINS: [&str; 10] = ["design-system", "ux", "style", "color", "typography", "landing", "product", "chart", "icons", "gsap"];

pub struct Skill {
    pub name: String,
    files: Workspace,
}

/// skills.json: {"name", "when", "enabled" (default true)} in order of priority.
pub fn entries(folder: &Path) -> Vec<Value> {
    let parsed: Value = std::fs::read_to_string(folder.join("skills.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    parsed.as_array().cloned().unwrap_or_default()
}

/// One skill per line, so that changes read well in Git.
pub fn save(folder: &Path, entries: &[Value]) -> Result<(), String> {
    let lines: Vec<String> = entries
        .iter()
        .map(|e| {
            let mut kept = json!({"name": e["name"], "when": e["when"]});
            if e["enabled"] == false {
                kept["enabled"] = json!(false);
            }
            format!("  {kept}")
        })
        .collect();
    crate::settings::write(&folder.join("skills.json"), &format!("[\n{}\n]\n", lines.join(",\n")))
}

/// The list for the settings page, with each skill's own description.
pub fn describe(folder: &Path) -> Vec<Value> {
    static DESCRIPTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)\A---\r?\n(?s:.*?)^description:\s*(?:[>|]-?\s*)?(.+)$").unwrap());
    let mut all = entries(folder);
    for skill in &mut all {
        let source = std::fs::read_to_string(folder.join(text(skill, "name")).join("SKILL.md")).ok();
        let found = source.as_deref().and_then(|s| DESCRIPTION.captures(s)).map(|c| c[1].trim().trim_matches(['"', '\'']).to_string());
        skill["enabled"] = json!(skill["enabled"] != false);
        skill["installed"] = json!(source.is_some());
        skill["description"] = json!(found.unwrap_or_default());
    }
    all
}

pub fn condition(when: &str) -> Result<Regex, regex::Error> {
    // \b must be ASCII-only, or it finds no boundary between "Python" and Japanese text.
    RegexBuilder::new(&when.replace(r"\b", r"(?-u:\b)")).case_insensitive(true).build()
}

/// Skills in use: switched on, with a condition, and installed.
fn listing(folder: &Path) -> Vec<(String, String)> {
    let usable = |e: Value| {
        let (name, when) = (text(&e, "name").to_string(), text(&e, "when").to_string());
        (e["enabled"] != false && !when.trim().is_empty() && folder.join(&name).join("SKILL.md").is_file()).then_some((name, when))
    };
    entries(folder).into_iter().filter_map(usable).collect()
}

pub fn names(folder: &Path) -> Vec<String> {
    listing(folder).into_iter().map(|e| e.0).collect()
}

/// The highest-priority skill for this message. `/name` forces one; "continue" keeps the previous one.
pub fn pick(folder: &Path, message: &str, previous: Option<&str>) -> Option<Skill> {
    static CONTINUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(続け|つづけ|再開|continue|go on)").unwrap());
    let forced = message.strip_prefix('/').and_then(|m| m.split_whitespace().next());
    let keep = CONTINUE.is_match(message);
    let all = listing(folder);
    let name = if let Some(entry) = all.iter().find(|e| Some(e.0.as_str()) == forced) {
        &entry.0
    } else {
        let matches = |when: &str| condition(when).is_ok_and(|r| r.is_match(message));
        &all.iter().find(|(name, when)| if keep { Some(name.as_str()) == previous } else { matches(when) })?.0
    };
    Some(Skill { name: name.clone(), files: Workspace::open(&folder.join(name)).ok()? })
}

impl Skill {
    pub fn prompt(&self) -> String {
        static FRONT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\A---\n.*?\n---\n").unwrap());
        let raw = std::fs::read_to_string(self.files.root.join("SKILL.md")).unwrap_or_default().replace("\r\n", "\n");
        let body = FRONT.replace(&raw, "").trim().to_string();
        let more = if body.chars().count() > BODY { "\n[cut here; the rest is in read_skill path=SKILL.md]" } else { "" };
        let search = if self.name == DESIGN { " Use the design_search tool wherever it says scripts/search.py." } else { "" };
        format!(
            "# Active skill: {}\n\nApply this guidance to the current request where it fits. The user's request and the rules above \
             come first. You have no terminal: skip steps that run commands, and never claim to have run one.{search}\n\n{}{more}",
            self.name, slice(&body, 0, BODY)
        )
    }

    pub fn tools(&self) -> Vec<Tool> {
        let tool = |name: &str, description: String, schema: Value| Tool { name: name.into(), description, schema, needs_approval: false, source: Source::Skill };
        let mut tools = vec![tool(
            "read_skill",
            format!("Read a file of the active skill {}, such as SKILL.md or a file it mentions.", self.name),
            json!({"type": "object", "properties": {"path": {"type": "string"}, "offset": {"type": "integer"}}, "required": ["path"]}),
        )];
        if self.name == DESIGN {
            tools.push(tool(
                "design_search",
                "Search the UI/UX design database. Use domain design-system first for a new page or app.".into(),
                json!({"type": "object", "properties": {
                    "query": {"type": "string", "description": "English keywords. For design-system give only the kind of business or product, such as: cafe. Leave out words like landing page, site, short"},
                    "domain": {"type": "string", "enum": DOMAINS},
                    "stack": {"type": "string", "description": "Optional: react, nextjs, vue, svelte, flutter, html-tailwind, ... for implementation advice"},
                }, "required": ["query", "domain"]}),
            ));
        }
        tools
    }

    pub fn run(&self, name: &str, args: &Value) -> Result<String, String> {
        match name {
            "read_skill" => self.files.read_page(text(args, "path"), args["offset"].as_u64().unwrap_or(0) as usize),
            "design_search" => self.design_search(args),
            _ => Err(format!("unknown tool {name}")),
        }
    }

    /// The skill's own search script; it needs Python, which starts only for this call.
    fn design_search(&self, a: &Value) -> Result<String, String> {
        // The search scores plain keywords: these match unrelated products and pull the palette away from the business.
        static GENERIC: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\b(landing|home|web|page|site|website|homepage|app|design|short|simple|small)\b\s*").unwrap());
        let (domain, mut query) = (text(a, "domain"), text(a, "query").to_string());
        let mut command = Command::new("python");
        command.arg("-B").arg(self.files.root.join(r"scripts\search.py"));
        if let Some(stack) = a["stack"].as_str().filter(|s| !s.is_empty()) {
            command.arg(format!("--stack={stack}"));
        } else if domain == "design-system" {
            let short = GENERIC.replace_all(&query, "").trim().to_string();
            query = if short.is_empty() { query } else { short };
            command.args(["--design-system", "--format=markdown"]);
        } else {
            command.arg(format!("--domain={domain}"));
        }
        let done = command
            .arg("--").arg(query)
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|_| "design_search needs Python, which is not installed")?;
        if !done.status.success() {
            let error = String::from_utf8_lossy(&done.stderr);
            return Err(error.lines().last().unwrap_or("search failed").into());
        }
        Ok(String::from_utf8_lossy(&done.stdout).replace("\r\n", "\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_skill_by_priority() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(r"..\skills");
        let picked = |m: &str| pick(&folder, m, Some("seo")).map(|s| s.name);
        for (message, name) in [
            ("コーヒー店のランディングページを作って", "ui-ux-pro-max"),
            ("Pythonの画面デザインを改善して", "ui-ux-pro-max"), // several match: only the first in the list
            ("calc.pyのテストを書いて", "python-testing"),
            ("calc.pyを直して", "python-patterns"),
            ("ログイン機能のコードの脆弱性を確認して", "security-review"),
            ("C++でソートを書いて", "cpp-coding-standards"),
            ("ブログ記事を書いて", "article-writing"),
            ("続けて", "seo"),
            ("/rust-patterns 所有権を説明して", "rust-patterns"),
        ] {
            assert_eq!(picked(message).as_deref(), Some(name), "{message}");
        }
        for message in ["こんにちは", "買い物リストにパンを追加して", "build a guitar tuner"] {
            assert_eq!(picked(message), None, "{message}");
        }
        let all: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("skills.json")).unwrap()).unwrap();
        assert_eq!(names(&folder).len(), all.as_array().unwrap().len(), "a listed skill is not installed");
        let design = pick(&folder, "UIを作って", None).unwrap();
        assert!(design.prompt().contains("# Active skill: ui-ux-pro-max"));
        let found = design.run("design_search", &json!({"query": "cafe landing page short", "domain": "design-system"})).unwrap();
        assert!(found.contains("Design System: CAFE\n"), "{found}");
    }
}
