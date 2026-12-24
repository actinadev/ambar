//! The app's window (DESIGN §13): WebView2 on Windows, WebKit on macOS, showing the local GUI and
//! nothing else, and the icon in the notification area while a server is hosted from it.

use crate::gui::{App, Ask};
use crate::instance::{Place, Prefs};
use ambar_core::{AmbarError, Result};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Theme, Window, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse, WebContext, WebView, WebViewBuilder};

const SIZE: (f64, f64) = (1280.0, 820.0);
const MIN_SIZE: (f64, f64) = (900.0, 600.0);
/// `--bg` of the dark theme in style.css.
const BACKGROUND: (u8, u8, u8, u8) = (0x17, 0x15, 0x13, 0xFF);
/// The window appears at the latest after this, loaded or not.
const SHOW_AFTER: Duration = Duration::from_secs(3);
/// How long the icon stays for a notification when it is there for nothing else.
const NOTICE_TIME: Duration = Duration::from_secs(20);

enum Ev {
    Ask(Ask),
    /// The page is there, or takes too long.
    Show,
    /// Hosting or the running operations changed, or a notification is over.
    Tick,
    Menu(MenuId),
    Open,
    /// The answer to the question of that round: stop an unfinished operation, or not.
    StopNow(u32, bool),
}

/// Why no window can be shown, if so.
pub fn unavailable() -> Option<String> {
    if std::env::var_os("AMBAR_NO_WEBVIEW").is_some() {
        return Some("AMBAR_NO_WEBVIEW is set".into());
    }
    match wry::webview_version() {
        Ok(_) => None,
        Err(e) => Some(format!("the WebView2 runtime is missing ({e})")),
    }
}

/// Quitting while operations run: wait for them, and ask when *Quit* is chosen again.
#[derive(Default)]
struct Quitting {
    waiting: bool,
    asking: bool,
    /// Counts the times the app was opened again: a question from before then no longer counts.
    round: u32,
}

#[derive(Debug, PartialEq)]
enum Step {
    End,
    Wait,
    Ask(u32),
    Nothing,
}

impl Quitting {
    fn quit(&mut self, busy: bool) -> Step {
        if !busy {
            Step::End
        } else if !self.waiting {
            self.waiting = true;
            Step::Wait
        } else if !self.asking {
            self.asking = true;
            Step::Ask(self.round)
        } else {
            Step::Nothing
        }
    }

    fn cancel(&mut self) {
        *self = Quitting { round: self.round.wrapping_add(1), ..Default::default() };
    }

    /// Returns whether to end now.
    fn answer(&mut self, round: u32, yes: bool, busy: bool) -> bool {
        if round != self.round || !self.waiting {
            return false;
        }
        self.asking = false;
        yes || !busy
    }
}

struct Texts {
    open: &'static str,
    quit: &'static str,
    quit_hosting: &'static str,
    no_server: &'static str,
    starting: &'static str,
    server: fn(&str) -> String,
    finishing: fn(&str) -> String,
    tray_title: &'static str,
    tray_body: &'static str,
    stop_question: fn(&str) -> String,
}

const TR: Texts = Texts {
    open: "Ambar'ı aç",
    quit: "Çık",
    quit_hosting: "Çık (sunucu kapanır)",
    no_server: "Sunucu çalışmıyor",
    starting: "Sunucu açılıyor",
    server: |name| format!("Sunucu çalışıyor: {name}"),
    finishing: |op| format!("Bitiriliyor: {op}. Sonra Ambar kapanacak."),
    tray_title: "Ambar çalışmaya devam ediyor",
    tray_body: "Ekibin sunucuya bağlı kalsın diye burada açık kaldı. Kapatmak için simgeye sağ tıkla, Çık'ı seç.",
    stop_question: |op| {
        format!(
            "Bir işlem hâlâ sürüyor: {op}.\n\nŞimdi durdurup çıkılsın mı? Dosyaların kaybolmaz, ama işlem yarım kalır ve yeniden çalıştırman gerekir."
        )
    },
};

const EN: Texts = Texts {
    open: "Open Ambar",
    quit: "Quit",
    quit_hosting: "Quit (stops the server)",
    no_server: "No server is running",
    starting: "The server is starting",
    server: |name| format!("Server is running: {name}"),
    finishing: |op| format!("Finishing: {op}. Ambar closes afterwards."),
    tray_title: "Ambar is still running",
    tray_body: "It stays here so that your team can reach the server. To stop it, right-click the icon and choose Quit.",
    stop_question: |op| {
        format!(
            "An operation is still running: {op}.\n\nStop it and quit now? Your files are safe, but the operation is left unfinished and has to be run again."
        )
    },
};

fn texts() -> &'static Texts {
    #[cfg(windows)]
    let turkish = crate::win::turkish();
    #[cfg(not(windows))]
    let turkish = std::env::var("LANG").is_ok_and(|l| l.starts_with("tr"));
    if turkish { &TR } else { &EN }
}

// ───────────────────────────── placing the window ─────────────────────────────

/// A monitor: position and size in physical pixels, scale.
#[derive(Clone, Copy)]
struct Screen {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f64,
}

/// Where to open: as last time if the title bar can still be reached there, else centred on the
/// first monitor. Never larger than the monitor.
fn place(last: Option<Place>, screens: &[Screen]) -> Option<Place> {
    const REACHABLE: i32 = 120;
    let sane = |p: &Place| p.width.is_finite() && p.height.is_finite();
    let on = |p: &Place, s: &Screen| {
        let right = i64::from(p.x) + (p.width * s.scale) as i64;
        let seen = right.min(i64::from(s.x + s.width)) - i64::from(p.x.max(s.x));
        seen >= i64::from(REACHABLE) && p.y >= s.y - 10 && p.y < s.y + s.height - REACHABLE / 2
    };
    let fit = |p: Place, s: &Screen| Place {
        width: p.width.max(MIN_SIZE.0).min(f64::from(s.width) / s.scale),
        height: p.height.max(MIN_SIZE.1).min(f64::from(s.height) / s.scale),
        ..p
    };
    if let Some(p) = last.filter(sane)
        && let Some(s) = screens.iter().find(|s| on(&p, s))
    {
        return Some(fit(p, s));
    }
    let s = screens.first()?;
    // Room for the title bar and the taskbar.
    let p = Place { x: s.x, y: s.y, width: SIZE.0, height: SIZE.1.min(f64::from(s.height) / s.scale - 90.0) };
    let p = fit(p, s);
    Some(Place {
        x: s.x + ((f64::from(s.width) - p.width * s.scale) / 2.0).max(0.0) as i32,
        y: s.y + ((f64::from(s.height) - p.height * s.scale) / 3.0).max(0.0) as i32,
        ..p
    })
}

fn screens(el: &EventLoop<Ev>) -> Vec<Screen> {
    let primary = el.primary_monitor();
    let mut all: Vec<_> = el.available_monitors().collect();
    all.sort_by_key(|m| Some(m) != primary.as_ref());
    all.iter()
        .map(|m| Screen {
            x: m.position().x,
            y: m.position().y,
            width: m.size().width as i32,
            height: m.size().height as i32,
            scale: m.scale_factor(),
        })
        .filter(|s| s.width > 0 && s.height > 0 && s.scale > 0.0)
        .collect()
}

// ───────────────────────────── the notification area ─────────────────────────────

struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    open: MenuItem,
    quit: MenuItem,
    #[cfg(windows)]
    balloon: Option<crate::win::Balloon>,
}

impl Tray {
    fn new(proxy: &EventLoopProxy<Ev>) -> Option<Tray> {
        let t = texts();
        let menu = Menu::new();
        let open = MenuItem::new(t.open, true, None);
        let status = MenuItem::new(t.no_server, false, None);
        let quit = MenuItem::new(t.quit, true, None);
        menu.append_items(&[&open, &PredefinedMenuItem::separator(), &status, &PredefinedMenuItem::separator(), &quit]).ok()?;
        #[cfg(windows)]
        let image = tray_icon::Icon::from_resource(1, Some((32, 32))).ok();
        #[cfg(not(windows))]
        let image = ico_image(32).and_then(|(rgba, n)| tray_icon::Icon::from_rgba(rgba, n, n).ok());
        let mut b =
            TrayIconBuilder::new().with_menu(Box::new(menu)).with_menu_on_left_click(cfg!(target_os = "macos")).with_tooltip("Ambar");
        if let Some(i) = image {
            b = b.with_icon(i);
        }
        let icon = b.build().ok()?;
        #[cfg(windows)]
        let balloon = {
            let proxy = proxy.clone();
            crate::win::Balloon::new(
                icon.window_handle(),
                Box::new(move || {
                    let _ = proxy.send_event(Ev::Open);
                }),
            )
        };
        #[cfg(not(windows))]
        let _ = proxy;
        Some(Tray {
            icon,
            status,
            open,
            quit,
            #[cfg(windows)]
            balloon,
        })
    }

    fn notify(&self, title: &str, body: &str) {
        #[cfg(windows)]
        if let Some(b) = &self.balloon {
            b.show(title, body);
        }
        #[cfg(target_os = "macos")]
        {
            // The texts are arguments, never part of the script.
            let script = "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run";
            let mut c = std::process::Command::new(crate::net::system_exe("osascript"));
            if let Ok(mut child) = c.args(["-e", script, "--", title, body]).spawn() {
                std::thread::spawn(move || child.wait());
            }
        }
    }
}

/// The image of `size` pixels in ambar.ico, as RGBA (Windows uses the program's own icon instead).
#[cfg_attr(windows, allow(dead_code))]
fn ico_image(size: u32) -> Option<(Vec<u8>, u32)> {
    let ico = include_bytes!("../assets/ambar.ico");
    let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
    let entry = ico[6..].as_chunks::<16>().0.iter().take(ico[4] as usize).find(|e| u32::from(e[0]) == size)?;
    let dib = ico.get(word(&entry[12..])..)?.get(40..)?;
    let row = size as usize * 4;
    // Stored bottom row first, blue first.
    let mut rgba: Vec<u8> = dib.get(..row * size as usize)?.chunks_exact(row).rev().flatten().copied().collect();
    rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    Some((rgba, size))
}

// ───────────────────────────── the window ─────────────────────────────

struct Ui<'a> {
    app: Arc<App>,
    home: &'a Path,
    proxy: EventLoopProxy<Ev>,
    rt: tokio::runtime::Handle,
    window: Window,
    webview: WebView,
    prefs: Prefs,
    tray: Option<Tray>,
    /// Hidden before the first paint, and while closed to the notification area.
    shown: bool,
    quitting: Quitting,
    notice_until: Option<Instant>,
}

impl Ui<'_> {
    fn show(&mut self) {
        if self.app.ended() {
            return;
        }
        self.quitting.cancel();
        self.app.set_closing(false);
        if !self.shown {
            self.shown = true;
            #[cfg(windows)]
            {
                use wry::{MemoryUsageLevel, WebViewExtWindows};
                let _ = self.webview.set_memory_usage_level(MemoryUsageLevel::Normal);
            }
            let _ = self.webview.set_visible(true);
            self.window.set_visible(true);
        }
        if self.window.is_minimized() {
            self.window.set_minimized(false);
        }
        self.window.set_focus();
        let _ = self.webview.focus();
        self.refresh();
    }

    fn hide(&mut self) {
        self.remember();
        self.shown = false;
        self.app.set_focused(false);
        self.window.set_visible(false);
        // The page counts as hidden (it asks for news less often) and gives memory back.
        let _ = self.webview.set_visible(false);
        #[cfg(windows)]
        {
            use wry::{MemoryUsageLevel, WebViewExtWindows};
            let _ = self.webview.set_memory_usage_level(MemoryUsageLevel::Low);
        }
        self.refresh();
    }

    /// The close button.
    fn close(&mut self) -> bool {
        if self.app.hosting_name().is_none() && !self.app.starting() {
            return self.quit();
        }
        self.hide();
        if !self.prefs.told_tray {
            self.prefs.told_tray = true;
            self.prefs.save(self.home);
            self.notify(texts().tray_title, texts().tray_body);
        }
        false
    }

    /// Returns whether to end now. Operations that write are finished first.
    fn quit(&mut self) -> bool {
        self.app.set_closing(true);
        let op = self.app.running();
        match self.quitting.quit(op.is_some()) {
            Step::End => return true,
            Step::Wait => {
                if self.shown {
                    self.hide();
                }
                self.refresh();
                self.notify("Ambar", &(texts().finishing)(&op.unwrap_or_default()));
            }
            Step::Ask(round) => {
                // macOS shows the question as a sheet of the window.
                #[cfg(target_os = "macos")]
                self.window.set_visible(true);
                // Made here, on the main thread, as macOS wants it; only the waiting is elsewhere.
                let answer = rfd::AsyncMessageDialog::new()
                    .set_title("Ambar")
                    .set_description((texts().stop_question)(&op.unwrap_or_default()))
                    .set_level(rfd::MessageLevel::Warning)
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show();
                let proxy = self.proxy.clone();
                self.rt.spawn(async move {
                    let _ = proxy.send_event(Ev::StopNow(round, answer.await == rfd::MessageDialogResult::Yes));
                });
            }
            Step::Nothing => {}
        }
        false
    }

    fn notify(&mut self, title: &str, body: &str) {
        self.notice_until = Some(Instant::now() + NOTICE_TIME);
        self.refresh();
        if let Some(t) = &self.tray {
            t.notify(title, body);
        }
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(NOTICE_TIME + Duration::from_millis(200));
            let _ = proxy.send_event(Ev::Tick);
        });
    }

    /// Brings the icon and its menu up to date.
    fn refresh(&mut self) {
        let hosting = self.app.hosting_name();
        if self.notice_until.is_some_and(|t| t <= Instant::now()) {
            self.notice_until = None;
        }
        let wanted = hosting.is_some() || self.app.starting() || self.quitting.waiting || self.notice_until.is_some();
        if self.tray.is_none() && wanted {
            self.tray = Tray::new(&self.proxy);
        }
        let Some(tray) = &self.tray else { return };
        let t = texts();
        let status = match (&hosting, self.app.running().filter(|_| self.quitting.waiting)) {
            (_, Some(op)) => (t.finishing)(&op),
            (Some(name), _) => (t.server)(name),
            (None, None) if self.app.starting() => t.starting.to_string(),
            (None, None) => t.no_server.to_string(),
        };
        tray.status.set_text(&status);
        tray.quit.set_text(if hosting.is_some() { t.quit_hosting } else { t.quit });
        let _ = tray.icon.set_tooltip(Some(if hosting.is_some() { format!("Ambar – {status}") } else { "Ambar".into() }));
        let _ = tray.icon.set_visible(wanted);
        // Closed to the notification area and the server stopped since: do not stay out of reach.
        if !wanted && !self.shown {
            let _ = self.proxy.send_event(Ev::Open);
        }
    }

    /// Notes where the window is, unless it is minimised or hidden.
    fn remember(&mut self) {
        if !self.shown || self.window.is_minimized() {
            return;
        }
        self.prefs.maximised = self.window.is_maximized();
        if self.prefs.maximised {
            return; // keeps the place to return to
        }
        if let Ok(at) = self.window.outer_position() {
            let size = self.window.inner_size().to_logical::<f64>(self.window.scale_factor());
            if size.width >= 1.0 && size.height >= 1.0 {
                self.prefs.place = Some(Place { x: at.x, y: at.y, width: size.width, height: size.height });
            }
        }
    }

    fn ask(&mut self, a: Ask) -> bool {
        match a {
            Ask::Focus => {
                self.show();
                self.app.focus_seen();
                if self.app.has_link() {
                    let _ = self.webview.evaluate_script("window.dispatchEvent(new Event('ambar-link'))");
                }
            }
            Ask::Notify { title, body } => self.notify(&title, &body),
            Ask::Quit => return self.quit(),
            Ask::PickFolder(reply) => {
                let picked = rfd::AsyncFileDialog::new().set_title("Ambar").set_parent(&self.window).pick_folder();
                self.rt.spawn(async move {
                    let _ = reply.send(picked.await.map(|p| p.path().display().to_string()));
                });
            }
        }
        false
    }
}

/// Shows the window until the person quits. `finish` then stops the server; it also runs when Windows
/// shuts down. An error means that no window came up, and the browser can be used instead.
pub fn run(app: Arc<App>, home: &Path, rt: &tokio::runtime::Handle, finish: impl Fn()) -> Result<()> {
    let failed = |e: &dyn std::fmt::Display| AmbarError::internal(format!("The app's window cannot be opened: {e}"));
    let mut el = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = el.create_proxy();
    let prefs = Prefs::load(home);

    let mut b = WindowBuilder::new()
        .with_title("Ambar")
        .with_inner_size(LogicalSize::new(SIZE.0, SIZE.1))
        .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1))
        .with_background_color(BACKGROUND)
        .with_theme(Some(Theme::Dark))
        .with_maximized(prefs.maximised)
        .with_visible(false);
    if let Some(p) = place(prefs.place, &screens(&el)) {
        b = b.with_position(PhysicalPosition::new(p.x, p.y)).with_inner_size(LogicalSize::new(p.width, p.height));
    }
    #[cfg(windows)]
    {
        use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows};
        use tao::window::Icon;
        b = b.with_window_icon(Icon::from_resource(1, None).ok()).with_taskbar_icon(Icon::from_resource(1, Some((64, 64).into())).ok());
    }
    let window = b.build(&el).map_err(|e| failed(&e))?;

    let origin = app.origin();
    let mut context = WebContext::new(Some(home.join("webview")));
    let own = {
        let origin = origin.clone();
        move |url: &str| url.strip_prefix(&origin).is_some_and(|rest| rest.starts_with('/'))
    };
    let loaded = proxy.clone();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(app.boot_url())
        .with_background_color(BACKGROUND)
        .with_devtools(cfg!(debug_assertions))
        .with_general_autofill_enabled(false)
        .with_clipboard(true)
        .with_navigation_handler(move |url| {
            let ok = own(&url);
            if !ok {
                crate::gui::open_external(&url).ok();
            }
            ok
        })
        .with_new_window_req_handler(|url, _| {
            crate::gui::open_external(&url).ok();
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, _| false)
        .with_permission_handler(|kind| match kind {
            PermissionKind::ClipboardRead => PermissionResponse::Allow,
            _ => PermissionResponse::Deny,
        })
        .with_on_page_load_handler(move |e, _| {
            if matches!(e, PageLoadEvent::Finished) {
                let _ = loaded.send_event(Ev::Show);
            }
        });
    #[cfg(windows)]
    let builder = {
        use wry::WebViewBuilderExtWindows;
        // Reload, print, find and the like belong to a browser, not to this window.
        builder.with_browser_accelerator_keys(cfg!(debug_assertions))
    };
    let webview = builder.build(&window).map_err(|e| failed(&e))?;

    let send = proxy.clone();
    app.set_shell(true, move |a| send.send_event(Ev::Ask(a)).is_ok());
    let send = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let _ = send.send_event(Ev::Menu(e.id));
    })));
    let send = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        let click = matches!(e, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. });
        if click && cfg!(windows) {
            let _ = send.send_event(Ev::Open);
        }
    }));
    let send = proxy.clone();
    rt.spawn(watch(app.clone(), move |e| send.send_event(e).is_ok()));
    #[cfg(target_os = "macos")]
    let _menu = app_menu();

    let mut ui = Ui {
        app,
        home,
        proxy,
        rt: rt.clone(),
        window,
        webview,
        prefs,
        tray: None,
        shown: false,
        quitting: Quitting::default(),
        notice_until: None,
    };
    let mut appeared = false;
    el.run_return(|event, _, flow| {
        *flow = ControlFlow::Wait;
        let done = match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => ui.close(),
                WindowEvent::Focused(f) => {
                    ui.app.set_focused(f && ui.shown);
                    if f && ui.shown {
                        let _ = ui.webview.focus();
                    }
                    false
                }
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                    ui.remember();
                    false
                }
                _ => false,
            },
            Event::UserEvent(e) => match e {
                Ev::Show if !appeared => {
                    appeared = true;
                    // Closed again before it came up.
                    if !ui.quitting.waiting {
                        ui.show();
                    }
                    false
                }
                Ev::Show => false,
                Ev::Open => {
                    ui.show();
                    false
                }
                Ev::Tick => {
                    ui.refresh();
                    ui.quitting.waiting && ui.app.running().is_none()
                }
                Ev::Ask(a) => ui.ask(a),
                Ev::Menu(id) => match &ui.tray {
                    Some(t) if t.open.id() == &id => {
                        ui.show();
                        false
                    }
                    Some(t) if t.quit.id() == &id => ui.quit(),
                    _ => false,
                },
                Ev::StopNow(round, yes) => ui.quitting.answer(round, yes, ui.app.running().is_some()),
            },
            // The Dock icon, on macOS.
            Event::Reopen { .. } => {
                ui.show();
                false
            }
            // Also when Windows shuts down: the process ends right after this.
            Event::LoopDestroyed => {
                ui.remember();
                ui.prefs.port = ui.app.port();
                ui.prefs.save(ui.home);
                ui.window.set_visible(false);
                if let Some(t) = &ui.tray {
                    let _ = t.icon.set_visible(false);
                }
                finish();
                false
            }
            _ => false,
        };
        // Not if a second start has just been told that the app is open: its event comes next.
        if done && ui.app.try_end() {
            *flow = ControlFlow::Exit;
        }
    });
    Ok(())
}

/// Tells the window when something its icon shows has changed.
async fn watch(app: Arc<App>, send: impl Fn(Ev) -> bool) {
    let begin = Instant::now();
    let mut shown = false;
    let mut last = (None, None, false);
    loop {
        if !shown && begin.elapsed() > SHOW_AFTER {
            shown = true;
            send(Ev::Show);
        }
        let now = (app.hosting_name(), app.running(), app.starting());
        // The last operation may have come and gone between two looks.
        let may_end = app.closing() && now.1.is_none();
        if now != last || may_end {
            last = now;
            if !send(Ev::Tick) {
                return;
            }
        }
        tokio::select! {
            () = app.changed() => {}
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

/// Without a menu macOS has no shortcuts for copy, paste and quit.
#[cfg(target_os = "macos")]
fn app_menu() -> Option<Menu> {
    use tray_icon::menu::Submenu;
    let menu = Menu::new();
    let app = Submenu::with_items("Ambar", true, &[&PredefinedMenuItem::hide(None), &PredefinedMenuItem::close_window(None)]).ok()?;
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(None),
            &PredefinedMenuItem::redo(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            &PredefinedMenuItem::select_all(None),
        ],
    )
    .ok()?;
    menu.append_items(&[&app, &edit]).ok()?;
    menu.init_for_nsapp();
    Some(menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Screen = Screen { x: 0, y: 0, width: 1920, height: 1080, scale: 1.0 };
    const LEFT: Screen = Screen { x: -2560, y: 0, width: 2560, height: 1440, scale: 1.5 };

    #[test]
    fn opens_where_it_was_if_that_is_still_there() {
        let last = Place { x: -2000, y: 100, width: 1000.0, height: 700.0 };
        assert_eq!(place(Some(last), &[MAIN, LEFT]), Some(last));
        // The left monitor is gone: centred on the main one, at the default size.
        let p = place(Some(last), &[MAIN]).unwrap();
        assert_eq!((p.x, p.width, p.height), (320, 1280.0, 820.0));
        // Title bar above or below every screen, or only a sliver of the window left.
        for (x, y) in [(100, -300), (100, 1070), (1900, 100), (-990, 100), (i32::MAX, i32::MIN), (-32000, -32000)] {
            let p = place(Some(Place { x, y, ..last }), &[MAIN]).unwrap();
            assert_eq!(p.x, 320, "{x},{y}");
        }
        assert!(place(Some(Place { width: f64::NAN, ..last }), &[MAIN]).unwrap().width == 1280.0);
        assert_eq!(place(None, &[]), None);
    }

    #[test]
    fn an_old_question_does_not_quit_a_reopened_app() {
        let mut q = Quitting::default();
        assert_eq!((q.quit(true), q.quit(true), q.quit(true)), (Step::Wait, Step::Ask(0), Step::Nothing));
        assert!(!q.answer(0, false, true), "no: go on waiting");
        assert_eq!(q.quit(true), Step::Ask(0), "asked again");
        q.cancel(); // opened again, the question still on the screen
        assert!(!q.answer(0, true, true) && !q.answer(0, true, false));
        // Quitting anew asks anew, and only that question counts.
        assert_eq!((q.quit(true), q.quit(true)), (Step::Wait, Step::Ask(1)));
        assert!(!q.answer(0, true, true));
        assert!(q.answer(1, true, true));
        assert_eq!(q.quit(false), Step::End);
    }

    #[test]
    fn an_operation_between_two_looks_is_noticed() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let app = crate::gui::test_app_for_window();
        let (tx, rx) = std::sync::mpsc::channel();
        rt.spawn(watch(app.clone(), move |e| tx.send(matches!(e, Ev::Tick)).is_ok()));
        std::thread::sleep(Duration::from_millis(150));
        let op = app.test_op("submit");
        app.set_closing(true);
        std::thread::sleep(Duration::from_millis(100));
        while rx.try_recv().is_ok() {}
        let start = Instant::now();
        drop(op);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true));
        assert!(start.elapsed() < Duration::from_millis(400), "{:?}", start.elapsed());
    }

    #[test]
    fn fits_the_monitor() {
        let small = Screen { x: 0, y: 0, width: 1366, height: 768, scale: 1.25 };
        let p = place(None, &[small]).unwrap();
        assert!(p.x == 0 && p.y >= 0 && p.width * 1.25 <= 1366.1 && p.height * 1.25 <= 768.1, "{p:?}");
        let huge = Place { x: 0, y: 0, width: 9000.0, height: 20.0 };
        let p = place(Some(huge), &[MAIN]).unwrap();
        assert_eq!((p.width, p.height), (1920.0, 600.0));
    }

    /// Shows a notification for a moment: run by hand, on a desktop.
    #[cfg(windows)]
    #[test]
    #[ignore = "shows an icon and a notification"]
    fn notification_on_this_desktop() {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let mut el = EventLoopBuilder::<Ev>::with_user_event().with_any_thread(true).build();
        let tray = Tray::new(&el.create_proxy()).expect("an icon");
        assert!(tray.balloon.as_ref().expect("the icon's number").show("Ambar", "Test"));
        let begin = Instant::now();
        el.run_return(|_, _, flow| {
            *flow = ControlFlow::WaitUntil(begin + Duration::from_secs(2));
            if begin.elapsed() > Duration::from_secs(2) {
                *flow = ControlFlow::Exit;
            }
        });
    }

    #[test]
    fn icon_for_the_notification_area() {
        let (rgba, n) = ico_image(32).unwrap();
        assert_eq!((rgba.len(), n), (32 * 32 * 4, 32));
        assert_eq!(rgba[3], 0, "rounded corner");
        let middle = &rgba[(3 * 32 + 16) * 4..][..4];
        assert_eq!(middle, [0x2a, 0x25, 0x20, 0xff], "the dark tile");
    }
}
