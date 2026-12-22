//! Window of the consultant. Page and data come straight from the program, without server and port.
#![windows_subsystem = "windows"]

use anno_consultant::{app::App, log, log_to, pipe::PIPE};
use std::{
    borrow::Cow,
    env, fs, panic,
    path::{Path, PathBuf},
    process::Command,
    ptr::null,
    sync::{Arc, OnceLock},
    thread,
    time::Duration,
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::windows::{IconExtWindows, WindowBuilderExtWindows},
    window::{Icon, WindowBuilder},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow},
};
use wry::{
    NewWindowResponse, WebContext, WebViewBuilder, WebViewBuilderExtWindows,
    http::{Method, Request, Response},
};

/// Address of the page; WebView2 turns the scheme `anno` into this name and only asks this program for it.
const HOME: &str = "https://anno.localhost/";
/// Window class by which a second launch finds the first window.
const CLASS: &str = "Anno-117-Consultant";

enum Msg {
    Ready,
    Failed(String),
}

fn main() {
    // for testing only: --pipe <name> connects to a simulated game
    let pipe = env::args().skip_while(|a| a != "--pipe").nth(1);
    if pipe.is_none() && already_running() {
        return;
    }
    let events = EventLoopBuilder::<Msg>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_window_classname(CLASS)
        .with_title("Anno 117 - Consultant")
        .with_inner_size(LogicalSize::new(1400.0, 900.0))
        .with_window_icon(icon(32))
        .with_taskbar_icon(icon(256))
        .build(&events)
        .expect("window");

    let home = env::var_os("LOCALAPPDATA").map_or_else(env::temp_dir, PathBuf::from).join("Anno-117-Consultant");
    let cache = find_cache(&home);
    let mut context = WebContext::new(Some(cache.join("window")));
    let app = Arc::new(OnceLock::<Arc<App>>::new());
    let shared = app.clone();
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_background_color((21, 28, 41, 255)) // --bg of the page, otherwise it flashes white while loading
        .with_html(page("Anno 117 - Consultant", "Lese Spieldaten … Beim ersten Start und nach Updates dauert das einige Sekunden."))
        .with_https_scheme(true)
        .with_asynchronous_custom_protocol("anno".into(), move |_, request, responder| {
            let app = shared.clone();
            thread::spawn(move || responder.respond(answer(app.get(), &request)));
        })
        .with_new_window_req_handler(|url, _| {
            open_in_browser(&url);
            NewWindowResponse::Deny
        })
        .build(&window)
        .expect("WebView2");

    let proxy = events.create_proxy();
    thread::spawn(move || {
        let _ = proxy.send_event(match prepare(&cache) {
            Ok(()) => {
                let _ = app.set(App::open(cache, pipe.unwrap_or_else(|| PIPE.into())));
                Msg::Ready
            }
            Err(e) => Msg::Failed(e),
        });
    });

    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(Msg::Ready) => {
                let _ = view.load_url(HOME);
            }
            Event::UserEvent(Msg::Failed(text)) => {
                let _ = view.load_html(&page("Start nicht möglich", &text));
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

/// Icon from the exe (embedded by build.rs, number 1).
fn icon(size: u32) -> Option<Icon> {
    Icon::from_resource(1, Some((size, size).into())).ok()
}

/// Uses a `cache` folder next to the exe if there is one (project folder), otherwise the user's folder.
fn find_cache(home: &Path) -> PathBuf {
    let beside = env::current_exe().ok().and_then(|e| Some(e.parent()?.join("cache")));
    beside.filter(|c| c.join("game_data.json").is_file()).unwrap_or_else(|| home.join("cache"))
}

fn prepare(cache: &Path) -> Result<(), String> {
    fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    log_to(&cache.join("consultant.log"));
    panic::set_hook(Box::new(|e| log(&e.to_string())));
    Ok(())
}

fn answer(app: Option<&Arc<App>>, r: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let Some(app) = app else { return Response::builder().status(503).body(Cow::default()).unwrap() };
    let target = r.uri().path_and_query().map_or("/", |p| p.as_str());
    let a = app.handle(r.method() == Method::POST, target, &String::from_utf8_lossy(r.body()));
    Response::builder().status(a.code).header("Content-Type", a.kind).header("Cache-Control", a.cache).body(a.body.into()).unwrap()
}

/// If the tool is already running, a second launch brings its window to the front: the game allows only one reader on the pipe.
fn already_running() -> bool {
    let name: Vec<u16> = CLASS.encode_utf16().chain([0]).collect();
    // SAFETY: valid, null-terminated name; the mutex deliberately stays open until the program ends
    unsafe {
        CreateMutexW(null(), 0, name.as_ptr());
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        for _ in 0..20 {
            let window = FindWindowW(name.as_ptr(), null());
            if !window.is_null() {
                if IsIconic(window) != 0 {
                    ShowWindow(window, SW_RESTORE);
                }
                SetForegroundWindow(window);
                break;
            }
            thread::sleep(Duration::from_millis(100)); // it is only just starting itself
        }
    }
    true
}

fn open_in_browser(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        let _ = Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    }
}

fn page(title: &str, text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=utf-8><style>body{{margin:20vh auto;padding:0 2rem;max-width:46rem;color:#efe8dd;\
         background:#151c29 radial-gradient(ellipse 75% 560px at 50% 0,#2d3b56,transparent) no-repeat;font:17px 'Segoe UI',sans-serif}}\
         h1{{font:600 1.8rem 'Palatino Linotype',Georgia,serif;color:#d9be88;padding-bottom:.6rem;border-bottom:1px solid}}\
         p{{white-space:pre-wrap}}</style><h1>{title}</h1><p>{text}</p>"
    )
}
