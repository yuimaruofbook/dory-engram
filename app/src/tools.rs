//! File, folder and document tools, confined to one workspace folder.

use regex::Regex;
use serde_json::{Value, json};
use similar::TextDiff;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// Characters per read, about a quarter of the model's context at worst.
pub const PAGE: usize = 4000;
pub const MAX_FILE: u64 = 50_000_000;
const SKIP_DIRS: [&str; 5] = [".git", "node_modules", ".venv", "__pycache__", "target"];

#[derive(Clone, PartialEq)]
pub enum Source {
    File,
    Skill,
    Mcp(String),
}

#[derive(Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
    pub needs_approval: bool,
    pub source: Source,
}

pub struct Change {
    pub path: String,
    pub diff: String,
    pub added: usize,
    pub removed: usize,
}

type Result<T> = std::result::Result<T, String>;

pub fn text<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or("")
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

/// `count` characters of `s` from character `start`.
pub fn slice(s: &str, start: usize, count: usize) -> String {
    s.chars().skip(start).take(count).collect()
}

#[cfg(not(test))]
pub fn recycle(path: &Path) -> Result<()> {
    use windows_sys::Win32::UI::Shell::*;
    let from: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0, 0]).collect();
    // SAFETY: a zeroed SHFILEOPSTRUCTW is valid; `from` is double-NUL-terminated and outlives the call.
    let (code, aborted) = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        // WANTNUKEWARNING: Windows asks when the bin cannot take the file
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as _;
        (SHFileOperationW(&mut op), op.fAnyOperationsAborted != 0)
    };
    if code != 0 || aborted || path.exists() {
        return Err(format!("could not move to the Recycle Bin (code {code})"));
    }
    Ok(())
}

#[cfg(test)]
pub fn recycle(path: &Path) -> Result<()> {
    if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }.map_err(io)
}

fn decode(data: &[u8]) -> Result<(String, &'static str)> {
    if !data[..data.len().min(8192)].contains(&0) {
        if let Ok(s) = std::str::from_utf8(data) {
            return Ok(match s.strip_prefix('\u{feff}') {
                Some(rest) => (rest.into(), "utf-8-bom"),
                None => (s.into(), "utf-8"),
            });
        }
        if let Some(s) = encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(data) {
            return Ok((s.into_owned(), "shift_jis"));
        }
    }
    Err("not a text, PDF or Word (.docx) file".into())
}

fn encode(text: &str, encoding: &str) -> Result<Vec<u8>> {
    match encoding {
        "utf-8-bom" => Ok(format!("\u{feff}{text}").into_bytes()),
        "shift_jis" => match encoding_rs::SHIFT_JIS.encode(text) {
            (data, _, false) => Ok(data.into_owned()),
            _ => Err("the file is Shift_JIS and cannot hold some of these characters".into()),
        },
        _ => Ok(text.as_bytes().to_vec()),
    }
}

fn docx(path: &Path) -> Result<String> {
    static TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<w:t(?:\s[^>]*)?>(.*?)</w:t>").unwrap());
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).map_err(io)?).map_err(|e| e.to_string())?;
    let mut xml = String::new();
    let part = archive.by_name("word/document.xml").map_err(|e| e.to_string())?;
    if part.take(MAX_FILE).read_to_string(&mut xml).map_err(io)? as u64 == MAX_FILE {
        return Err("document is too large".into());
    }
    let lines = xml.split("</w:p>").map(|p| TEXT.captures_iter(p).map(|c| c[1].to_string()).collect::<String>());
    let joined = lines.collect::<Vec<_>>().join("\n");
    let plain = joined.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    Ok(plain.trim_end().into())
}

fn extract(path: &Path) -> Result<String> {
    if path.metadata().map_err(io)?.len() > MAX_FILE {
        return Err("file is larger than 50 MB".into());
    }
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str() {
        "pdf" => {
            // The PDF library panics on some damaged files.
            let pages = std::panic::catch_unwind(|| pdf_extract::extract_text_by_pages(path))
                .map_err(|_| "cannot read this PDF".to_string())?
                .map_err(|e| format!("cannot read this PDF: {e}"))?;
            if pages.iter().all(|p| p.trim().is_empty()) {
                return Err("this PDF has no text layer (scanned images); OCR is not supported".into());
            }
            Ok(pages.iter().enumerate().map(|(i, p)| format!("[page {}]\n{}", i + 1, p.trim())).collect::<Vec<_>>().join("\n\n"))
        }
        "docx" => docx(path).map_err(|e| format!("cannot read this document: {e}")),
        _ => Ok(decode(&std::fs::read(path).map_err(io)?)?.0.replace("\r\n", "\n")),
    }
}

/// Paging through one long document must not parse it again for every page.
pub fn read_document(path: &Path) -> Result<String> {
    static LAST: Mutex<Option<(PathBuf, SystemTime, String)>> = Mutex::new(None);
    let modified = path.metadata().and_then(|m| m.modified()).map_err(io)?;
    if let Some((p, m, text)) = &*LAST.lock().unwrap() {
        if p == path && *m == modified {
            return Ok(text.clone());
        }
    }
    let text = extract(path)?;
    *LAST.lock().unwrap() = Some((path.into(), modified, text.clone()));
    Ok(text)
}

/// Hand syntax errors straight back to the model. Python files are checked when Python is installed.
fn syntax_note(path: &Path, text: &str) -> String {
    let error = match path.extension().and_then(|e| e.to_str()) {
        Some("json") => serde_json::from_str::<Value>(text).err().map(|e| e.to_string()),
        Some("py") => python_error(path),
        _ => None,
    };
    error.map_or(String::new(), |e| format!("\nWARNING: the saved file has a syntax error, fix it: {e}"))
}

fn python_error(path: &Path) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let done = std::process::Command::new("python")
        .args(["-I", "-c", "import ast, sys; ast.parse(open(sys.argv[1], 'rb').read())"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .creation_flags(crate::engine::CREATE_NO_WINDOW)
        .output()
        .ok()?;
    String::from_utf8_lossy(&done.stderr).lines().last().filter(|l| l.contains("Error")).map(String::from)
}

fn unprefixed(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    match (s.strip_prefix(r"\\?\UNC\"), s.strip_prefix(r"\\?\")) {
        (Some(rest), _) => PathBuf::from(format!(r"\\{rest}")),
        (_, Some(rest)) => PathBuf::from(rest),
        _ => path,
    }
}

/// `path` relative to `root`, ignoring case as Windows does.
fn relative(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    for r in root.components() {
        if parts.next()?.as_os_str().to_string_lossy().to_lowercase() != r.as_os_str().to_string_lossy().to_lowercase() {
            return None;
        }
    }
    Some(parts.as_path().into())
}

#[derive(Clone)]
pub struct Workspace {
    pub root: PathBuf,
}

impl Workspace {
    pub fn open(root: &Path) -> Result<Workspace> {
        std::fs::create_dir_all(root).map_err(io)?;
        Ok(Workspace { root: unprefixed(root.canonicalize().map_err(io)?) })
    }

    pub fn locate(&self, path: &str) -> Result<PathBuf> {
        // Windows device names: a write to NUL "succeeds" and is lost.
        static DEVICE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(con|prn|aux|nul|conin\$|conout\$|(com|lpt)[0-9¹²³])\s*(\..*)?$").unwrap());
        let outside = || format!("outside the workspace: {path}. Use a path relative to the workspace, such as notes/a.md");
        if path.contains(['\0', '\n']) {
            return Err(outside());
        }
        // Compare the text first: touching \\host\share would already contact that host.
        let full = std::path::absolute(self.root.join(path.trim())).map_err(io)?;
        let inside = relative(&full, &self.root).ok_or_else(outside)?;
        for part in inside.components() {
            let Component::Normal(name) = part else { return Err(outside()) };
            let name = name.to_string_lossy();
            if name.contains(':') || DEVICE.is_match(&name) {
                return Err(format!("not a usable file name: {path}"));
            }
        }
        // Then follow links in the part that exists.
        let full = self.root.join(inside);
        let existing = full.ancestors().find(|p| p.symlink_metadata().is_ok()).ok_or_else(outside)?;
        let real = unprefixed(existing.canonicalize().map_err(io)?);
        relative(&real, &self.root).ok_or_else(outside)?;
        let rest = full.strip_prefix(existing).unwrap_or(Path::new(""));
        Ok(if rest.as_os_str().is_empty() { real } else { real.join(rest) })
    }

    fn existing(&self, path: &str) -> Result<PathBuf> {
        let full = self.locate(path)?;
        if full.exists() { Ok(full) } else { Err(format!("not found: {path}")) }
    }

    fn below_root(&self, path: PathBuf) -> Result<PathBuf> {
        if path == self.root { Err("this needs a path inside the workspace, not the workspace itself".into()) } else { Ok(path) }
    }

    pub fn rel(&self, path: &Path) -> String {
        relative(path, &self.root).unwrap_or_default().to_string_lossy().replace('\\', "/")
    }

    /// Write next to the target first; the old version goes to the Recycle Bin.
    fn save(&self, path: &Path, data: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let part = path.with_file_name(format!("{}.dory-part", path.file_name().unwrap_or_default().to_string_lossy()));
        std::fs::write(&part, data).map_err(io)?;
        let done = if path.exists() { recycle(path) } else { Ok(()) }.and_then(|_| std::fs::rename(&part, path).map_err(io));
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done
    }

    /// Folders first, then files: (name, is folder, size).
    pub fn entries(&self, path: &str) -> Result<Vec<(String, bool, u64)>> {
        let folder = self.existing(path)?;
        if !folder.is_dir() {
            return Err("that is a file; use read_file".into());
        }
        let mut items: Vec<_> = std::fs::read_dir(folder).map_err(io)?.flatten()
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir(), e.metadata().map_or(0, |m| m.len())))
            .collect();
        items.sort_by_key(|(name, dir, _)| (!dir, name.to_lowercase()));
        Ok(items)
    }

    /// Every file path, for @ mentions and search. Skips dependency folders and links.
    pub fn walk(&self, from: &Path, limit: usize) -> Vec<PathBuf> {
        let (mut found, mut folders) = (Vec::new(), vec![from.to_path_buf()]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let Ok(kind) = entry.file_type() else { continue };
                if kind.is_file() {
                    found.push(entry.path());
                    if found.len() >= limit {
                        return found;
                    }
                } else if kind.is_dir() && !SKIP_DIRS.contains(&entry.file_name().to_string_lossy().as_ref()) {
                    folders.push(entry.path());
                }
            }
        }
        found
    }

    pub fn read_page(&self, path: &str, offset: usize) -> Result<String> {
        let full = self.existing(path)?;
        if full.is_dir() {
            return Err("that is a folder; use list_directory".into());
        }
        let text = read_document(&full)?;
        let (page, total, end) = (slice(&text, offset, PAGE), text.chars().count(), offset + PAGE);
        let more = if end < total { format!("\n[characters {offset}-{end} of {total}; continue with offset={end}]") } else { String::new() };
        Ok(if page.is_empty() { "(empty)".into() } else { page } + &more)
    }

    fn search(&self, a: &Value) -> Result<String> {
        let query = text(a, "query").to_lowercase();
        if query.is_empty() {
            return Err("query is empty".into());
        }
        let mut hits = Vec::new();
        for path in self.walk(&self.existing(a["path"].as_str().unwrap_or("."))?, 20_000) {
            let rel = self.rel(&path);
            if rel.rsplit('/').next().unwrap_or("").to_lowercase().contains(&query) {
                hits.push(rel.clone());
            }
            let document = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf") || e.eq_ignore_ascii_case("docx"));
            if !document && path.metadata().map_or(0, |m| m.len()) > 5_000_000 {
                continue;
            }
            let Ok(content) = extract(&path) else { continue };
            let mut offset = 0;
            for line in content.split('\n') {
                if line.to_lowercase().contains(&query) {
                    hits.push(format!("{rel} (offset {offset}): {}", slice(line.trim(), 0, 160)));
                }
                offset += line.chars().count() + 1;
                if hits.len() >= 40 {
                    return Ok(hits.join("\n") + "\n... more matches; narrow the query");
                }
            }
        }
        Ok(if hits.is_empty() { "no matches".into() } else { hits.join("\n") })
    }

    /// The file's text before and after an edit, with its encoding and line ending.
    fn edited(&self, a: &Value) -> Result<(PathBuf, String, String, &'static str, bool)> {
        let path = self.existing(text(a, "path"))?;
        let (before, encoding) = decode(&std::fs::read(&path).map_err(io)?)?;
        let crlf = before.contains("\r\n");
        let before = before.replace("\r\n", "\n");
        let old = text(a, "old_text");
        let count = if old.is_empty() { 0 } else { before.matches(old).count() };
        if count != 1 {
            return Err(format!("old_text must match exactly once, it matches {count} times. Read the file and copy the text exactly"));
        }
        let after = before.replacen(old, text(a, "new_text"), 1);
        Ok((path, before, after, encoding, crlf))
    }

    /// What a write or edit would change, for the approval card and the changes pane.
    pub fn preview(&self, name: &str, a: &Value) -> Option<Change> {
        let (path, before, after) = match name {
            "write_file" => {
                let path = self.locate(text(a, "path")).ok()?;
                let before = std::fs::read(&path).ok().and_then(|d| decode(&d).ok()).map_or(String::new(), |d| d.0.replace("\r\n", "\n"));
                (path, before, text(a, "content").to_string())
            }
            "edit_file" => self.edited(a).map(|e| (e.0, e.1, e.2)).ok()?,
            _ => return None,
        };
        if before.len() + after.len() > 1_000_000 {
            return None;
        }
        let diff = TextDiff::from_lines(&before, &after);
        let count = |tag| diff.iter_all_changes().filter(|c| c.tag() == tag).count();
        Some(Change {
            path: self.rel(&path),
            added: count(similar::ChangeTag::Insert),
            removed: count(similar::ChangeTag::Delete),
            diff: slice(&diff.unified_diff().context_radius(3).to_string(), 0, 60_000),
        })
    }

    pub fn run(&self, name: &str, a: &Value) -> Result<String> {
        let path = text(a, "path");
        match name {
            "list_directory" => {
                let items = self.entries(path)?;
                let mut lines: Vec<String> =
                    items.iter().take(200).map(|(n, dir, size)| if *dir { format!("{n}/") } else { format!("{n} ({size} bytes)") }).collect();
                if items.len() > 200 {
                    lines.push(format!("... {} more", items.len() - 200));
                }
                Ok(if lines.is_empty() { "(empty folder)".into() } else { lines.join("\n") })
            }
            "read_file" => self.read_page(path, a["offset"].as_u64().unwrap_or(0) as usize),
            "search_files" => self.search(a),
            "write_file" => {
                let full = self.below_root(self.locate(path)?)?;
                if full.is_dir() {
                    return Err("that is a folder".into());
                }
                let content = text(a, "content");
                self.save(&full, content.as_bytes())?;
                Ok(format!("saved {} ({} characters){}", self.rel(&full), content.chars().count(), syntax_note(&full, content)))
            }
            "edit_file" => {
                let (full, _, after, encoding, crlf) = self.edited(a)?;
                self.save(&full, &encode(&if crlf { after.replace('\n', "\r\n") } else { after.clone() }, encoding)?)?;
                Ok(format!("edited {}{}", self.rel(&full), syntax_note(&full, &after)))
            }
            "create_directory" => {
                let full = self.locate(path)?;
                std::fs::create_dir_all(&full).map_err(io)?;
                Ok(format!("created {}/", self.rel(&full)))
            }
            "move" => {
                let from = self.below_root(self.existing(path)?)?;
                let mut to = self.locate(text(a, "destination"))?;
                if to.is_dir() {
                    to = to.join(from.file_name().unwrap_or_default());
                }
                if to.exists() {
                    return Err(format!("already exists: {}", self.rel(&to)));
                }
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent).map_err(io)?;
                }
                std::fs::rename(&from, &to).map_err(io)?;
                Ok(format!("moved to {}", self.rel(&to)))
            }
            "delete" => {
                let full = self.below_root(self.existing(path)?)?;
                recycle(&full)?;
                Ok(format!("moved {} to the Recycle Bin", self.rel(&full)))
            }
            _ => Err(format!("unknown tool {name}")),
        }
    }

    /// Store an uploaded document without replacing an existing one.
    pub fn add_document(&self, name: &str, data: &[u8]) -> Result<String> {
        let name: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
        let name = Path::new(name.trim_matches([' ', '.']));
        let (stem, ext) = (name.file_stem().unwrap_or("document".as_ref()).to_string_lossy(), name.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy())));
        let path = (1..1000)
            .map(|n| self.locate(&if n == 1 { format!("資料/{stem}{ext}") } else { format!("資料/{stem} ({n}){ext}") }))
            .find(|p| p.as_ref().map_or(true, |p| !p.exists()))
            .ok_or("too many files with this name")??;
        std::fs::create_dir_all(path.parent().unwrap_or(&self.root)).map_err(io)?;
        std::fs::write(&path, data).map_err(io)?;
        if let Err(e) = read_document(&path) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(self.rel(&path))
    }

    /// Text added to a message for its documents: the start of each while it fits, then a pointer to read_file.
    pub fn attach(&self, names: &[String]) -> Result<String> {
        let (mut out, mut room, mut seen) = (String::new(), PAGE, HashSet::new());
        for name in names.iter().filter(|n| seen.insert(n.as_str())) {
            let mut text = self.read_page(name, 0)?;
            let size = text.chars().count();
            if size > room {
                text = if room == 0 { "(open it with read_file)".into() } else {
                    slice(&text, 0, room) + &format!("\n[cut here; read the rest with read_file path={name} offset={room}]")
                };
            }
            room = room.saturating_sub(size);
            out += &format!("\n\n[Attached document: {name}]\n{text}");
        }
        Ok(out)
    }
}

pub fn file_tools() -> Vec<Tool> {
    let path = json!({"type": "string", "description": "Path relative to the workspace"});
    let s = json!({"type": "string"});
    let tool = |name: &str, description: &str, needs_approval, required: Value, props: Value| Tool {
        name: name.into(),
        description: description.into(),
        schema: json!({"type": "object", "properties": props, "required": required}),
        needs_approval,
        source: Source::File,
    };
    vec![
        tool("list_directory", "List a folder. Use . for the workspace itself.", false, json!(["path"]), json!({"path": path})),
        tool("read_file", "Read a text, PDF or Word file, one page at a time.", false, json!(["path"]),
            json!({"path": path, "offset": {"type": "integer", "description": "Character position to continue from"}})),
        tool("search_files", "Find text in file names and file contents.", false, json!(["query"]), json!({"query": s, "path": path})),
        tool("write_file", "Create a text file or replace all of it.", true, json!(["path", "content"]), json!({"path": path, "content": s})),
        tool("edit_file", "Replace one exact piece of text in a file.", true, json!(["path", "old_text", "new_text"]),
            json!({"path": path, "old_text": s, "new_text": s})),
        tool("create_directory", "Create a folder.", true, json!(["path"]), json!({"path": path})),
        tool("move", "Move or rename a file or folder.", true, json!(["path", "destination"]), json!({"path": path, "destination": path})),
        tool("delete", "Move a file or folder to the Recycle Bin.", true, json!(["path"]), json!({"path": path})),
    ]
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dory-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn paths_outside_are_refused() {
        let ws = Workspace::open(&temp("paths").join("ws")).unwrap();
        for p in ["../x", "C:/Windows/win.ini", "/etc", r"\\host\share\x", "a.txt:stream", "sub/../../x", "NUL", "nul.txt", "a/COM1", ".", ""] {
            assert!(ws.run("write_file", &json!({"path": p, "content": "x"})).is_err(), "{p}");
            assert!(ws.run("delete", &json!({"path": p})).is_err(), "{p}");
        }
        let upper = ws.root.to_string_lossy().to_uppercase() + r"\Ok.txt";
        ws.run("write_file", &json!({"path": upper, "content": "x"})).unwrap();
        assert!(ws.root.join("Ok.txt").exists());
    }

    #[test]
    fn links_out_of_the_workspace_are_refused() {
        let dir = temp("links");
        let ws = Workspace::open(&dir.join("ws")).unwrap();
        std::fs::create_dir(dir.join("secret")).unwrap();
        std::fs::write(dir.join("secret/a.txt"), "x").unwrap();
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(ws.root.join("link")).arg(dir.join("secret")).output().unwrap();
        assert!(made.status.success());
        assert!(ws.run("read_file", &json!({"path": "link/a.txt"})).is_err());
        assert!(ws.run("write_file", &json!({"path": "link/new/b.txt", "content": "x"})).is_err());
        assert_eq!(ws.run("search_files", &json!({"query": "a.txt"})).unwrap(), "no matches");
    }

    #[test]
    fn file_tools_work() {
        let ws = Workspace::open(&temp("files")).unwrap();
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("一\r\n二\r\n");
        std::fs::write(ws.root.join("s.txt"), sjis).unwrap();
        let edit = json!({"path": "s.txt", "old_text": "一\n二", "new_text": "三\n四"});
        let change = ws.preview("edit_file", &edit).unwrap();
        assert!(change.diff.contains("-一") && change.diff.contains("+三") && change.added == 2 && change.removed == 2);
        ws.run("edit_file", &edit).unwrap();
        assert_eq!(std::fs::read(ws.root.join("s.txt")).unwrap(), encoding_rs::SHIFT_JIS.encode("三\r\n四\r\n").0.into_owned());
        assert!(ws.run("edit_file", &json!({"path": "s.txt", "old_text": "ない", "new_text": ""})).is_err());
        ws.run("write_file", &json!({"path": "long.txt", "content": "あ".repeat(4000) + "NEEDLE"})).unwrap();
        assert!(ws.run("read_file", &json!({"path": "long.txt"})).unwrap().contains("offset=4000"));
        assert_eq!(ws.run("read_file", &json!({"path": "long.txt", "offset": 4000})).unwrap(), "NEEDLE");
        assert!(ws.run("search_files", &json!({"query": "needle"})).unwrap().contains("long.txt (offset 0)"));
        ws.run("move", &json!({"path": "long.txt", "destination": "d/new.txt"})).unwrap();
        assert!(ws.run("move", &json!({"path": "s.txt", "destination": "d/new.txt"})).is_err());
        assert!(ws.run("list_directory", &json!({"path": "."})).unwrap().starts_with("d/"));
        ws.run("delete", &json!({"path": "d"})).unwrap();
        assert!(!ws.root.join("d").exists());
        assert!(ws.run("write_file", &json!({"path": "a.json", "content": "{"})).unwrap().contains("syntax error"));
    }

    #[test]
    fn documents_are_stored_and_attached() {
        let ws = Workspace::open(&temp("docs")).unwrap();
        let first = ws.add_document("../メモ.txt", "合言葉は青".as_bytes()).unwrap();
        assert_eq!(first, "資料/_メモ.txt");
        assert_eq!(ws.add_document("../メモ.txt", b"other").unwrap(), "資料/_メモ (2).txt");
        assert!(ws.add_document("a.exe", b"MZ\0\0").is_err() && !ws.root.join("資料/a.exe").exists());
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        z.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, "<w:p><w:r><w:t>契約</w:t><w:tab/><w:t xml:space=\"preserve\"> A&amp;B</w:t></w:r></w:p>".as_bytes()).unwrap();
        let docx = ws.add_document("a.docx", &z.finish().unwrap().into_inner()).unwrap();
        assert_eq!(ws.read_page(&docx, 0).unwrap(), "契約 A&B");
        assert!(ws.add_document("bad.pdf", b"%PDF-1.4 broken").is_err());
        assert!(ws.attach(&[first]).unwrap().contains("合言葉は青"));
    }
}
