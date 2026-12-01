use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use istmo_tray::{Animation, CheckState, Icon, Menu, MenuSource, Tray, TrayError, TrayHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Act {
    Clock,
    ShowTitle,
    Mode(Mode),
    Reset,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    Static,
    Spinner,
    Battery,
}

/// What the menu shows, rendered again on every change.
struct Ui {
    clock: String,
    show_title: bool,
    mode: Mode,
}

impl Ui {
    fn menu(&self) -> impl MenuSource<Action = Act> + use<> {
        Menu::new()
            .header("istmo-tray demo")
            .item(Act::Clock, self.clock.clone())
            .disabled()
            .check(
                Act::ShowTitle,
                "Show the clock as the &title",
                self.show_title,
            )
            .separator()
            .submenu("&Icon", |m| {
                let modes = [
                    (Mode::Static, "&Static"),
                    (Mode::Spinner, "S&pinner"),
                    (Mode::Battery, "&Battery"),
                ];
                m.each(modes, |m, (mode, label)| {
                    m.radio(Act::Mode(mode), label, self.mode == mode)
                })
            })
            .item(Act::Reset, "&Reset")
            .subtitle("Back to the static icon")
            .separator()
            .item(Act::Quit, "&Quit")
            .shortcut("CmdOrCtrl+Q")
    }
}

struct Icons {
    still: Icon,
    spinner: Animation,
    battery: Vec<Icon>,
}

fn svg(body: &str) -> Result<Icon, TrayError> {
    let svg =
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32">{body}</svg>"#);
    Ok(Icon::svg(svg)?.template())
}

impl Icons {
    fn new() -> Result<Self, TrayError> {
        let still = svg(
            r##"<circle cx="16" cy="16" r="12" fill="#3b82f6"/><circle cx="16" cy="16" r="5" fill="#fff"/>"##,
        )?;
        let frames = (0..8)
            .map(|step| {
                let angle = step * 45;
                svg(&format!(
                    r##"<g transform="rotate({angle} 16 16)"><circle cx="16" cy="16" r="11" fill="none" stroke="#94a3b8" stroke-width="4"/><path d="M16 5 A11 11 0 0 1 27 16" fill="none" stroke="#3b82f6" stroke-width="4" stroke-linecap="round"/></g>"##
                ))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let battery = (0..=4)
            .map(|level| {
                let width = level * 5;
                let colour = if level <= 1 { "#ef4444" } else { "#22c55e" };
                svg(&format!(
                    r##"<rect x="3" y="9" width="24" height="14" rx="2" fill="none" stroke="#64748b" stroke-width="2"/><rect x="27" y="13" width="3" height="6" fill="#64748b"/><rect x="5" y="11" width="{width}" height="10" fill="{colour}"/>"##
                ))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            still,
            spinner: Animation::uniform(frames, Duration::from_millis(90)),
            battery,
        })
    }
}

fn clock() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let day = secs % 86_400;
    format!(
        "UTC {:02}:{:02}:{:02}",
        day / 3600,
        day % 3600 / 60,
        day % 60
    )
}

/// Runs `change` on the state, holding the lock only that long.
fn with_ui<R>(ui: &Mutex<Ui>, change: impl FnOnce(&mut Ui) -> R) -> R {
    change(&mut ui.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Applies a click to the state and the tray.
fn on_click(
    action: Act,
    tray: &TrayHandle<Act>,
    ui: &Mutex<Ui>,
    icons: &Icons,
) -> Result<(), TrayError> {
    match action {
        Act::Quit => istmo_tray::quit(),
        Act::ShowTitle => {
            let on = tray.check_state(&Act::ShowTitle) == Some(CheckState::On);
            with_ui(ui, |ui| ui.show_title = on);
            if !on {
                tray.clear_title()?;
            }
        }
        Act::Mode(mode) => {
            with_ui(ui, |ui| ui.mode = mode);
            match mode {
                Mode::Static => tray.set_icon(&icons.still)?,
                Mode::Spinner => tray.set_icon(icons.spinner.clone())?,
                Mode::Battery => tray.set_icon(&icons.battery[0])?,
            }
        }
        Act::Reset => {
            let menu = with_ui(ui, |ui| {
                ui.mode = Mode::Static;
                ui.show_title = false;
                ui.menu()
            });
            tray.clear_title()?;
            tray.set_icon(&icons.still)?;
            tray.set_menu(menu)?;
        }
        Act::Clock => {}
    }
    Ok(())
}

pub(super) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let caps = istmo_tray::capabilities();
    println!(
        "backend {:?}, host {:?}, radio {:?}, title {:?}",
        caps.backend, caps.host, caps.menu.radio, caps.title
    );

    let icons = Arc::new(Icons::new()?);
    let ui = Arc::new(Mutex::new(Ui {
        clock: clock(),
        show_title: false,
        mode: Mode::Static,
    }));

    let menu = with_ui(&ui, |ui| ui.menu());
    let tray = Tray::builder()
        .id("istmo-tray-demo")
        .icon(&icons.still)
        .tooltip("istmo-tray demo")
        .menu(menu)
        .on_event(|event, _| println!("{event:?}"))
        .on_menu({
            let (ui, icons) = (Arc::clone(&ui), Arc::clone(&icons));
            move |action, tray| {
                if let Err(err) = on_click(*action, tray, &ui, &icons) {
                    eprintln!("tray: {err}");
                }
            }
        })
        .build()?;

    // The clock: one label patch a second, never a whole menu.
    let ticker = {
        let (tray, ui, icons) = (tray.handle(), Arc::clone(&ui), Arc::clone(&icons));
        std::thread::spawn(move || {
            let mut tick = 0usize;
            while tray.is_alive() {
                std::thread::sleep(Duration::from_secs(1));
                let now = clock();
                let (show_title, mode) = with_ui(&ui, |ui| {
                    ui.clock.clone_from(&now);
                    (ui.show_title, ui.mode)
                });
                let _ = tray.edit(|e| {
                    e.label(&Act::Clock, &now);
                });
                if show_title {
                    let _ = tray.set_title(&now);
                }
                if mode == Mode::Battery {
                    tick += 1;
                    let _ = tray.set_icon(&icons.battery[tick % icons.battery.len()]);
                }
            }
        })
    };

    istmo_tray::run_event_loop();
    drop(tray);
    let _ = ticker.join();
    Ok(())
}
