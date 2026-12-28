# `istmo-app-actions`

An app declares its actions once, in Rust. The system, a launcher or an AI
agent finds and runs them, with the app open or closed.

Status: proposal, nothing implemented. NotIn Plus is the first consumer.

## What each platform gives

| Platform | Surface | Who can call | Catalog |
|---|---|---|---|
| Linux | App Actions spec (`io.github.app_actions`) | Any client the person allows | Static file, plus dynamic |
| Every desktop | The app's own command line | Any program of the user | Static, plus dynamic |
| Android 16+ | AppFunctions | Assistants the system authorises | Fixed at build |
| iOS 16+ | App Intents (Siri, Shortcuts) | The system | Fixed at build |
| Windows | App Actions on Windows | The system | Needs package identity: not planned |
| macOS | App Intents | The system | Needs Swift in the host: later |

The plugin implements the Linux spec from its text and its XML only. It does
not depend on the crate of the spec's repository. A test compares the served
introspection with the vendored XML.

## Declaring actions

Android and Apple read the catalog from files made at build time, so the
build script must know it. `istmo-build` already parses `#[plugin]` traits
with `syn`; actions use the same path.

```rust
#[istmo::app_actions]
pub trait NoteActions {
    /// Returns the text of a note as Markdown.
    #[action(title = "Read a note", title(es = "Leer una nota"), effect = "read")]
    async fn read_note(&self, input: ReadNote, ctx: ActionContext) -> Result<NoteText, ActionError>;
}
```

- The method name in kebab case is the action id. Its doc comment is the
  description.
- Input and output are `#[istmo::message]` structs. Allowed fields: text,
  integers, floats, booleans, unit enums, `Option`, `Vec`, `ActionFile`.
  Anything else fails the build: it has no equivalent on every platform.
- A missing `effect` means `destroy`, as in the spec.
- `ActionContext` carries the client, the cancel token, progress, the
  activation token and access requests.

| Output | Made by |
|---|---|
| `<app-id>.json` manifest, D-Bus service file | `istmo-build`, installed by the packager |
| Kotlin AppFunctions | `istmo-build` |
| Swift App Intents | `istmo-build` |
| JSON schemas and argument decoding | the macro |

### Actions known only at run time

Android's `registerAppFunction` only attaches code to a function the XML
already declares, and no Apple API was found that registers an intent at run
time. Actions of plugins loaded at run time therefore go through fixed ones:

- `list-plugin-actions`: id, title and schema of each.
- `run-plugin-action`: which one, and its arguments as JSON text.

On Apple the first is the `EntityQuery` of the second's parameter, so
Shortcuts lists them. On Linux and the command line they are real actions.

## Changes to the spec

They go to the spec and its reference broker first, so that the plugin is
built against them.

### 1. Base file plus dynamic actions

A manifest file may have `"dynamic": true`. The broker then also calls
`GetManifest` once the app is allowed and adds the actions it does not know.
On a repeated id the file wins. An older broker ignores the field and shows
the base actions.

### 2. Who is calling

`Invoke` gains the option `client-id` (`s`). The broker sets it, and MUST drop
one sent by a client. It is opaque, and MUST stay the same when the program
is updated.

This also fixes a fault of today's broker: it remembers "do not ask again"
under the path of the program. On NixOS that path changes with each update,
so the answers are lost.

The id tells honest programs apart. It does not stop a process of the same
user from posing as another, which section 7 of the spec already says.

### 3. Access to part of an app

The broker does not know what a document is, and the app should not draw
permission dialogs of its own. So the app says what it needs, the broker asks
and remembers, and the app enforces.

New methods of `Broker1`, called by the provider while an invocation runs:

| Method | Signature |
|---|---|
| `RequestAccess` | `(s invocation, a(sss) offers, a{sv} options) → (as granted)` |
| `ListAccess` | `(s invocation) → (a(ss) granted)` |
| `AddAccess` | `(s invocation, a(ss) created)` |

- An offer is a resource id, `read` or `change`, and a title. `change`
  includes `read`. Resource ids are opaque to the broker.
- Offers go from narrow to wide: this note, its notebook, everything. The
  person picks one, or refuses. The app decides what a wide one contains.
- With the option `multiple` (`b`) the person may pick several, for a client
  that looks for something it cannot name.
- An empty answer is a refusal. The app answers `Error.Denied` and MUST NOT
  name what was not granted.
- The person chooses between once and always. The broker keeps "always" in
  the permission store, by app and `client-id`, where settings can show it.
- `AddAccess` is for what the invocation itself created.
- The broker MUST refuse a sender that does not own the bus name of the app
  running that invocation, and an invocation that has ended.
- `Cancel` closes the question.

The dialog can be the one the broker uses today: the portal's `Access` dialog
takes `choices` with several options. How GNOME, KDE and GTK draw them has to
be checked.

With an older broker the call fails with `UnknownMethod`, and the app asks
with a window of its own.

## Running without a window

`<app> --actions` starts the runtime and the actions, and no UI. The D-Bus
service file runs it.

| State | What happens |
|---|---|
| Window open | It owns the bus name. The broker reaches it directly |
| Nothing runs | D-Bus starts `<app> --actions`, which ends after a minute without work |
| The person opens the app meanwhile | The new process queues for the bus name and asks for a handover over `LocalEndpoint`. The old one stops taking calls, finishes, saves and leaves |

Queueing for the name before the handover leaves no gap in which D-Bus could
start a third process. A call still running after five seconds is cancelled.

Both modes need the single-instance endpoint, so that two processes never
write the same data. `DocumentsPublisher` owns that endpoint today and has to
offer the handover.

The bus name is shared with `istmo-notifications`: both serve on one
connection, and the name is taken after everything is served.

## Command line

```
<app> actions list
<app> actions describe read-note
<app> actions run read-note '{"note":"…"}'
```

1. On Linux with a broker, it is a client of the broker.
2. Otherwise, with an instance running, it calls it over `LocalEndpoint`.
3. Otherwise it runs the action in its own process.

In 2 and 3 there is no broker, so the app asks in a window and keeps the
answers itself, on this device only. It never asks on the terminal: an agent
that runs the command could answer its own question.

A Windows build with `windows_subsystem = "windows"` has no console output by
itself. It has to attach to the console of its parent.

## NotIn Plus

### Actions

| First | Then |
|---|---|
| `search`, `read-note`, `create-note`, `append-to-note`, `open`, `request-access` | `edit-note`, `move`, `tag`, `link`, `trash`, `read-canvas` (PNG and its text), `export`, `import`, plugin actions |

`trash` is `change`, since it can be undone. Emptying the trash, sharing and
pairing are not offered.

### Rules

- `search` returns only what the client may read: a title already tells
  something. `request-access` takes a query and lets the person pick among
  what fits. The client learns only what was picked.
- A note that may be read does not open the notes it quotes.
- What a client creates is granted to it.
- An edit goes to the live copy when the document is open (`open_docs`,
  `active_boards`), and to the stored one otherwise. Both through Loro.
- Without a window there is no undo stack. The version before a client's
  first edit is kept, and the app offers to go back to it.
- The question says so when a document is shared: the edit reaches others.

### Sync without a window

It is possible: `sync.rs` runs on a thread of its own and reads the library
through the shared handle. Only `AppShell` calling `sync::start()` ties it to
the UI. What has to change:

1. `LibraryGate` checks the stored format before anything opens the library.
   The headless start needs the same check, and refuses to run when the
   person has to decide.
2. `session_end::announce` writes to disk and asks again at the next start.
   `announce_unshared` only stays in memory, so without a window the notice
   would be lost. It has to be stored too.
3. Pairing and requests to join wait for a window.
4. It ends once the documents it changed are no longer `Pending`, or after two
   minutes. With no other device in reach, they go out the next time.
5. On the way out, in this order: deferred writes, index, `sync::stop()`.

Sync starts only after an action that changes something, or when the person
turns on "keep in sync". Reading one note should not open the network.

## Order of work

1. **istmo:** zbus 6 everywhere (done). zbus 6 has no blocking API: the bus
   thread that notifications had is now the `istmo-bus` crate.
2. **Spec and broker:** the three changes above, with tests.
3. **istmo:** this plugin on Linux, the command line, the handover.
4. **NotIn Plus:** headless start, a layer of commands without UI, the first
   six actions, sync.
5. **NotIn Plus:** the other actions, and those of plugins. Then the spec is
   proposed to freedesktop with two real apps behind it.
6. **Android**, then **iOS**.

## As built

- The macros are in `istmo-macros`; the manifest comes from `istmo-build`,
  which reads the same source. The table is `[app.actions]`.
- The process with the window and the one without it meet at an endpoint of
  the plugin, `<app id>.actions`. The one of `DocumentsPublisher` stays as it
  was: a process without a window never takes files.
- Each run has a thread, at most 16 at once, so an action may block.
- Without an id from the broker the app remembers no answer. That includes the
  command line, which the person may open to every program instead.
- JSON is `serde_json` without derives.

- Phones have one contract, `istmo.app_actions`, with one method that takes and
  returns a JSON text. The native code needs no generated types, and a change
  of the actions touches only the declarations.
- Android uses the platform API and not Jetpack's, which asks for a newer
  Gradle plugin, Kotlin and KSP. `istmo-build` writes the metadata that KSP
  would. An assistant is told apart by its package and its certificate.
- iOS gets one Swift type for each action, because Xcode reads the source.
- `Implements=` and the D-Bus service file come from `info.extraFiles` of
  nix-bundle-app.

## Open

- NotIn Plus builds an APK with it, but nothing ran on a phone: whether Android indexes metadata that KSP did not
  make, and whether Xcode reads the generated intents.
- Whether `adb` can run a function, to test from a computer.
- Flatpak exports no folder for manifests, so the broker asks the app for its
  own. Its D-Bus service file has to be in `/app/share/dbus-1/services`.
