---
title: Localización
description: Catálogos Fluent comprobados al compilar, un idioma de interfaz que sigue al sistema y formato CLDR de números, fechas, duraciones y unidades con istmo-i18n.
sidebar:
  order: 5
---

`istmo-i18n` es la capa de localización de las apps istmo. Es un crate
normal, no un plugin: por el bus solo pasa la información del sistema
que lee. Tiene tres partes:

- **Mensajes** en archivos [Fluent](https://projectfluent.org/),
  incrustados al compilar y comprobados por el build script.
- **El idioma de la interfaz**, negociado entre la elección de la app y
  los idiomas preferidos del sistema, con un aviso que le dice a la UI
  cuándo volver a dibujarse.
- **Formato** de números, porcentajes, fechas, horas, días de la semana,
  días relativos, duraciones y unidades, con nombres y patrones de CLDR
  y la configuración regional del usuario.

No sabe nada de toolkits de UI: las vistas leen textos y un contador de
generación.

## Catálogos

```toml
[dependencies]
istmo-i18n = "0.1.1-alpha.14"

[build-dependencies]
istmo-i18n = { version = "0.1.1-alpha.14", default-features = false }
```

Una carpeta por idioma bajo `locales/`, con tantos archivos `.ftl` como
quieras en cada una:

```text
locales/
  en/app.ftl
  en/workouts.ftl
  es/app.ftl
  es/workouts.ftl
```

```ftl
# locales/es/workouts.ftl
sets-done = { $count ->
    [one] { $count } serie hecha
   *[other] { $count } series hechas
}
progress = { NUMBER($ratio, style: "percent") } del objetivo
```

```rust
// build.rs
fn main() {
    istmo_i18n::build::emit();
}

// lib.rs
istmo_i18n::catalog!();

let title = istmo_i18n::t!("home-title");
let done = istmo_i18n::t!("sets-done", count = 3);
let goal = istmo_i18n::t!("progress", ratio = 0.75);
```

`build::emit` hace fallar la compilación cuando un archivo no se puede
leer como Fluent, un mensaje está definido dos veces, una carpeta no es
una etiqueta de idioma, o un idioma:

- no tiene un mensaje del idioma de referencia (`en` por defecto),
- tiene un mensaje que el idioma de referencia no tiene, o
- lee otras variables en un mensaje que el idioma de referencia.

`build::emit_with(&Options::default().with_reference("es").with_dir("i18n"))`
cambia el idioma de referencia y la carpeta. `CATALOG.check()` corre las
mismas comprobaciones sobre las fuentes incrustadas, para un test.

Los argumentos de `t!` que son números eligen la forma plural y se
muestran con los separadores del usuario (`12.500 series`); lo demás se
muestra con `Display`. `Arg::number_with(2.0, Fraction::exactly(1))` fija
los decimales (`2.0` no es `one` en inglés). Un mensaje que falta se
busca en la cadena de idiomas, luego en el de referencia, y si no está se
muestra su id (con un aviso en el log).

Las marcas de aislamiento (`U+2068`/`U+2069`) alrededor de las variables
van apagadas en idiomas de izquierda a derecha, porque los motores de
texto sobre canvas las dibujan como glifos sueltos, y encendidas en los
de derecha a izquierda.

## El idioma de la interfaz

`I18n::global()` es la instancia que lee `t!`. Dile qué idiomas trae la
app y que siga al sistema:

```rust
use istmo::plugins::SystemInfoClient;
use istmo_i18n::I18n;

let i18n = I18n::global();
i18n.set_supported(CATALOG.languages());
let follower = i18n.follow_system(&SystemInfoClient::acquire()?)?;
```

`follow_system` lee en el momento los idiomas preferidos, el locale y los
formatos retenidos, y después sigue sus streams en un hilo
(`istmo-i18n-system`) hasta que se suelta el follower. En escritorio los
valores vienen de `SystemInfoPublisher`, que la app hace avanzar; en
Android e iOS los publica el runtime.

La cadena de idiomas es la negociación de, del más preferido al menos:

1. la elección de la app, `i18n.set_language(Some("es".parse()?))` (un
   selector de idioma; `None` vuelve a seguir al sistema),
2. los idiomas preferidos del sistema (`PreferredLanguages`, o el
   `Locale` en runtimes sin la lista),

contra los idiomas que trae la app, y termina en el idioma por defecto
(inglés; `I18n::new(defecto)` para otro). `es-AR` toma `es`, y `pt` toma
`pt-BR` si es lo único que hay.

Cada cambio de la cadena o de las preferencias regionales sube
`i18n.generation()` y despierta `i18n.changes()` (`recv`, `recv_async`,
`try_recv`; los avisos se juntan). Usa la generación como clave de la
parte localizada de la UI para volver a montarla tras un cambio:

```rust
let changes = i18n.changes();
std::thread::spawn(move || loop {
    let generation = changes.recv();
    ui.post(move |state| state.i18n_generation = generation);
});
```

Los tests que dibujan varios idiomas a la vez usan un `I18n::new` propio
y `CATALOG.text_in(&i18n, id, &args)`, o `CATALOG.text_for(&idioma, id,
&args)`, en vez de la instancia global.

## Formato

`i18n.formatter()` da un `Formatter` para el idioma de la interfaz y las
preferencias regionales combinadas (las de la app con
`set_format_overrides` sobre las del sistema).
`Formatter::new(&idioma, &preferencias)` crea uno directamente.

```rust
use std::time::Duration;
use istmo_i18n::format::{DatePattern, DateStyle, DurationStyle, Mass, WeekdayWidth};
use istmo_i18n::{Date, Fraction, Time};

let fmt = i18n.formatter();
fmt.number(12_345.678, Fraction::up_to(2));       // 12.345,68
fmt.percent(0.425, Fraction::NONE);               // 42 %
fmt.date(dia, DateStyle::Medium);                 // 22 dic 2026
fmt.date_pattern(dia, DatePattern::WeekdayMonthDay); // mar, 22 dic
fmt.time(Time::new(18, 30, 0)?);                  // 18:30
fmt.week();                                       // los siete días desde el primero
fmt.weekday_name(dia.weekday(), WeekdayWidth::Short);
fmt.relative_day(-2);                             // anteayer
fmt.duration(Duration::from_secs(4_215), DurationStyle::Short); // 1 h y 10 min
fmt.duration(Duration::from_secs(95), DurationStyle::Clock);    // 1:35
fmt.mass(Mass::from_kilograms(82.5), Fraction::up_to(1));       // 82,5 kg
```

| Qué | Del idioma (CLDR) | De la configuración regional |
|---|---|---|
| Números | separadores y reglas de agrupación si el sistema no da ninguno | separador decimal y de miles |
| Porcentajes | patrón (`#,##0 %`) | separadores |
| Fechas | nombres de meses y días, patrones | la región elige `en-001` (`22 Dec 2026`) o `pt-PT` |
| Horas | patrones `h:mm a` / `H:mm`, a. m./p. m. | reloj de 12 o 24 horas |
| Semanas | nombres de los días | primer día de la semana |
| Días relativos | `ayer`, `anteayer`, `dentro de {0} días` | — |
| Duraciones | nombres de unidades y patrón de lista | — |
| Unidades | `{0} kg`, `{0} lb` | sistema de unidades |

Las unidades tienen tipo y se guardan en SI: `Mass`, `Distance`, `Energy`
(kilocalorías) y `Length`, cada una con `from_unit`/`in_unit` para lo que
escribe el usuario. La unidad mostrada sigue al sistema de medidas:
métrico es kg, km, cm; el de EE. UU. es lb, mi, in; el del Reino Unido
es kg, mi, cm. La energía es kcal, salvo kJ en Australia y Nueva Zelanda.
`FormatPreferences::units` cambia cualquiera de ellas (un selector de
unidades), y `mass_label(unidad)` da el símbolo solo, para un campo de
texto.

Donde la configuración regional no dice nada, se aplican los valores de
CLDR para la región (`weekData` para el primer día, `timeData` para el
reloj). `plain_spaces` cambia los espacios de no separación que CLDR pone
en los patrones (`3:00 PM`, `25 %`) por espacios normales, para fuentes
que no tienen esos caracteres.

Las tablas CLDR son un subconjunto pequeño incrustado (CLDR 49): inglés
(con `en-001`), español, portugués (con `pt-PT`), francés, alemán e
italiano, unas decenas de kilobytes. Otros idiomas usan los nombres y
patrones en inglés, sus propias reglas de plural y los separadores del
sistema. `crates/i18n/tools/fetch-cldr.sh` regenera las tablas; un idioma
nuevo es una entrada ahí y otra en `tools/cldr.py`.
