# istmo-app-actions

The actions of an app for launchers, scripts, assistants and AI agents, with
the person in control. An app declares them once, as a Rust trait:

```rust
#[app_actions]
pub trait NoteActions {
    /// Returns the text of one note, as Markdown.
    #[action(title = "Read a note", title(es = "Leer una nota"), effect = "read")]
    async fn read_note(
        &self,
        input: ReadNote,
        context: ActionContext,
    ) -> Result<NoteText, ActionError>;
}
```

| Where | How they arrive |
| --- | --- |
| Linux | [App Actions](interfaces/) over D-Bus, through its broker |
| Linux, macOS, Windows | the command line: `<app> actions list`, `describe`, `run` |
| Android 16 | `AppFunctions`, for the assistants that the system lets in |
| iOS 16 | App Intents, for Siri, Shortcuts and Spotlight |

## What to know

- **Effects.** `read`, `change` or `destroy`. Without `effect` an action
  counts as `destroy`, and the person is asked before each run.
- **Parts of the app.** `ActionContext::request_access` asks the person which
  document a client may use. The broker asks and remembers; without a broker
  the app does, through its `Asker`. `ActionContext::grants` says what is
  allowed already, so a search returns only that.
- **Without a window.** `<app> --actions` serves until nothing runs for a
  while. A window that opens takes its place before it reads the data of the
  app, so two processes never have it at once: call `AppActions::serve` first.
- **The command line** talks to the process that has the data, or runs the
  action itself when there is none. It never asks in the terminal: what needs
  an answer is refused unless the app has a window, and the answer is not
  remembered, since any program can give itself any name. With a broker it
  goes through it. Without one, `Builder::open_command_line` lets the person
  open it to every program of theirs.
- **Runs are threads.** An action may block. At most 16 run at once.

- **Phones know the actions when the app is built.** Those that a plugin of
  the app adds later go through two fixed ones, `list-more-actions` and
  `run-more-action`. The app hosts `SystemActions`. Neither phone has run it
  yet: the code is compiled against the Android 16 SDK and against stubs of
  App Intents.

`interfaces/` has the three D-Bus interfaces, copied from the specification. The
tests compare what the crate serves with them.
