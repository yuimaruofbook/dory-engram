//! The model runs in a child process (`Dory.exe --engine`). Ending that process returns all of its
//! RAM and GPU memory, and stopping or crashing it never takes the window down.
//! Protocol: one JSON object per line on stdin/stdout.

use crate::memory::{Memory, STRENGTH, parse_facts};
use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char, c_void};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LOOPS: i32 = 2;

pub struct Generate<'a> {
    pub ids: &'a [i32],
    pub max: usize,
    pub temperature: f32,
    /// A registered question: replay its answer with the memory's corrections.
    pub fact: Option<&'a str>,
}

pub struct Generated {
    pub ids: Vec<i32>,
    /// The model ended its turn by itself.
    pub ended: bool,
}

pub trait Model: Send {
    fn n_ctx(&self) -> usize;
    fn tokenize(&mut self, text: &str) -> Result<Vec<i32>, String>;
    fn is_fact(&mut self, text: &str) -> Result<bool, String>;
    /// `on` receives each token and its bytes, and returns false to stop.
    fn generate(&mut self, request: Generate, on: &mut dyn FnMut(i32, &[u8]) -> bool) -> Result<Generated, String>;
}

// ---------------------------------------------------------------- parent side

pub struct Engine {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    n_ctx: usize,
}

impl Engine {
    pub fn start(root: &Path, model: &Path, n_ctx: usize) -> Result<Engine, String> {
        let mut path = cuda_dirs();
        path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut child = Command::new(exe)
            .arg("--engine")
            .env("PATH", std::env::join_paths(path).map_err(|e| e.to_string())?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        let (stdin, stdout) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut engine = Engine { child, stdin, stdout, n_ctx };
        engine.ask(json!({"op": "load", "root": root, "model": model, "n_ctx": n_ctx}))?;
        Ok(engine)
    }

    fn send(&mut self, message: Value) -> Result<(), String> {
        writeln!(self.stdin, "{message}").and_then(|_| self.stdin.flush()).map_err(|_| STOPPED.to_string())
    }

    fn receive(&mut self) -> Result<Value, String> {
        let mut line = String::new();
        if self.stdout.read_line(&mut line).unwrap_or(0) == 0 {
            return Err(STOPPED.into());
        }
        let value: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        match value["error"].as_str() {
            Some(error) => Err(error.into()),
            None => Ok(value),
        }
    }

    fn ask(&mut self, message: Value) -> Result<Value, String> {
        self.send(message)?;
        self.receive()
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

const STOPPED: &str = "推論エンジンが停止しました。GPUメモリが足りない可能性があります";

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ids(value: &Value) -> Vec<i32> {
    value.as_array().into_iter().flatten().filter_map(|v| Some(v.as_i64()? as i32)).collect()
}

impl Model for Engine {
    fn n_ctx(&self) -> usize {
        self.n_ctx
    }

    fn tokenize(&mut self, text: &str) -> Result<Vec<i32>, String> {
        Ok(ids(&self.ask(json!({"op": "tokenize", "text": text}))?["ids"]))
    }

    fn is_fact(&mut self, text: &str) -> Result<bool, String> {
        Ok(self.ask(json!({"op": "is_fact", "text": text}))?["fact"] == true)
    }

    fn generate(&mut self, r: Generate, on: &mut dyn FnMut(i32, &[u8]) -> bool) -> Result<Generated, String> {
        self.send(json!({"op": "generate", "ids": r.ids, "max": r.max, "temperature": r.temperature, "fact": r.fact}))?;
        let mut stopping = false;
        loop {
            let event = self.receive()?;
            if event.get("end").is_some() {
                return Ok(Generated { ids: ids(&event["end"]), ended: event["ended"] == true });
            }
            let bytes: Vec<u8> = ids(&event["b"]).iter().map(|b| *b as u8).collect();
            if !stopping && !on(event["t"].as_i64().unwrap_or(0) as i32, &bytes) {
                stopping = true;
                self.send(json!({"op": "stop"}))?;
            }
        }
    }
}

/// ggml-cuda.dll needs cublas64_13.dll from the CUDA 13 toolkit.
fn cuda_dirs() -> Vec<PathBuf> {
    let toolkit = Path::new(r"C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA");
    let versions = std::fs::read_dir(toolkit).into_iter().flatten().flatten().map(|d| d.path());
    std::env::var_os("CUDA_PATH")
        .map(PathBuf::from)
        .into_iter()
        .chain(versions)
        .flat_map(|d| [d.join("bin"), d.join(r"bin\x64")])
        .filter(|d| d.join("cublas64_13.dll").is_file())
        .collect()
}

// ----------------------------------------------------------------- child side

struct Native {
    lib: libloading::Library,
    handle: *mut c_void,
    vocab: usize,
    evaluated: Vec<i32>,
}

macro_rules! call {
    ($n:expr, $name:literal, fn($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => {
        // SAFETY: the signatures mirror native/dory_engine.cpp.
        unsafe { ($n.lib.get::<unsafe extern "C" fn($($t),*) $(-> $r)?>($name).expect("dory_engine.dll export"))($($a),*) }
    };
}

impl Native {
    fn load(bin: &Path, model: &str, n_ctx: i32) -> Result<Native, String> {
        use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library};
        // SAFETY: our own DLL; the flag makes Windows find its llama.cpp DLLs next to it.
        let lib = unsafe { Library::load_with_flags(bin.join("dory_engine.dll"), LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map_err(|e| format!("bin\\dory_engine.dll を読み込めません。README の手順でビルドしてください（CUDA 13 が必要です）: {e}"))?;
        let mut n = Native { lib: lib.into(), handle: std::ptr::null_mut(), vocab: 0, evaluated: vec![] };
        call!(n, b"de_backend_init", fn(),);
        let path = CString::new(model).map_err(|e| e.to_string())?;
        n.handle = call!(n, b"de_load", fn(*const c_char, i32, i32, i32, i32) -> *mut c_void, path.as_ptr(), n_ctx, LOOPS, -1, 4);
        if n.handle.is_null() {
            return Err(format!("モデルを読み込めません: {}", n.error()));
        }
        n.vocab = call!(n, b"de_n_vocab", fn(*mut c_void) -> i32, n.handle) as usize;
        Ok(n)
    }

    fn error(&self) -> String {
        let text = call!(self, b"de_last_error", fn() -> *const c_char,);
        // SAFETY: the shim returns a NUL-terminated thread-local string.
        unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned()
    }

    fn tokenize(&self, text: &str) -> Result<Vec<i32>, String> {
        let mut out = vec![0i32; text.len() + 8];
        let n = call!(self, b"de_tokenize", fn(*mut c_void, *const u8, i32, i32, i32, *mut i32, i32) -> i32,
            self.handle, text.as_ptr(), text.len() as i32, 0, 1, out.as_mut_ptr(), out.len() as i32);
        if n < 0 {
            return Err(self.error());
        }
        out.truncate(n as usize);
        Ok(out)
    }

    fn reset(&mut self) {
        call!(self, b"de_reset", fn(*mut c_void), self.handle);
        self.evaluated.clear();
    }

    fn decode(&mut self, ids: &[i32]) -> Result<Vec<f32>, String> {
        let logits = call!(self, b"de_decode", fn(*mut c_void, *const i32, i32) -> *const f32, self.handle, ids.as_ptr(), ids.len() as i32);
        if logits.is_null() {
            let error = self.error();
            self.reset(); // a failed batch may have been partly evaluated
            return Err(error);
        }
        self.evaluated.extend(ids);
        // SAFETY: the shim returns n_vocab floats, valid until the next decode.
        Ok(unsafe { std::slice::from_raw_parts(logits, self.vocab) }.to_vec())
    }

    fn piece(&self, token: i32) -> Vec<u8> {
        let mut buf = vec![0u8; 256];
        let n = call!(self, b"de_piece", fn(*mut c_void, i32, *mut u8, i32) -> i32, self.handle, token, buf.as_mut_ptr(), 256);
        buf.truncate(n.max(0) as usize);
        buf
    }

    fn is_end(&self, token: i32) -> bool {
        call!(self, b"de_is_eog", fn(*mut c_void, i32) -> i32, self.handle, token) != 0
    }
}

/// xorshift64*: sampling needs no cryptographic quality.
pub struct Rng(u64);

impl Rng {
    pub fn new() -> Rng {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        Rng(now.as_nanos() as u64 | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn argmax(logits: &[f32]) -> i32 {
    (0..logits.len()).max_by(|a, b| logits[*a].total_cmp(&logits[*b])).unwrap_or(0) as i32
}

fn sample(logits: &[f32], temperature: f32, top_p: f64, rng: &mut Rng) -> i32 {
    if temperature <= 0.0 {
        return argmax(logits);
    }
    let max = logits.iter().copied().fold(f32::MIN, f32::max);
    let mut probs: Vec<(f64, i32)> =
        logits.iter().enumerate().map(|(i, l)| ((((l - max) / temperature) as f64).exp(), i as i32)).collect();
    let total: f64 = probs.iter().map(|p| p.0).sum();
    // Sorting all 131k tokens is slow; the nucleus is nearly always within the top 1000.
    if probs.len() > 1000 {
        probs.select_nth_unstable_by(1000, |a, b| b.0.total_cmp(&a.0));
        if probs[..1000].iter().map(|p| p.0).sum::<f64>() >= top_p * total {
            probs.truncate(1000);
        }
    }
    probs.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    let mut mass = 0.0;
    let kept = probs.iter().take_while(|p| { let keep = mass < top_p * total; mass += p.0; keep }).count().max(1);
    let nucleus: f64 = probs[..kept].iter().map(|p| p.0).sum();
    let mut left = rng.unit() * nucleus;
    for (p, id) in &probs[..kept] {
        left -= p;
        if left <= 0.0 {
            return *id;
        }
    }
    probs[0].1
}

fn generate(n: &mut Native, memory: &Memory, r: &Value, rng: &mut Rng, stop: &AtomicBool) -> Result<Value, String> {
    let entry = r["fact"].as_str().and_then(|q| memory.route(q));
    let prompt = entry.map_or_else(|| ids(&r["ids"]), |e| e.prompt.clone());
    let n_ctx = r["n_ctx"].as_u64().unwrap_or(0) as usize;
    if prompt.is_empty() || prompt.len() >= n_ctx {
        return Err(format!("文脈に収まりません（{} トークン）", prompt.len()));
    }
    let max = r["max"].as_u64().unwrap_or(0) as usize;
    let temperature = if entry.is_some() { 0.0 } else { r["temperature"].as_f64().unwrap_or(0.0) as f32 };
    // Reuse what is already evaluated when the new prompt extends it.
    if n.evaluated.len() >= prompt.len() || !prompt.starts_with(&n.evaluated) {
        n.reset();
    }
    let mut logits = n.decode(&prompt[n.evaluated.len()..])?;
    let mut out: Vec<i32> = Vec::new();
    let mut ended = false;
    let mut on_path = true;
    while out.len() < max {
        if let Some((token, weight)) = entry.filter(|_| on_path).and_then(|e| e.path.get(out.len())) {
            logits[*token as usize] += weight * STRENGTH;
        }
        let token = sample(&logits, temperature, 0.95, rng);
        on_path &= entry.and_then(|e| e.path.get(out.len())).is_some_and(|p| p.0 == token);
        out.push(token);
        ended = n.is_end(token);
        if ended {
            break;
        }
        println!("{}", json!({"t": token, "b": n.piece(token)}));
        if stop.load(Ordering::Relaxed) || out.len() >= max || prompt.len() + out.len() >= n_ctx {
            break;
        }
        logits = n.decode(&[token])?;
    }
    Ok(json!({"end": out, "ended": ended}))
}

/// `Dory.exe --engine`: serve requests until stdin closes.
pub fn serve() {
    let stop = Arc::new(AtomicBool::new(false));
    let (sender, requests) = mpsc::channel::<Value>();
    let flag = stop.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str::<Value>(&line) {
                Ok(v) if v["op"] == "stop" => flag.store(true, Ordering::Relaxed),
                Ok(v) => drop(sender.send(v)),
                Err(_) => {}
            }
        }
        std::process::exit(0); // the window has gone
    });
    let mut state: Option<(Native, Memory, usize)> = None;
    let mut rng = Rng::new();
    for mut r in requests {
        let reply = match (r["op"].as_str().unwrap_or(""), &mut state) {
            ("load", _) => load(&r).map(|s| {
                state = Some(s);
                json!({})
            }),
            ("tokenize", Some((n, ..))) => n.tokenize(r["text"].as_str().unwrap_or("")).map(|ids| json!({"ids": ids})),
            ("is_fact", Some((_, m, _))) => Ok(json!({"fact": m.route(r["text"].as_str().unwrap_or("")).is_some()})),
            ("generate", Some((n, m, n_ctx))) => {
                stop.store(false, Ordering::Relaxed);
                r["n_ctx"] = json!(n_ctx);
                generate(n, m, &r, &mut rng, &stop)
            }
            _ => Err("engine: bad request".into()),
        };
        println!("{}", reply.unwrap_or_else(|e| json!({"error": e})));
    }
}

fn load(r: &Value) -> Result<(Native, Memory, usize), String> {
    let root = PathBuf::from(r["root"].as_str().unwrap_or(""));
    let model = r["model"].as_str().unwrap_or("");
    if !Path::new(model).is_file() {
        return Err("モデルが見つかりません。左の「設定」でモデル（GGUF）を選んでください".into());
    }
    let n_ctx = r["n_ctx"].as_u64().unwrap_or(0) as usize;
    let native = Native::load(&root.join("bin"), model, n_ctx as i32)?;
    let facts = parse_facts(&std::fs::read_to_string(root.join(r"facts\demo.txt")).unwrap_or_default())?;
    let end = native.tokenize("<|im_end|>")?;
    let prompt = |q: &str| crate::agent::chat_prompt(q);
    let memory = Memory::build(&facts, native.vocab, end[0], |t| native.tokenize(t), prompt)?;
    Ok((native, memory, n_ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_stays_in_the_nucleus() {
        let mut rng = Rng::new();
        assert_eq!(sample(&[0.0, 3.0, 1.0], 0.0, 0.95, &mut rng), 1);
        // 5000 tokens: one takes 90 %, so with top_p 0.95 a few others may appear, never the lowest
        let mut logits: Vec<f32> = (0..5000).map(|i| -(i as f32) * 0.5).collect();
        logits[7] = 3.0;
        for _ in 0..500 {
            assert!([7, 0, 1].contains(&sample(&logits, 1.0, 0.95, &mut rng)));
        }
        // flat distribution: the nucleus is larger than 1000 tokens
        let seen: std::collections::HashSet<i32> = (0..3000).map(|_| sample(&[0.0; 5000], 1.0, 0.9, &mut rng)).collect();
        assert!(seen.len() > 1500);
    }
}
