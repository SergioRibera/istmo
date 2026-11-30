//! Windows checklist of the notifications backend, for a real desktop.
//!
//! `notif_win_probe` runs the interactive checks and writes
//! `notif_win_probe_report.txt` next to the exe; `notif_win_probe cold`
//! schedules a toast and exits (click its button: Windows starts the
//! probe again through the COM activator); `notif_win_probe clean`
//! removes the registration.

#[cfg(not(windows))]
fn main() {
    eprintln!("notif_win_probe runs on Windows only");
}

#[cfg(windows)]
fn main() {
    probe::main();
}

#[cfg(windows)]
mod probe {
    use std::fmt::Write as _;
    use std::io::Write as _;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use istmo_core::Runtime;
    use istmo_notifications::desktop::windows::{WindowsApp, app_args};
    use istmo_notifications::{
        Action, DesktopNotifications, Notification, NotificationResponse, NotificationResponses,
        NotificationsClient, NotificationsHost, Progress, Trigger,
    };

    const AUMID: &str = "dev.istmo.notifprobe";

    struct Report {
        text: String,
        pass: u32,
        fail: u32,
    }

    impl Report {
        fn line(&mut self, status: &str, what: &str, detail: &str) {
            let line = format!("{status:<5} {what}: {detail}");
            println!("{line}");
            let _ = writeln!(self.text, "{line}");
            match status {
                "PASS" => self.pass += 1,
                "FAIL" => self.fail += 1,
                _ => {}
            }
        }

        fn check<T: std::fmt::Debug, E: std::fmt::Debug>(
            &mut self,
            what: &str,
            result: &Result<T, E>,
        ) -> bool {
            match result {
                Ok(value) => self.line("PASS", what, &format!("{value:?}")),
                Err(err) => self.line("FAIL", what, &format!("{err:?}")),
            }
            result.is_ok()
        }

        fn save(&self) {
            let path = std::env::current_exe()
                .ok()
                .and_then(|exe| {
                    exe.parent()
                        .map(|dir| dir.join("notif_win_probe_report.txt"))
                })
                .unwrap_or_else(|| "notif_win_probe_report.txt".into());
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut file| file.write_all(self.text.as_bytes()));
            match written {
                Ok(()) => println!("report: {}", path.display()),
                Err(err) => println!("report not written: {err}"),
            }
        }
    }

    fn ask(prompt: &str) {
        println!("\n>>> {prompt}");
    }

    fn wait_response(
        stream: &istmo_notifications::NotificationResponseStream,
        secs: u64,
    ) -> Option<NotificationResponse> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            if let Some(Ok(response)) = stream.try_recv() {
                return Some(response);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    fn n(id: &str, title: &str) -> Notification {
        Notification::new(id, title).expect("valid id")
    }

    fn now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }

    /// Scheduled toasts of the probe with `tag` (a system snooze may
    /// wait there): `(id, delivery time as Unix ms)`.
    fn scheduled_copies(tag: &str) -> Result<Vec<(String, i64)>, String> {
        use windows::UI::Notifications::ToastNotificationManager;
        use windows_core::HSTRING;
        const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))
            .map_err(|e| e.to_string())?;
        let scheduled = notifier
            .GetScheduledToastNotifications()
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for toast in &scheduled {
            if toast.Tag().is_ok_and(|t| t == *tag) {
                let id = toast.Id().map(|id| id.to_string()).unwrap_or_default();
                let at = toast
                    .DeliveryTime()
                    .map_or(0, |at| (at.UniversalTime - UNIX_EPOCH_TICKS) / 10_000);
                out.push((id, at));
            }
        }
        Ok(out)
    }

    fn in_history(client: &NotificationsClient, id: &str) -> Result<bool, String> {
        pollster::block_on(client.delivered())
            .map(|list| list.iter().any(|d| d.id.value == id))
            .map_err(|e| format!("{e:?}"))
    }

    /// Polls up to `secs` for a snoozed copy of `tag` waiting in the
    /// schedule, or for the toast leaving the notification center.
    fn wait_snoozed(
        report: &mut Report,
        client: &NotificationsClient,
        tag: &str,
        secs: u64,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(1));
            let copies = scheduled_copies(tag);
            if copies.as_ref().is_ok_and(|c| !c.is_empty()) {
                report.line(
                    "INFO",
                    "snoozed copy listed by GetScheduledToastNotifications",
                    &format!("{copies:?} now={}", now_ms()),
                );
                return true;
            }
            if in_history(client, tag) == Ok(false) {
                report.line(
                    "INFO",
                    "snoozed toast left the history; no scheduled copy listed",
                    &format!("{copies:?}"),
                );
                return true;
            }
        }
        report.line(
            "FAIL",
            "snooze",
            &format!("{tag}: not snoozed within {secs} s"),
        );
        false
    }

    /// System snooze: Windows snoozes by itself, the app hears nothing,
    /// and a cancel drops a snoozed copy.
    fn snooze_checks(
        report: &mut Report,
        client: &NotificationsClient,
        host: &DesktopNotifications,
        responses: &istmo_notifications::NotificationResponseStream,
    ) {
        use istmo_notifications::Notifications as _;
        let events = host.events();
        while events.try_recv().is_ok() {}
        while responses.try_recv().is_some() {}

        let toast = n("probe.snooze", "Snooze test")
            .with_body("Pick '1 minute' and press Snooze")
            .with_action(Action::snooze("s1", "1 minute", Duration::from_secs(60)).expect("id"))
            .with_action(Action::snooze("s2", "2 minutes", Duration::from_secs(120)).expect("id"));
        report.check(
            "show system snooze (1 / 2 minutes)",
            &pollster::block_on(client.show_checked(toast)),
        );
        ask(
            "In 'Snooze test': is there a list with '1 minute' / '2 minutes' and a 'Snooze' button in Windows' own wording? Pick '1 minute' and press Snooze (60 s).",
        );
        let snoozed = wait_snoozed(report, client, "probe.snooze", 60);
        std::thread::sleep(Duration::from_secs(2));
        let seen: Vec<_> = events.try_iter().collect();
        report.line(
            "INFO",
            "events after the system snooze (expected: none, or a Dismissed)",
            &format!("{seen:?}"),
        );
        match responses.try_recv() {
            None => report.line("PASS", "system snooze activates no response", ""),
            Some(r) => report.line(
                "FAIL",
                "system snooze activates no response",
                &format!("{r:?}"),
            ),
        }
        if snoozed {
            ask(
                "Wait ~75 s: 'Snooze test' must pop up again ONCE, about 1 minute after you pressed Snooze.",
            );
            std::thread::sleep(Duration::from_secs(75));
            match in_history(client, "probe.snooze") {
                Ok(true) => report.line("PASS", "snoozed toast is back in the history", ""),
                other => report.line(
                    "FAIL",
                    "snoozed toast is back in the history",
                    &format!("{other:?} copies={:?}", scheduled_copies("probe.snooze")),
                ),
            }
            let back: Vec<_> = events.try_iter().collect();
            report.line("INFO", "events while snoozed", &format!("{back:?}"));
        }
        report.check(
            "cancel snooze test",
            &pollster::block_on(client.cancel(n("probe.snooze", "x").id)),
        );

        let toast = n("probe.snooze.cancel", "Snooze then cancel")
            .with_body("Press Snooze; the app cancels it and it must NOT come back")
            .with_action(Action::snooze("s1", "1 minute", Duration::from_secs(60)).expect("id"));
        report.check(
            "show snooze-then-cancel",
            &pollster::block_on(client.show_checked(toast)),
        );
        ask("In 'Snooze then cancel': press Snooze (60 s).");
        if wait_snoozed(report, client, "probe.snooze.cancel", 60) {
            report.check(
                "cancel while snoozed",
                &pollster::block_on(client.cancel(n("probe.snooze.cancel", "x").id)),
            );
            match scheduled_copies("probe.snooze.cancel") {
                Ok(copies) if copies.is_empty() => {
                    report.line("PASS", "no snoozed copy left after cancel", "");
                }
                other => report.line(
                    "FAIL",
                    "no snoozed copy left after cancel",
                    &format!("{other:?}"),
                ),
            }
            ask("Wait ~75 s: 'Snooze then cancel' must NOT pop up again.");
            std::thread::sleep(Duration::from_secs(75));
            match in_history(client, "probe.snooze.cancel") {
                Ok(false) => report.line("PASS", "cancelled snooze did not come back", ""),
                other => report.line(
                    "FAIL",
                    "cancelled snooze did not come back",
                    &format!("{other:?}"),
                ),
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "the checklist, top to bottom")]
    pub(super) fn main() {
        let mode = app_args()
            .first()
            .and_then(|arg| arg.to_str().map(str::to_owned));
        let app =
            WindowsApp::new(AUMID, "istmo notifications probe").with_icon_background(0xFF2B_6CB0);
        let mut report = Report {
            text: String::new(),
            pass: 0,
            fail: 0,
        };
        let _ = writeln!(
            report.text,
            "== notif_win_probe {} args={:?}",
            env!("CARGO_PKG_VERSION"),
            std::env::args().collect::<Vec<_>>()
        );
        if mode.as_deref() == Some("clean") {
            let removed = DesktopNotifications::unregister(&app);
            report.check("unregister", &removed);
            report.save();
            return;
        }
        let installed = DesktopNotifications::install(&app);
        if !report.check("install", &installed) {
            report.save();
            return;
        }
        let host = DesktopNotifications::default();
        let rt: Arc<Runtime> = Runtime::mock()
            .host(NotificationsHost::new(host.clone()))
            .runtime;
        host.attach(&rt);
        let client = NotificationsClient::from_runtime(&rt).expect("client");
        let responses = NotificationResponses::from_runtime(&rt)
            .expect("responses")
            .stream();

        if installed.as_ref().is_ok_and(|i| i.launched_by_notification) {
            report.line("INFO", "cold start", "started by the COM activator");
            match wait_response(&responses, 30) {
                Some(r) if r.launched_app => {
                    report.line("PASS", "cold activation", &format!("{r:?}"));
                }
                Some(r) => report.line(
                    "FAIL",
                    "cold activation (launched_app false)",
                    &format!("{r:?}"),
                ),
                None => report.line("FAIL", "cold activation", "no response within 30 s"),
            }
            report.save();
            return;
        }

        report.check("capabilities", &pollster::block_on(client.capabilities()));
        report.check("permission", &pollster::block_on(client.permission()));

        if mode.as_deref() == Some("cold") {
            let toast = n("probe.cold", "Cold start test")
                .with_body("Click Open now (the probe is closed)")
                .with_action(Action::button("open", "Open").expect("id"));
            let scheduled = pollster::block_on(
                client.schedule_checked(toast, Trigger::after(Duration::from_secs(15))),
            );
            report.check("schedule cold toast (15 s)", &scheduled);
            ask(
                "Close nothing: the probe exits now. In 15 s a toast appears: click 'Open'. The probe starts again and appends to the report.",
            );
            report.save();
            return;
        }

        let shown = pollster::block_on(
            client.show_checked(n("probe.plain", "Plain toast").with_body("Body line")),
        );
        report.check("show plain", &shown);

        let progress = n("probe.progress", "Downloading report.pdf")
            .with_status_text("Downloading...")
            .with_progress(Progress::fraction(0.0).with_label("report.pdf"));
        if let Ok(live) = pollster::block_on(client.show_live(progress))
            .inspect_err(|err| report.line("FAIL", "progress show", &format!("{err:?}")))
        {
            for step in 1..=20u8 {
                live.progress(f32::from(step) / 20.0);
                std::thread::sleep(Duration::from_millis(150));
            }
            let finished = pollster::block_on(
                live.finish(n("probe.progress", "Download done").with_body("report.pdf")),
            );
            report.check("progress updates + finish", &finished);
            ask(
                "Did the bar fill in place WITHOUT popping up again for every step? Note it in the report (y/n).",
            );
        }

        let buttons = n("probe.reply", "Reply test")
            .with_body("Type something and press Send, or pick a choice")
            .with_user_data("user-data-42")
            .with_url("istmo-probe://reply")
            .with_action(Action::reply("reply", "Send").expect("id"))
            .with_action(Action::select("mood", "Mood", ["Good", "Bad"]).expect("id"))
            .with_action(Action::button("later", "Later").expect("id").background());
        report.check(
            "show reply + selection + background button",
            &pollster::block_on(client.show_checked(buttons)),
        );
        ask("In the toast: type a reply and press Send (60 s).");
        match wait_response(&responses, 60) {
            Some(r) => report.line(
                if r.reply.is_some() { "PASS" } else { "WARN" },
                "reply response",
                &format!("{r:?}"),
            ),
            None => report.line("FAIL", "reply response", "none within 60 s"),
        }

        snooze_checks(&mut report, &client, &host, &responses);

        let delivered = pollster::block_on(client.delivered());
        let listed = delivered
            .as_ref()
            .map(|list| list.iter().map(|d| d.id.value.clone()).collect::<Vec<_>>());
        report.check("delivered (history)", &listed);

        let scheduled = pollster::block_on(client.schedule_checked(
            n("probe.scheduled", "Scheduled toast").with_body("Due 20 s after scheduling"),
            Trigger::after(Duration::from_secs(20)),
        ));
        report.check("schedule (20 s)", &scheduled);
        report.check("pending", &pollster::block_on(client.pending()));
        ask("Wait ~25 s: exactly ONE 'Scheduled toast' should pop up (not two).");
        std::thread::sleep(Duration::from_secs(25));

        report.check(
            "cancel plain",
            &pollster::block_on(client.cancel(n("probe.plain", "x").id)),
        );
        let after = pollster::block_on(client.delivered())
            .map(|list| list.iter().any(|d| d.id.value == "probe.plain"));
        match after {
            Ok(false) => report.line("PASS", "cancel removed it from the history", ""),
            other => report.line(
                "FAIL",
                "cancel removed it from the history",
                &format!("{other:?}"),
            ),
        }
        let repeat = pollster::block_on(client.schedule_checked(
            n("probe.repeat", "Repeating toast").with_body("Every 20 s"),
            Trigger::every(Duration::from_secs(20)),
        ));
        report.check("schedule repeat (every 20 s)", &repeat);
        ask(
            "Wait ~45 s: 'Repeating toast' should pop up TWICE, once per occurrence (not four times).",
        );
        std::thread::sleep(Duration::from_secs(45));
        report.check(
            "cancel repeat",
            &pollster::block_on(client.cancel(n("probe.repeat", "x").id)),
        );

        for id in ["probe.all.1", "probe.all.2"] {
            report.check(
                "show for cancel_all",
                &pollster::block_on(client.show_checked(n(id, "Cancel all test"))),
            );
        }
        report.check("cancel_all", &pollster::block_on(client.cancel_all()));
        match pollster::block_on(client.delivered()) {
            Ok(list) if list.is_empty() => {
                report.line("PASS", "cancel_all emptied the history", "");
            }
            other => report.line(
                "FAIL",
                "cancel_all emptied the history",
                &format!("{other:?}"),
            ),
        }

        match DesktopNotifications::revoke_activator() {
            Ok(true) => report.line("PASS", "revoke activator", ""),
            other => report.line("FAIL", "revoke activator", &format!("{other:?}")),
        }

        report.check(
            "open settings",
            &pollster::block_on(client.open_settings(None)),
        );

        let _ = writeln!(report.text, "== PASS {} FAIL {}", report.pass, report.fail);
        println!("\nPASS {}  FAIL {}", report.pass, report.fail);
        report.save();
    }
}
