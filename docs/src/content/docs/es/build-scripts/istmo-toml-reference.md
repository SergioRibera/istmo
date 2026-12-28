---
title: Referencia de istmo.toml
description: Cada clave, cada default, cada valor válido.
sidebar:
  order: 2
---

Cada crate de plugin y cada crate de app puede tener un `istmo.toml`
junto a su `Cargo.toml`. Todas las secciones son opcionales; un archivo
vacío (o ausente) es válido. El parseo es estricto: una clave
desconocida, un valor del tipo equivocado o un valor inválido hacen
fallar el build (ver [Errores](#errores)).

## Tablas de primer nivel

| Clave                           | Tipo            | Dónde       | Propósito                                            |
| ------------------------------- | --------------- | ----------- | ---------------------------------------------------- |
| `[plugin]` / `[[plugin]]`       | tabla / array   | plugin      | Declara uno o más traits de plugin                   |
| `[[gradle]]`                    | array de tablas | plugin, app | Dependencias Gradle (compartidas por todos los plugins del crate) |
| `[[swift_package]]`             | array de tablas | plugin, app | Paquetes SwiftPM                                     |
| `[[assets]]`                    | array de tablas | plugin, app | Archivos empaquetados con la app                     |
| `[app]`                         | tabla           | app         | Identidad de la app y configuración del codegen Kotlin/Swift |
| `[[remote_override]]`           | array de tablas | app         | Mueve un plugin al (o fuera del) proceso `:remote`   |
| `[min_versions]`                | tabla           | plugin, app | Versiones mínimas del SO (requisitos / piso de la app) |
| `[[windows_manifest_fragment]]` | array de tablas | plugin, app | Entradas del manifest de aplicación de Windows       |
| `[[ios_extension]]`             | array de tablas | plugin      | Fuentes de un target de extensión de iOS ([abajo](#ios_extension-y-appios_extension)) |

Toda tabla puede llevar `features = [...]` para atarla a features de Cargo
del crate ([Activación por features de Cargo](#activación-por-features-de-cargo-features)).

---

## `[plugin]` — forma singular

Úsala cuando un crate aloja exactamente un trait de plugin:

```toml
[plugin]
id                  = "acme.telemetry"
client_type         = "::acme_telemetry::TelemetryClient"
default_deployment  = "local"          # o "remote"
android_package     = "com.acme.telemetry"

[[plugin.gradle]]
group    = "androidx.work"
artifact = "work-runtime-ktx"
version  = "2.9.0"

[[plugin.swift_package]]
url          = "https://github.com/apple/swift-log"
product      = "Logging"
from_version = "1.5.0"
```

### Claves

- **`id`** *(obligatoria, string)* — identificador del plugin, el mismo
  string que el `#[istmo::plugin(name = "…")]` del trait. Sólo letras
  ASCII, dígitos, `.`, `_` y `-`. Convención: `<org>.<nombre>`
  (`istmo.data_store`, `acme.telemetry`).
- **`client_type`** *(opcional, string)* — path del tipo client en Rust
  (`::my_crate::FooClient`); debe parsear como path de Rust y su último
  segmento debe terminar en `Client`. Si está, `emit()` extrae el
  contrato del trait `Foo` de `src/lib.rs` y el auto-wiring agrega el
  client a `istmo::runtime!`. Omítela en crates que sólo llevan tipos
  compartidos o sólo un shim de servicio/background.
- **`default_deployment`** *(opcional, `"local"` \| `"remote"`, default
  `"local"`)* — dónde corre el backend del plugin por defecto. Las apps
  pueden sobrescribirlo con `[[remote_override]]`.
- **`auto_register`** *(opcional, bool, default `true`)* — si `emit()`
  incluye este plugin en el `IstmoPluginRegistry` generado en las
  plataformas donde tiene un backend nativo (fuentes `native/<plataforma>/`
  o `android_backend` / `ios_backend`; un plugin alojado en Rust nunca
  se registra). Ponlo en
  `false` cuando la construcción del backend varía por app (una API key,
  una vista que es de la app) y el autor de la app debe registrar el
  dispatcher a mano. Ver [Auto-registro](/istmo/es/build-scripts/auto-register/).
- **`targets`** *(opcional, array, default todos los targets)* — los
  targets donde corre el plugin, entre `"android"`, `"ios"`, `"desktop"`
  y `"web"`, cada uno una sola vez. La app genera fuentes Kotlin y una
  entrada de registro para el plugin solo si figura `"android"`, Swift
  solo si figura `"ios"`, y grupos de tipos compartidos solo para plugins
  que corren en un target móvil. Un plugin solo de escritorio pone
  `targets = ["desktop"]`. El auto-wiring no cambia.
- **`android_package`** *(opcional, string)* — paquete Kotlin en el que
  la app genera el dispatcher, la interfaz `<T>Backend`, los tipos y los
  codecs de este plugin (un paquete Kotlin con puntos, p. ej.
  `dev.istmo.plugins.share`). Ponle el paquete que declaran tus fuentes
  `native/android/`: así nombran los tipos generados sin imports y
  compilan con cualquier `[app] android_package` que use la app.
  Default: el paquete de codegen de la app (sirve para plugins cuyo
  backend escribe la app).
- **`android_backend`** *(opcional, string)* — clase Kotlin
  completamente calificada que el registry le pasa al dispatcher.
  Default: `<T>BackendImpl` / `<T>FactoryImpl` en `android_package`, o
  si no en el paquete de codegen de la app.
- **`android_backend_arg`** *(opcional, default `"context"`)* — qué
  recibe el constructor de esa clase: `"context"`, `"activity"`
  (`androidx.activity.ComponentActivity`) o una subclase de `Activity`
  completamente calificada (`"androidx.fragment.app.FragmentActivity"`).
- **`ios_backend`** *(opcional, string)* — tipo Swift que el registry
  construye sin argumentos. Default: `<T>BackendImpl` / `<T>FactoryImpl`.
- **`android_permissions`** *(opcional, array)* — permisos de Android
  que necesita el plugin. Cada entrada es un string o una tabla inline
  con un tope de API:
  ```toml
  android_permissions = [
      "android.permission.CAMERA",
      { name = "android.permission.WRITE_EXTERNAL_STORAGE", max_sdk_version = 28 },
  ]
  ```
  Los nombres fuera de `android.permission.*`, `com.android.vending.*` y
  `com.google.android.*` producen un warning. La app escribe los
  permisos de los plugins que conecta en
  `android/.istmo/istmo-permissions.xml`, que el plugin de Gradle
  fusiona en el manifest de cada variante.
- **`[[plugin.gradle]]`** — dependencias Gradle de este plugin, con las
  mismas claves que [`[[gradle]]`](#gradle). Se suman a cualquier
  `[[gradle]]` de primer nivel.
- **`[[plugin.swift_package]]`** — dependencias SwiftPM de este plugin,
  con las mismas claves que [`[[swift_package]]`](#swift_package).
- **`[plugin.android_service]`** *(opcional, tabla)* — declara un shim
  Kotlin `LifecycleService` que genera el build de la app. Campos:
  `class_name` (obligatorio), `foreground_service_type`, `exported`
  (default `false`), `permission`, `process`. Ver
  [Services y workers](/istmo/es/writing-plugins/services-workers/) para
  el flujo completo.
- **`[plugin.ios_background]`** *(opcional, tabla)* — declara un shim
  iOS de `BGTaskScheduler` (o un modo de background continuo). Campos:
  `class_name` (obligatorio), `kind` (obligatorio: `refresh` |
  `processing` | `continuous`), `task_identifier`, más claves según el
  tipo: `interval_minutes` (obligatoria) para `refresh`;
  `requires_power` / `requires_network` (default `false`) para
  `processing`; `continuous_mode` (obligatoria: `audio` | `location` |
  `voip` | `external_accessory` | `bluetooth_central` |
  `bluetooth_peripheral`) para `continuous`.
- **`[plugin.info_plist]`** *(opcional, tabla)* — entradas de primer
  nivel de `Info.plist` que el plugin necesita en iOS (descripciones de
  uso, flags de capacidades). Las claves son claves de `Info.plist`; los
  valores son strings o booleanos:
  ```toml
  [plugin.info_plist]
  NSFaceIDUsageDescription = "Autentícate para desbloquear contenido protegido."
  ```
  La app fusiona las entradas de los plugins que conecta (gana la
  primera declaración ante valores en conflicto, con un warning), aplica
  sus propios overrides de [`[app.info_plist]`](#appinfo_plist) y los
  escribe en el bloque gestionado de `Info.plist` y en el sidecar
  `Info.plist.background.xml`.

Los permisos, las entradas de `Info.plist` y los shims de servicio y de
background sólo llegan a la app para los plugins que conecta — los
auto-conectados (cada dependencia directa con `client_type`) y los que
nombran las secciones `plugins:` / `remote:` de `istmo::runtime!` —
más los plugins sin `client_type`, que no se pueden conectar.

## `[[plugin]]` — forma array

Úsala cuando un solo crate aloja varios traits de plugin. Cada entrada
acepta las mismas claves que `[plugin]`; dos entradas no pueden
compartir `id`:

```toml
[[plugin]]
id          = "acme.permissions"
client_type = "::acme_platform::PermissionsClient"

[[plugin]]
id          = "acme.notifications"
client_type = "::acme_platform::NotificationsClient"

  [[plugin.gradle]]
  group    = "androidx.core"
  artifact = "core-ktx"
  version  = "1.13.1"

# Aplica a cada [[plugin]] de este crate.
[[gradle]]
group    = "androidx.work"
artifact = "work-runtime-ktx"
version  = "2.9.0"
```

## `[[gradle]]`

```toml
[[gradle]]
scope    = "implementation"    # implementation | api | runtimeOnly | compileOnly (default: implementation)
group    = "com.example"       # obligatoria
artifact = "widget"            # obligatoria
version  = "1.2.3"             # obligatoria
```

La app junta las entradas `[[gradle]]` de cada plugin con las suyas.
Cuando dos crates piden el mismo artefacto en el mismo scope con
versiones distintas, gana la más alta y el build imprime un warning. El
plugin de Gradle `io.github.sergioribera.istmo` agrega el resultado al
módulo de la app.

## `[[swift_package]]`

```toml
[[swift_package]]
url          = "https://github.com/apple/swift-nio"   # obligatoria
product      = "NIO"                                  # obligatoria
from_version = "2.62.0"                               # obligatoria
```

Sólo se soporta `from_version` ("hasta la siguiente major"). La app
combina las entradas de cada plugin con las de su propio `istmo.toml`,
agrupadas por `url`: un paquete por repositorio con el `from_version`
más alto que pida alguna entrada (la misma regla que en Gradle) y todos
los productos pedidos. El `istmo-plugins.yml` generado declara cada
paquete bajo la clave `packages:` de primer nivel (`url` + `from`) y
enlaza sus productos en las `dependencies:` del target de la app, así
que xcodegen los agrega al proyecto de Xcode. El nombre del paquete es
el último segmento de la `url` sin `.git` (`GoogleSignIn-iOS`); dos
repositorios que terminan en el mismo segmento reciben los sufijos
`-2`, `-3`, … Un paquete que tu propio `project.yml` declare con el
mismo nombre conserva su `url` / versión. Las entradas de los plugins
también se pueden leer desde un build script con
`istmo_build::collect_dep_native_deps().swift_entries()`.

## `[[assets]]`

Archivos empaquetados con la app, legibles en tiempo de ejecución con
`istmo::assets`:

```toml
[[assets]]
path = "assets/logo.png"       # un archivo

[[assets]]
path = "assets/fonts"          # un directorio, recorrido recursivamente

[[assets]]
path = "assets/i18n/*.json"    # un glob

[[assets]]
path = "web/sw.js"
targets = ["web"]              # solo en los bundles web
```

- **`path`** *(obligatoria, string no vacío)* — relativo a la raíz del
  crate, y debe quedarse dentro de ella. Un path que no existe, o un
  glob que no coincide con nada, hace fallar el build.
- **`targets`** *(opcional, array no vacío)* — `android`, `ios`,
  `desktop`, `web`: los árboles de assets donde se prepara la entrada
  (un build wasm32 prepara los `web`, los demás builds de host los
  `desktop`). Todos por defecto. Un archivo que nombran dos entradas va
  a donde lo mande cualquiera de ellas.

La clave de búsqueda quita un `assets/` inicial: la entrada
`assets/logo.png` se lee con `istmo::assets::read("logo.png")`. Los
assets propios de la app quedan en la raíz del bundle; los de un plugin
quedan en `plugin-<id>/` y se leen con
`istmo::assets::plugin("<id>").read("…")`.

Dónde terminan:

- **Android** — `android/app/src/main/assets/` (los de plugins en
  `plugin-<id>/`), empaquetados por el merger de assets de Gradle.
- **iOS** — `ios/.istmo/Assets/`, enviado como una sola folder reference
  para que los archivos queden en `<bundle>/Assets/…` (ver
  [Proyectos nativos](/istmo/es/build-scripts/native-projects/#ios)).
- **Escritorio** — se preparan bajo el `OUT_DIR` del build y se graban
  en el binario como `ISTMO_APP_ASSETS_DIR`, salvo que `[app] assets_dir`
  indique otro directorio. La variable de entorno `ISTMO_ASSETS_DIR`
  sobrescribe ambos en tiempo de ejecución.

Los assets que ya no están declarados se eliminan de estos árboles en el
siguiente build.

---

## `[app]`

Identidad de la app y codegen. Todas las claves son opcionales; los
defaults van en los comentarios:

```toml
[app]
# Identidad: la aplican el plugin de Gradle `io.github.sergioribera.istmo` y el
# `ios/.istmo/Istmo.xcconfig` generado (ver Proyectos nativos).
id      = "com.myapp"            # applicationId + PRODUCT_BUNDLE_IDENTIFIER (default: lo deciden los proyectos nativos)
name    = "My App"               # etiqueta del launcher / CFBundleDisplayName (default: nombre del paquete Cargo)
version = "1.2.0"                # versionName / MARKETING_VERSION (default: package.version de Cargo)
build   = 12                     # versionCode / CURRENT_PROJECT_VERSION, 1..=2100000000 (default: 1)

# Codegen
android            = true             # default: true (se salta si no hay ./android)
android_package    = "com.myapp.gen"  # default: "<namespace de gradle>.gen"
ios                = true             # default: true (se salta si no hay ./ios)
ios_app_dir        = "MyApp"          # default: el único subdirectorio de app en ./ios/*
ios_plugins_subdir = "Plugins"        # default: "Plugins"
auto_register      = true             # default: true (registra plugins en IstmoPluginRegistry)
rust_entry         = true             # default: detectado (`#[istmo::mobile_app]` en src/); emite IstmoApp.run()

# Extras de plataforma
android_permissions = ["android.permission.INTERNET"]  # mismo formato que [plugin] android_permissions
assets_dir          = "assets"        # raíz de assets en escritorio (default: el dir preparado de [[assets]])
single_instance     = true            # escritorio; default: true si hay algún [[app.document_type]]

# Ícono del launcher (ver Proyectos nativos). Todas las claves son opcionales.
[app.icon]
image   = "assets/icon.png"      # ícono de app iOS + mipmaps legacy de Android (default: ninguno)
desktop = "assets/tile.png"      # ícono de ventana + ícono del .exe en Windows (default: image)

[app.icon.android]               # ícono adaptativo, API 26+ (default: ninguno)
foreground = "assets/fg.xml"     # obligatoria: vector drawable .xml o .png
background = "#EFE6D4"           # obligatoria: #RRGGBB / #AARRGGBB, .xml o .png
monochrome = "assets/mono.xml"   # ícono temático, Android 13+ (default: ninguno)
```

- `id` debe ser un identificador reverse-DNS (`com.example.app`: dos o
  más segmentos separados por puntos, de letras ASCII, dígitos y `_`,
  cada uno empezando con letra).
- `android_package` sólo contiene los contratos cuyo plugin no declara
  `[plugin] android_package` (los plugins propios de la app y los
  contratos built-in). Los plugins oficiales generan en
  `dev.istmo.plugins.<nombre>` junto a sus fuentes Kotlin, así que el
  código escrito a mano en la app que nombra uno de sus tipos generados
  (un dispatcher registrado a mano, un codec) lo importa desde ahí, p.
  ej. `import dev.istmo.plugins.share.ShareDispatcher`.
- `android_permissions` agrega los permisos que necesita el propio
  código de la app, además de los de los plugins conectados.
- `assets_dir` se resuelve contra la raíz del crate si es relativo.
- `[min_versions] android` / `ios` son el `minSdk` y el deployment
  target de la app.

Cómo llega cada valor a Gradle y Xcode se describe en
[Proyectos nativos](/istmo/es/build-scripts/native-projects/).

### `[[app.plugin]]`

Overrides por plugin (también vale una sola tabla `[app.plugin]`):

```toml
[[app.plugin]]
id            = "istmo.echo"
role          = "client"                # host | client (default: host)
platforms     = ["android"]             # subconjunto de ["android", "ios"] (default: todas las activas)
auto_register = false                   # omite este plugin en el registry generado

[[app.plugin]]
type      = "Notifier"                  # hace match por nombre de tipo generado en vez de id
role      = "client"
```

Cada entrada necesita `id` o `type`; si están las dos, se usa `id`. Un
contrato se busca primero por su id de plugin y luego por su nombre de
tipo.

`auto_register` (default: sin definir) — `false` deja el plugin fuera
de `IstmoPluginRegistry`. `true` además lo registra en plataformas donde
istmo no conoce ningún backend nativo (sin `native/<plataforma>/`, sin
`android_backend` / `ios_backend`): así se registra un contrato local de
la app cuyo `<T>BackendImpl` escribe la propia app. Ver
[Auto-registro](/istmo/es/build-scripts/auto-register/#qué-significa-elegible).

### `[app.info_plist]`

Sobrescribe (o agrega) entradas de `Info.plist` encima de las que
declaran los plugins con `[plugin.info_plist]` — típicamente para
localizar una descripción de uso:

```toml
[app.info_plist]
NSFaceIDUsageDescription = "Usa Face ID para abrir tu bóveda."
```

Las entradas quedan entre los marcadores gestionados del `Info.plist` de
la app, compartidos con `[plugin.ios_background]`:

```xml
<dict>
    <!-- istmo:background:start -->
    <!-- istmo:background:end -->
</dict>
```

Sin los marcadores, copia las entradas a mano desde el sidecar generado
`Info.plist.background.xml`.

### `[[app.document_type]]`

Tipos de archivo que abre la app. Una declaración alimenta a todas las
plataformas:

```toml
[app]
single_instance = true          # escritorio; default: true si se declara algún document_type

[[app.document_type]]
name       = "PDF document"     # obligatoria: nombre que muestra el sistema
id         = "com.adobe.pdf"    # UTI (Apple) / base del ProgID (Windows); obligatoria si exported
extensions = ["pdf"]            # sin el punto
mime_types = ["application/pdf"]
role       = "viewer"           # viewer | editor (default: viewer)
rank       = "alternate"        # owner | default | alternate (default: alternate)

[[app.document_type]]
name        = "Notes document"
id          = "com.example.notes.document"
extensions  = ["note"]
mime_types  = ["application/x-note"]
role        = "editor"
rank        = "owner"           # sólo en tipos exportados
exported    = true              # la app define este tipo (default: false)
conforms_to = ["public.data"]   # tipos padre de Apple (default: ["public.data"])
```

Cada entrada necesita `extensions` o `mime_types`; una entrada exportada
necesita `id` y `extensions`. Las extensiones se escriben sin el punto
inicial, los tipos MIME como `tipo/subtipo`.

- **Android** — intent filters `VIEW` y `SEND` por tipo MIME, más un
  filtro `VIEW` por path pattern para las extensiones de los tipos
  exportados. Pertenecen a una activity, así que quedan entre
  marcadores que pones dentro de la `<activity>` que recibe documentos:

  ```xml
  <activity android:name="dev.istmo.runtime.IstmoGameActivity" ...>
      <!-- istmo:documents:start -->
      <!-- istmo:documents:end -->
  </activity>
  ```

  Sin los marcadores, cópialos desde `app/src/main/AndroidManifest.documents.xml`.
- **iOS** — `CFBundleDocumentTypes`, `UTExportedTypeDeclarations`,
  `UTImportedTypeDeclarations` (los tipos del sistema como
  `com.adobe.pdf` no se reimportan) y, cuando un tipo es `editor`,
  `LSSupportsOpeningDocumentsInPlace`, escritos entre los marcadores
  `istmo:background` de `Info.plist`.
- **Escritorio** — las herramientas de empaquetado leen la misma tabla
  (por ejemplo `fileAssociations` de nix-bundle-app). En tiempo de
  ejecución, `istmo::plugins::DocumentsPublisher` publica los documentos
  de la línea de comandos y, con `single_instance`, reenvía los
  documentos de un lanzamiento posterior a la instancia en ejecución
  (socket Unix protegido por un `flock` en Linux y macOS, named pipe en
  Windows). El build emite `ISTMO_SINGLE_INSTANCE`;
  `istmo::single_instance!()` lo convierte en la clave de instancia.

Los documentos abiertos llegan por el plugin `istmo.documents`
(`Documents::stream()`); los shells de Android e iOS publican en el
mismo canal desde sus handlers de intents / URLs.

### `[[app.associated_domain]]` y `[app.site_association]`

Enlaces `https` verificados hacia la app (Android App Links, universal
links de Apple) y, opcionalmente, credenciales compartidas con el sitio
web (`webcredentials` de Apple, Credential Manager de Android). Los
enlaces que abren la app llegan por la cola `istmo.deeplinks` igual que
los de esquema propio:
[`DeepLinks::stream()`](/istmo/es/plugins/built-in/#deep-links) entrega
`https://links.example.com/r/abc`.

```toml
[[app.associated_domain]]
host            = { env = "MYAPP_LINK_HOST", default = "links.example.com" }
paths           = ["/r/", "/invite/"]   # prefijos de ruta; por defecto: todas
app_links       = true                  # por defecto: true
web_credentials = true                  # por defecto: false
# apple_mode    = "developer"           # `?mode=` en las entradas de Apple

[app.site_association]
apple_team_id  = { env = "MYAPP_APPLE_TEAM_ID" }
android_sha256 = { env = "MYAPP_ANDROID_CERT_SHA256" }  # o ["AB:CD:…", …]
```

- `host` — un dominio en minúsculas (`links.example.com`), o
  `*.example.com` para todos los subdominios. Sin esquema, puerto ni
  ruta. Cada host se declara una vez.
- `paths` — prefijos de ruta literales que empiezan por `/`. Se
  rechazan `*`, `?`, `#`, comillas y espacios (Android los toma como
  `pathPrefix`, Apple como componentes `"/": "<prefijo>*"`).
- `app_links` — Android App Links y universal links de Apple
  (`applinks:`). Al menos uno de `app_links` / `web_credentials` debe
  estar activo; `paths` necesita `app_links`.
- `web_credentials` — `webcredentials:` de Apple y la relación
  `delegate_permission/common.get_login_creds` de Android, más el
  `<meta-data>` `asset_statements` y el string que lee Credential
  Manager para compartir contraseñas y passkeys con el sitio.
- `apple_mode` — `developer`, `managed` o `developer+managed`: los modos
  alternativos de Apple (el modo developer llega a un servidor que la CDN
  no alcanza, con cualquier certificado; solo builds firmados para
  desarrollo).
- `apple_team_id` — el Team ID de Apple de 10 caracteres (el prefijo
  del App ID).
- `android_sha256` — huellas SHA-256 de los certificados de firma (con
  Play App Signing, la que muestra Play Console en *Firma de apps*;
  añade el certificado de subida o de debug para builds locales). El
  `:` es opcional; una variable de entorno puede llevar varias,
  separadas por comas o espacios.

**Valores del entorno de build.** `host`, `apple_team_id` y
`android_sha256` aceptan un string (una lista en `android_sha256`) o una
tabla `{ env = "VAR", default = "…" }`: el build script lee `VAR` (vacía
cuenta como no definida), usa `default` si falta y falla el build si no
hay ninguno (`android_sha256` queda como lista vacía). Cambiar la
variable recompila la app, así un mismo árbol compila dominios de
staging y de producción.

**Qué escribe el build.**

- *Android* — un `<intent-filter android:autoVerify="true">` por dominio
  con `app_links` (`VIEW`, `DEFAULT`, `BROWSABLE`, `http` + `https`, el
  host, un `pathPrefix` por ruta) entre los marcadores
  `istmo:documents` de la activity principal, junto a los filtros de
  `[[app.url_scheme]]`. Con `web_credentials`, `<meta-data
  android:name="asset_statements" android:resource="@string/istmo_asset_statements"/>`
  va entre los marcadores `istmo:services` de `<application>` y el
  string (un `include` del `assetlinks.json` de cada dominio) a
  `android/.istmo/res/values/`.
- *Apple* — `com.apple.developer.associated-domains` en los
  entitlements de la app (`applinks:<host>`, `webcredentials:<host>`,
  con `?mode=` si se indica). Activa la capacidad *Associated Domains*
  del App ID en el portal de Apple Developer, o la firma falla.
- *Servidor* — `.istmo/site-association/<host>/.well-known/assetlinks.json`
  (necesita `[app] id` y `android_sha256`) y
  `.istmo/site-association/<host>/.well-known/apple-app-site-association`
  (necesita `[app] id` y `apple_team_id`), en la raíz del crate,
  regenerados en cada build de la app e ignorados por git. Cópialos al
  sitio para servirlos en `https://<host>/.well-known/…` con
  `Content-Type: application/json`, por `https` y sin redirecciones. Si
  falta un dato, su archivo no se escribe.

Con `*.example.com`, Android descarga `assetlinks.json` de
`example.com`; Apple descarga `apple-app-site-association` de cada
subdominio que abre la app. Los archivos del servidor nombran `[app] id`
como paquete de Android y como bundle id de Apple: un build con
`applicationIdSuffix` necesita su propia entrada en `assetlinks.json`.
Android 11 y anteriores solo verifican la app si se verifican todos los
hosts de sus filtros; Android 12+ verifica cada host por separado. Apple
descarga el archivo a través de su CDN, que puede tardar hasta un día.

### `[app.actions]`

Lo que la app ofrece con el plugin
[`istmo-app-actions`](/istmo/es/plugins/app-actions/). La compilación lee el
trait y escribe `app-actions/<id de la app>.json`, `istmo_app_functions.xml` para
Android y `AppActionIntents.swift` para iOS. Necesita `[app] id`.

```toml
[app.actions]
trait   = "NoteActions"      # el trait con `#[app_actions]`
source  = "src/actions.rs"   # por defecto: src/lib.rs, o src/main.rs
dynamic = true               # por defecto: false; la app agrega otras al correr
```

### `[app.autostart]`

Ajustes del plugin [`istmo-autostart`](/istmo/es/plugins/autostart/).
Nada de esto activa el inicio automático: la app lo activa en tiempo
de ejecución, a partir de una acción del usuario.

```toml
[app.autostart]
marker          = "--autostart"   # por defecto: ninguno (sin marcador)
windows_task_id = "MyStartup"     # id del StartupTask MSIX (por defecto: "IstmoAutostart")
```

- `marker` — un argumento que el plugin añade a la línea de comandos
  registrada, para distinguir un inicio de sesión donde el sistema no lo
  indica (clave `Run` de Windows, Linux sin sesión gestionada por
  systemd, Flatpak, LaunchAgent de macOS). Debe empezar por `-`, tener
  un carácter después de los guiones, ser ASCII imprimible sin `"`,
  `'`, `\`, `` ` ``, `$` ni `%`, y tener como mucho 64 caracteres.
- `windows_task_id` — el `TaskId` de la extensión `uap5:StartupTask` del
  manifiesto del paquete MSIX: de 1 a 64 letras ASCII, dígitos, `.`,
  `_` o `-`.

Una clave desconocida hace fallar el build. El build emite
`ISTMO_AUTOSTART_MARKER` e `ISTMO_AUTOSTART_TASK_ID` para el crate de la
app (solo las claves presentes), junto a `ISTMO_APP_BUNDLE_ID`;
`istmo_autostart::autostart_config!()` lee las tres.

### `[[app.launcher_action]]`

Entradas estáticas del menú del icono de la app (accesos directos de
Android, acciones rápidas de la pantalla de inicio de iOS). Al activar
una se publica su `url` como deep link a través del plugin
[`istmo-launcher-actions`](/istmo/es/plugins/launcher-actions/), del que
la app debe depender.

```toml
[[app.launcher_action]]
id         = "compose"              # obligatorio: 1..=64 de [A-Za-z0-9._-], único
title      = "Nueva nota"           # obligatorio: etiqueta corta
subtitle   = "Empieza una nota"     # opcional: etiqueta larga en Android, subtítulo en iOS
url        = "notes://compose"      # obligatorio: un esquema propio de la app, no http(s)
icon       = "assets/compose.png"   # opcional, Android: .png o un vector drawable .xml
ios_symbol = "square.and.pencil"    # opcional, iOS: nombre de SF Symbol
```

Las reglas son las de `LauncherAction::validate` del plugin: la URL
tiene un esquema RFC 3986 distinto de `http` / `https` y no contiene
espacios, `"` ni caracteres de control; los títulos tienen como mucho
128 caracteres y los subtítulos 256. Una clave desconocida hace fallar
el build.

- **Android**: `res/xml/istmo_launcher_actions.xml` (`<shortcuts>`), las
  etiquetas y los iconos se escriben en el `android/.istmo/res` generado
  (el plugin de Gradle de istmo lo añade como directorio de recursos), y
  el `<meta-data>` `android.app.shortcuts` queda entre los marcadores
  `istmo:documents` de la actividad de inicio (o en
  `AndroidManifest.documents.xml`). Los accesos directos apuntan a
  `[app] id`, que por eso es obligatorio; una variante con
  `applicationIdSuffix` no coincide, porque los accesos estáticos no
  admiten placeholders.
- **iOS**: `UIApplicationShortcutItems` entre los marcadores
  `istmo:background` de `Info.plist`: `type` = `id`, `userInfo.url` =
  `url`. Reenvía las acciones rápidas desde el scene delegate con
  `IstmoLauncherActions.perform(item)`.
- **Escritorio**: las herramientas de empaquetado leen la tabla
  (`Actions=` del `.desktop` con `Exec=<app> <url>`). Las Jump Lists de
  Windows y el menú del Dock de macOS no tienen forma estática:
  configúralas con `set_actions` al arrancar.

### `[app.notifications]` y `[[app.notification_channel]]`

Ajustes de compilación del plugin
[`istmo-notifications`](/istmo/es/plugins/notifications/). Las dos tablas
son opcionales, y todas sus claves también.

```toml
[app.notifications]
small_icon   = "assets/notif.xml"   # Android: vector .xml o un .png transparente
accent       = "#E0662B"            # #RRGGBB o #AARRGGBB
sounds       = ["assets/ding.caf", "assets/ding.ogg"]  # Sound::Named("ding")
exact_alarms = "none"               # "none" | "schedule" | "use"
full_screen  = false                # USE_FULL_SCREEN_INTENT
live_updates = false                # POST_PROMOTED_NOTIFICATIONS (Android 16)
apple = { time_sensitive = false, communication = false, critical = false }
web_service_worker = true           # prepara el service worker del plugin en builds web

[app.notifications.push]            # con las features push-* de istmo-notifications
apns_environment = "development"    # aps-environment: development (por defecto) | production
apple_background = false            # UIBackgroundModes remote-notification (push silenciosos)
# push-fcm: los valores de la app Android de Firebase, cada uno un string o { env = "VAR", default = "…" }
fcm = { project_id = "myos-prod", application_id = { env = "MYOS_FCM_APP_ID" },
        api_key = { env = "MYOS_FCM_API_KEY" }, sender_id = "123456789012" }

[[app.notification_channel]]
id          = "messages"            # obligatorio: 1..=64 de [A-Za-z0-9._:-], único
name        = "Mensajes"            # obligatorio: como mucho 256 caracteres
description = "Mensajes nuevos"     # como mucho 4096 caracteres
importance  = "high"                # passive | normal (por defecto) | high | urgent | critical
sound       = "ding"                # default | silent | un nombre de `sounds`
vibration   = [0, 250, 100, 250]    # milisegundos apagado / encendido, como mucho 32 pasos
light_color = "#00FF00"
show_badge  = true                  # por defecto true
lock_screen = "hide_content"        # public | hide_content | hidden
bypass_dnd  = false
group       = "Chats"               # como mucho 128 caracteres
```

- `small_icon`: Android dibuja el icono pequeño solo con su canal alfa:
  un PNG se convierte en una máscara blanca en cada densidad (24 dp) y
  un PNG sin ningún píxel transparente hace fallar el build; un vector
  drawable se copia. Sin él se usa `[app.icon.android] monochrome` (sus
  72 dp centrales).
- `sounds`: el nombre del archivo sin extensión es el nombre del sonido
  (`[a-z][a-z0-9_]*`, como mucho 64 caracteres). Android reproduce
  `.wav`, `.ogg` y `.mp3`, Apple `.wav`, `.caf` y `.aiff` (30 s como
  mucho): da un archivo por nombre para cada uno, por ejemplo `ding.caf`
  y `ding.ogg`.
- `exact_alarms`: `schedule` declara `SCHEDULE_EXACT_ALARM` (lo concede
  el usuario; denegado por defecto en Android 14+), `use` declara
  `USE_EXACT_ALARM` (Android 13+, solo apps de alarma y calendario según
  la política de Play) y `SCHEDULE_EXACT_ALARM` hasta la API 32.
- `apple`: `time_sensitive`, `communication` y `critical` añaden los
  entitlements `com.apple.developer.usernotifications.time-sensitive`,
  `.communication` y `.critical-alerts` (las alertas críticas necesitan
  la aprobación de Apple); `communication` además lista
  `INSendMessageIntent` e `INStartCallIntent` en `NSUserActivityTypes`.
- Los canales siguen `ChannelSpec::validate` del plugin. Se crean al
  arrancar el backend nativo; `set_channels` añade los dinámicos.
  `[[app.notification_channel]]` también puede ser una sola tabla, o un
  array inline dentro de `[app]`:
  `notification_channel = [{ id = "a", name = "A" }]`.

Las claves desconocidas, los valores inválidos, los ids de canal
repetidos y los sonidos de canal que no están en `sounds` hacen fallar
el build. Lo que recibe cada plataforma:

- **Android**: en el `android/.istmo/res` generado,
  `drawable*/istmo_notification_icon`, `values/istmo_notifications.xml`
  (el color `istmo_notification_accent`, solo con `accent`),
  `raw/istmo_notification_channels.bin` (los canales en formato wire) y
  `raw/istmo_notification_sound_<nombre>.<ext>`. Los permisos
  (`POST_NOTIFICATIONS`, `RECEIVE_BOOT_COMPLETED` y los opcionales de
  arriba) van a `android/.istmo/istmo-permissions.xml`, solo cuando la
  app depende de `istmo-notifications`. `exact_alarms`, `full_screen` y
  `live_updates` solo añaden permisos: el backend lee lo que pide el
  manifest combinado.
- **iOS**: un diccionario `IstmoNotifications` (los flags y un mapa
  `Sounds` de nombre a archivo del bundle), `NSUserActivityTypes` y los
  entitlements, combinados en los bloques `istmo:plugins` de
  `Info.plist` y del archivo `.entitlements`; los sonidos se preparan en
  `ios/.istmo/NotificationSounds` y el fragmento de xcodegen los copia a
  la raíz del bundle, junto con los canales estáticos en
  `istmo_notification_channels.bin` (los mismos bytes que Android recibe
  en `res/raw`).
- **Escritorio y web**: variables de rustc para el crate de la app,
  cuando depende de `istmo-notifications`:
  - `ISTMO_NOTIFICATION_CHANNELS`, la lee
    `istmo_notifications::static_channels!()`.
  - `ISTMO_NOTIFICATION_ACCENT` (Windows, con `windows_app!()`).
  - `ISTMO_NOTIFICATION_SOUND_DIR`: los sonidos preparados en `OUT_DIR`,
    los lee `istmo_notifications::bundled_sounds!()` y se pasan a
    `DesktopNotifications::platform().with_sound_dir(..)`. Linux
    reproduce `Sound::Named(nombre)` desde ahí con la pista fdo
    `sound-file` (`.oga`, `.ogg` o `.wav`). La ruta sirve para
    `cargo run`; una app empaquetada instala los sonidos y pasa ese
    directorio. Windows solo reproduce sonidos propios en apps
    empaquetadas (`ms-appx:`); las no empaquetadas solo tienen sonidos
    `ms-winsoundevent:`. macOS reproduce los sonidos de
    `Library/Sounds` del bundle, que llena el empaquetado.
  - Builds wasm32 (también un `cdylib` sin binario, y también sin tabla
    `[app.notifications]`): `ISTMO_NOTIFICATION_SERVICE_WORKER`, el
    service worker preparado en `OUT_DIR`, y una copia en
    `.istmo/web/istmo-notifications-sw.js` dentro del crate (generada,
    ignorada por git). Sírvelo como `istmo-notifications-sw.js` junto a
    `index.html`, mismo origen, `text/javascript`: con trunk, un hook
    `post_build`
    (`[[hooks]] stage = "post_build"`, `command = "sh"`,
    `command_arguments = ["-c", "cp .istmo/web/istmo-notifications-sw.js \"$TRUNK_STAGING_DIR/\""]`);
    con wasm-pack, cópialo junto a la página después de `wasm-pack build`.
    `web_service_worker = false` no prepara nada.

  `[app.notifications.push]` escribe el entitlement `aps-environment` (y
  `remote-notification` con `apple_background`) y, con `fcm`,
  `values/istmo_notifications_firebase.xml` con `google_app_id`,
  `google_api_key`, `project_id` y `gcm_defaultSenderId` (lo que generaría
  el plugin google-services; no combines los dos). Valores fuera de
  `[A-Za-z0-9:._-]` hacen fallar el build. UnifiedPush no necesita nada
  aquí.

  Los flags `apple` no tienen salida de escritorio: istmo-build no
  escribe entitlements de macOS; una app de macOS firma con ellos en su
  propio empaquetado.

## `[[remote_override]]`

Sobrescribe el `default_deployment` de un plugin desde la app:

```toml
[[remote_override]]
plugin     = "acme.large_model"       # obligatoria: id del plugin
deployment = "remote"                 # obligatoria: local | remote
```

El auto-wiring declara entonces el client del plugin como remoto (o
local) en `istmo::runtime!`. Ver
[Proceso remoto](/istmo/es/advanced/remote-process/) para la forma del
puente.

---

## `[min_versions]`

La versión más antigua del SO que soporta el crate. Todas las claves son
opcionales.

| Clave | Tipo | Significado |
|---|---|---|
| `android` | entero | Nivel de API de Android (`minSdk`). |
| `ios` | string | Deployment target de iOS, p. ej. `"15.0"`. |
| `macos` | string | Deployment target de macOS, p. ej. `"11.0"`. |
| `windows` | string | Build de Windows, p. ej. `"10.0.17763"`. |

Las versiones son `major[.minor[.patch]]`; también se acepta un entero
solo (`ios = 15`).

```toml
[min_versions]
android = 24
ios     = "15.0"
macos   = "11.0"
windows = "10.0.17763"
```

En un crate de **plugin** son requisitos. En un crate de **app** son el
piso al que apunta la app. `istmo_build::emit()` compara cada plugin
dependencia con el piso de la app para el target que se compila y hace
fallar el build, listando cada plugin culpable, cuando alguno necesita un
SO más nuevo. El piso se toma del `[min_versions]` de la propia app si
existe; si no, se detecta:

| Target | Detectado desde |
|---|---|
| Android | `minSdk` en `android/app/build.gradle(.kts)` |
| iOS | `$IPHONEOS_DEPLOYMENT_TARGET` |
| macOS | `$MACOSX_DEPLOYMENT_TARGET` |
| Windows | sólo el `[min_versions]` de la app |

Sin piso con el que comparar, la comprobación se salta. Los demás
targets (Linux, wasm, …) nunca se comprueban.

Las herramientas de plataforma repiten la comprobación por su cuenta: el
plugin de Gradle `io.github.sergioribera.istmo` compara `android` con el
`minSdk` resuelto de cada variante, y el `istmo-plugins.yml` generado
agrega un script de pre-build en Xcode que compara el `ios` más estricto
de los plugins con `IPHONEOS_DEPLOYMENT_TARGET`.

## Activación por features de Cargo (`features`)

Un crate de plugin con varias capacidades tras features de Cargo puede
entregar las piezas nativas de cada una solo cuando la app la activa.
Toda tabla de `istmo.toml` (`[[plugin]]`, `[[gradle]]`,
`[[swift_package]]`, `[[ios_extension]]`, `[[assets]]`, entradas de
`[app]`, …) acepta:

| Clave | Tipo | Por defecto | Significado |
|---|---|---|---|
| `features` | array de strings | — (siempre se conserva) | Features de Cargo de este crate; la entrada se conserva si **alguna** está activa |

```toml
[[plugin]]
id = "istmo.vpn.relay"
client_type = "::istmo_vpn::relay::RelayClient"
features = ["relay"]

[[gradle]]
group = "androidx.activity"
artifact = "activity"
version = "1.8.1"
features = ["tunnel", "system-vpn"]
```

Los archivos nativos de una feature van en su propio directorio, enlazado
igual que `native/<plataforma>/` (fuentes, `AndroidManifest.xml`, `res/`,
fragmentos plist, fuentes de extensiones) cuando la feature está activa:

```text
native/android/                       siempre
native/ios/
native/features/<feature>/android/    con <feature> activa
native/features/<feature>/ios/
```

El build script del plugin (`istmo_build::emit()`) lee sus propias
`CARGO_FEATURE_*`, descarta las entradas cuyas features están todas
inactivas, entrega los directorios de las features activas y comprueba
cada nombre contra `[features]` de `Cargo.toml` (un error tipográfico
rompe el build). Con `features` en uso, la extracción de contratos
también respeta `#[cfg(feature = "…")]`: el contrato de una entrada
`[[plugin]]` con features lleva los tipos de mensaje visibles con sus
propias features activas. Las apps eligen piezas activando las features
de la dependencia; nada va en el `istmo.toml` de la app. Los crates que
no escriben `features` se comportan como antes.

## `[[ios_extension]]` y `[[app.ios_extension]]`

Targets de extensiones de app de iOS (un segundo proceso con su propia
biblioteca estática de Rust). Un plugin aporta el Swift y nombra los
contratos que necesita:

| Clave | Tipo | Significado |
|---|---|---|
| `point` | string | `packet-tunnel`, `app-proxy` o `dns-proxy` |
| `principal_class` | string | La clase del proveedor entre `sources` |
| `sources` | array de strings | Archivos bajo los directorios `native/ios/` enlazados del plugin |
| `contracts` | array de strings | Ids de plugin cuyo Swift generado usan las fuentes |

La app pide el target:

| Clave | Tipo | Por defecto | Significado |
|---|---|---|---|
| `point` | string | — | Punto de extensión |
| `crate` | string | — | Directorio del crate `staticlib` de la extensión, relativo al crate de la app |
| `name` | string | `<dir de app>PacketTunnel` / `AppProxy` / `DNSProxy` | Target de xcodegen |
| `bundle_id_suffix` | string | `tunnel` / `app-proxy` / `dns-proxy` | `<id de app>.<sufijo>` |
| `app_groups` | array de strings | `[]` | App Groups en la extensión y la app |
| `principal_class` | string | la del plugin | Reemplaza la clase principal del plugin |
| `sources` | array de strings | `[]` | Más Swift, relativo al crate de la app |

`istmo-build` escribe el target en `istmo-plugins.yml`, su `Info.plist` y
entitlements en `ios/.istmo/extensions/<nombre>/`, y lo embebe en la app.

## Fragmentos de manifiestos nativos

Los plugins que necesitan entradas en los manifests de plataforma de la
app, más allá de permisos y claves de `Info.plist`, las envían como
archivos junto a sus fuentes nativas; nada va en `istmo.toml`.

| Archivo | Se fusiona en | Lo hace |
|---|---|---|
| `native/android/AndroidManifest.xml` | el manifest de cada variante | plugin de Gradle `io.github.sergioribera.istmo` |
| `native/android/res/` | recursos de la app | plugin de Gradle `io.github.sergioribera.istmo` |
| `native/ios/Info.plist.fragment` | `Info.plist` de la app | `istmo-build` |
| `native/ios/App.entitlements.fragment` | `.entitlements` de la app | `istmo-build` |

El fragmento de Android es un manifest normal de librería (`<manifest>`
con hijos de `<application>`, `<queries>`, `<uses-permission>`); los
placeholders `${applicationId}` funcionan.

Los fragmentos de Apple son property lists cuyo valor raíz es un
`<dict>`. `istmo-build` los fusiona (dicts recursivamente, arrays
concatenados, gana el primer plugin en conflictos de escalares, la app
siempre gana sobre los plugins) y escribe el resultado entre marcadores
puestos dentro del `<dict>` de la app:

```xml
<!-- istmo:plugins:start -->
<!-- istmo:plugins:end -->
```

Sin marcadores, las claves fusionadas se escriben en un sidecar
(`Info.plist.plugins.xml`, `<App>.entitlements.plugins.xml`) para
copiarlas a mano.

### `[[windows_manifest_fragment]]`

Las entradas del manifest de aplicación de Windows sí viven en
`istmo.toml` (de plugin o de app). Las dos claves son obligatorias; cada
`xml` es un hijo directo de `<assembly>`:

```toml
[[windows_manifest_fragment]]
name = "dpi_aware"
xml  = """
<application xmlns="urn:schemas-microsoft-com:asm.v3">
  <windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
  </windowsSettings>
</application>
"""
```

Cuando la app compila para Windows, `istmo-build` se queda con un
fragmento por `name` (gana la primera declaración), los envuelve en un
`<assembly>` y embebe el resultado: `/MANIFEST:EMBED /MANIFESTINPUT:` en
MSVC, un recurso `RT_MANIFEST` junto al ícono del `.exe` en GNU.

## Ejemplo completo (crate de plugin)

```toml
[plugin]
id                  = "istmo.google_sign_in"
client_type         = "::istmo_google_sign_in::SignInClient"
android_package     = "dev.istmo.plugins.googlesignin"
android_backend     = "dev.istmo.plugins.googlesignin.GoogleSignInFactoryImpl"
android_backend_arg = "activity"
ios_backend         = "GoogleSignInFactoryImpl"

[[gradle]]
group    = "androidx.credentials"
artifact = "credentials"
version  = "1.3.0"

[[gradle]]
group    = "androidx.credentials"
artifact = "credentials-play-services-auth"
version  = "1.3.0"

[[gradle]]
scope    = "api"
group    = "com.google.android.libraries.identity.googleid"
artifact = "googleid"
version  = "1.1.1"

[[swift_package]]
url          = "https://github.com/google/GoogleSignIn-iOS.git"
product      = "GoogleSignIn"
from_version = "7.1.0"

[min_versions]
android = 21
```

## Ejemplo completo (crate de app)

```toml
[app]
id              = "com.myapp"
name            = "My App"
build           = 3
android_package = "com.myapp.gen"
ios_app_dir     = "MyApp"

[app.icon]
image = "assets/icon.png"

[min_versions]
android = 24
ios     = "15.0"

[[assets]]
path = "assets/data"

[[app.plugin]]
id   = "istmo.echo"
role = "client"

[[remote_override]]
plugin     = "acme.large_model"
deployment = "remote"
```

## Errores

Cada error nombra la clave y detiene el build en `build.rs`, antes de
generar código:

- **Clave desconocida** → ``istmo.toml unknown key `widget` `` (las
  claves anidadas van completas: `` `plugin.foo` ``,
  `` `app.andorid_package` ``). La sección `[app]` se valida con el
  mismo rigor que el resto.
- **Tipo equivocado** → ``istmo.toml key `plugin.id` expected string``.
- **Falta una clave obligatoria** → ``istmo.toml missing required key `plugin.id` ``.
- **Valor inválido** → ``istmo.toml key `app.id` = `demo` (expected a
  reverse-DNS id such as `com.example.app`)``. La misma forma reporta un
  id de plugin, `client_type`, paquete Kotlin, número de build, id de
  `[[plugin]]` duplicado, capa de ícono o tipo de documento inválidos.
- **Valor de enum desconocido** → para `deployment` /
  `default_deployment`, el `scope` de Gradle, `ios_background.kind` y
  `continuous_mode`, el mensaje lista los valores aceptados.
- **Versión inválida** → ``istmo.toml key `min_versions.ios` = `15.x`
  (expected an API level integer for `android`, or a
  `major[.minor[.patch]]` string)``.
- **Sintaxis TOML** → `parsing istmo.toml: …` con la ubicación que da el
  parser.
