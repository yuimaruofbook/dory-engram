#![windows_subsystem = "windows"]

mod agent;
mod app;
mod engine;
mod mcp;
mod memory;
mod settings;
mod skills;
mod tools;

use app::App;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::IconExtWindows;
use tao::window::{Icon, Theme, WindowBuilder};
use wry::http::{Request, Response, header::CONTENT_TYPE};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

const ORIGIN: &str = "http://dory.localhost/";
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src data:; frame-src 'self'";

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--engine") {
        return engine::serve();
    }
    if let Err(error) = window() {
        rfd::MessageDialog::new().set_title("Dory").set_description(error).set_level(rfd::MessageLevel::Error).show();
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// False when Dory is already open; its window is brought to the front.
fn only_instance() -> bool {
    use windows_sys::Win32::{Foundation::*, System::Threading::CreateMutexW, UI::WindowsAndMessaging::*};
    // SAFETY: plain Win32 calls with NUL-terminated strings; the mutex handle is kept until exit on purpose.
    unsafe {
        CreateMutexW(std::ptr::null(), 0, wide(r"Local\DoryDesktop").as_ptr());
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let open = FindWindowW(std::ptr::null(), wide("Dory").as_ptr());
        if !open.is_null() {
            ShowWindow(open, SW_RESTORE);
            SetForegroundWindow(open);
        }
        false
    }
}

/// Tie child processes (model, MCP servers) to this one, so none survives a crash.
fn own_children() {
    use windows_sys::Win32::System::{JobObjects::*, Threading::GetCurrentProcess};
    // SAFETY: the struct is zero-initialised as documented; the job handle is kept until exit on purpose.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(), size_of_val(&info) as u32);
        AssignProcessToJobObject(job, GetCurrentProcess());
    }
}

fn respond(app: &Arc<App>, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path();
    let (status, kind, body): (u16, &str, Vec<u8>) = match path {
        "/" => (200, "text/html", include_bytes!("../ui/index.html").into()),
        "/app.css" => (200, "text/css", include_bytes!("../ui/app.css").into()),
        "/app.js" => (200, "text/javascript", include_bytes!(concat!(env!("OUT_DIR"), "/app.js")).into()),
        _ => {
            let command = path.strip_prefix("/api/").unwrap_or("");
            let result = app.handle(command, request.uri().query().unwrap_or(""), request.body());
            let (status, value) = match result {
                Ok(value) => (200, value),
                Err(error) => (422, json!(error)),
            };
            (status, "application/json", value.to_string().into_bytes())
        }
    };
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, format!("{kind}; charset=utf-8"))
        .header("Content-Security-Policy", CSP)
        .header("Cache-Control", "no-store")
        .body(body)
        .expect("a valid response")
}

fn window() -> Result<(), String> {
    // DORY_ROOT and DORY_DATA let a test run use its own folders.
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let data = folder("DORY_DATA").unwrap_or_else(|| PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("dory-engram"));
    if folder("DORY_DATA").is_none() && !only_instance() {
        return Ok(());
    }
    own_children();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = folder("DORY_ROOT").unwrap_or_else(|| exe.parent().map(PathBuf::from).unwrap_or_default());
    if !root.join("AGENT.md").is_file() {
        return Err(format!("AGENT.md が {} にありません。Dory.exe はプロジェクトのフォルダに置いたまま、ショートカットを作って使ってください。", root.display()));
    }

    let events = EventLoopBuilder::<Value>::with_user_event().build();
    let proxy = std::sync::Mutex::new(events.create_proxy());
    let app = App::new(root, data.clone(), Box::new(move |event| drop(proxy.lock().unwrap().send_event(event))))?;
    let window = WindowBuilder::new()
        .with_title("Dory")
        .with_inner_size(tao::dpi::LogicalSize::new(1240.0, 820.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(560.0, 420.0))
        .with_window_icon(Icon::from_resource(1, None).ok())
        .build(&events)
        .map_err(|e| e.to_string())?;
    let background = if window.theme() == Theme::Dark { (20, 22, 27, 255) } else { (250, 250, 251, 255) };
    let mut context = WebContext::new(Some(data.join("webview")));
    let served = app.clone();
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color(background)
        .with_asynchronous_custom_protocol("dory".into(), move |_, request, responder| {
            let app = served.clone();
            std::thread::spawn(move || responder.respond(respond(&app, &request)));
        })
        .with_navigation_handler(|url| url.starts_with(ORIGIN) || url == "about:srcdoc")
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_url(ORIGIN)
        .build(&window)
        .map_err(|e| format!("WebView2 を起動できません: {e}"))?;

    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(value) => drop(view.evaluate_script(&format!("dory({value})"))),
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                window.set_visible(false);
                app.shut_down();
                // Not ControlFlow::Exit: an event still in the queue would set it back to Wait.
                std::process::exit(0);
            }
            _ => {}
        }
    })
}
