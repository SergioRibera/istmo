//! The `LaunchAgent` property list (`~/Library/LaunchAgents/<label>.plist`)
//! used where `SMAppService` is not available.
//!
//! Only the shape this plugin writes is read back: the strings of the
//! `ProgramArguments` array.

use crate::desktop::LaunchCommand;
use crate::{KeepAlive, SUPERVISED_ENV};

/// The plist for `label` running `command` at login.
pub(crate) fn render(label: &str, command: &LaunchCommand) -> Option<String> {
    render_with(label, command, None)
}

/// The keep-alive plist: `command` at login and again after it exits,
/// [`KeepAlive::Always`] for as long as `flag` exists (launchd's
/// `PathState`, so removing the file ends the restarts of a job that is
/// still loaded), [`KeepAlive::OnFailure`] after an unsuccessful exit.
pub(crate) fn render_keep_alive(
    label: &str,
    command: &LaunchCommand,
    keep_alive: KeepAlive,
    flag: &str,
) -> Option<String> {
    let mut section = String::from("\t<key>KeepAlive</key>\n\t<dict>\n");
    match keep_alive {
        KeepAlive::Off => return render(label, command),
        KeepAlive::Always => {
            section.push_str("\t\t<key>PathState</key>\n\t\t<dict>\n\t\t\t<key>");
            escape(flag, &mut section);
            section.push_str("</key>\n\t\t\t<true/>\n\t\t</dict>\n");
        }
        KeepAlive::OnFailure => {
            section.push_str("\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n");
        }
    }
    section.push_str("\t</dict>\n\t<key>ThrottleInterval</key>\n\t<integer>2</integer>\n");
    section.push_str("\t<key>EnvironmentVariables</key>\n\t<dict>\n\t\t<key>");
    section.push_str(SUPERVISED_ENV);
    section.push_str("</key>\n\t\t<string>1</string>\n\t</dict>\n");
    render_with(label, command, Some(&section))
}

/// The policy of a plist [`render_keep_alive`] wrote.
pub(crate) fn keep_alive(text: &str) -> KeepAlive {
    let Some((_, section)) = text.split_once("<key>KeepAlive</key>") else {
        return KeepAlive::Off;
    };
    if section.contains("<key>PathState</key>") {
        KeepAlive::Always
    } else if section.contains("<key>SuccessfulExit</key>") {
        KeepAlive::OnFailure
    } else {
        KeepAlive::Off
    }
}

fn render_with(label: &str, command: &LaunchCommand, extra: Option<&str>) -> Option<String> {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n\t<string>",
    );
    escape(label, &mut out);
    out.push_str("</string>\n\t<key>ProgramArguments</key>\n\t<array>\n");
    for arg in
        std::iter::once(command.program.to_str()?).chain(command.args.iter().map(String::as_str))
    {
        out.push_str("\t\t<string>");
        escape(arg, &mut out);
        out.push_str("</string>\n");
    }
    out.push_str(
        "\t</array>\n\t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>ProcessType</key>\n\t<string>Interactive</string>\n",
    );
    if let Some(extra) = extra {
        out.push_str(extra);
    }
    out.push_str("</dict>\n</plist>\n");
    Some(out)
}

/// The `ProgramArguments` strings, `None` when the array is missing.
pub(crate) fn program_arguments(text: &str) -> Option<Vec<String>> {
    let after_key = text.split_once("<key>ProgramArguments</key>")?.1;
    let array = after_key.trim_start().strip_prefix("<array>")?;
    let array = array.split_once("</array>")?.0;
    let mut args = Vec::new();
    let mut rest = array;
    while let Some((_, after)) = rest.split_once("<string>") {
        let (value, tail) = after.split_once("</string>")?;
        args.push(unescape(value));
        rest = tail;
    }
    Some(args)
}

fn escape(raw: &str, out: &mut String) {
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

fn unescape(raw: &str) -> String {
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn arguments_round_trip() {
        let command = LaunchCommand {
            program: PathBuf::from("/Applications/Notes & Co.app/Contents/MacOS/notes"),
            args: vec!["--autostart".to_owned(), "<x>".to_owned()],
        };
        let text = render("com.example.notes.istmo-autostart", &command).unwrap();
        assert!(text.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(text.contains("<string>Interactive</string>"));
        assert_eq!(
            program_arguments(&text).unwrap(),
            [
                "/Applications/Notes & Co.app/Contents/MacOS/notes",
                "--autostart",
                "<x>"
            ]
        );
    }

    #[test]
    fn keep_alive_plists_name_their_policy() {
        let command = LaunchCommand {
            program: PathBuf::from("/Applications/Notes.app/Contents/MacOS/notes"),
            args: vec!["--autostart".to_owned()],
        };
        let always = render_keep_alive(
            "com.example.notes.istmo-keepalive",
            &command,
            KeepAlive::Always,
            "/Users/ana/Library/Application Support/istmo-autostart/a&b.keep-alive",
        )
        .unwrap();
        assert!(always.contains("<key>PathState</key>"));
        assert!(always.contains("istmo-autostart/a&amp;b.keep-alive</key>"));
        assert!(always.contains("<key>ISTMO_AUTOSTART_SUPERVISED</key>\n\t\t<string>1</string>"));
        assert!(always.ends_with("</dict>\n</plist>\n"));
        assert_eq!(keep_alive(&always), KeepAlive::Always);
        assert_eq!(
            program_arguments(&always).unwrap(),
            [
                "/Applications/Notes.app/Contents/MacOS/notes",
                "--autostart"
            ]
        );
        let on_failure = render_keep_alive("l", &command, KeepAlive::OnFailure, "/f").unwrap();
        assert!(on_failure.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert_eq!(keep_alive(&on_failure), KeepAlive::OnFailure);
        assert_eq!(keep_alive(&render("l", &command).unwrap()), KeepAlive::Off);
    }

    #[test]
    fn missing_array_is_none() {
        assert_eq!(program_arguments("<plist><dict></dict></plist>"), None);
    }
}
