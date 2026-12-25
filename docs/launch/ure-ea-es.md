# Borrador: Comunidad URE / EA (Español)

**Asunto / Título:** Lanzamiento de CQ (`cq-sentinel`): motor SDR ligero en Rust de un solo binario, probado en EA (`IM99UF`)

---

Hola colegas,

Soy Pablo, **EA4JGC** (`IM99UF`). Os presento **CQ** (`github.com/pescrv/cq`, `cqradio.dev`), un motor SDR de código abierto (**AGPL-3.0-or-later**, con `cq-protocol` bajo **MIT OR Apache-2.0**) en un solo binario de ~15 MB en Rust (sin dependencias externas), pensado para estaciones desatendidas en Raspberry Pi / Linux con **RTL-SDR Blog V4** y con interfaz gráfica opcional (**CQ Studio**, Tauri v2).

### Qué se ha probado en entorno real EA
- Repetidores locales de 2m en paralelo — incluidos QSOs reales registrados por **R7 `ED5YAQ` (`145.775 MHz`)** en `IM99UF` (exportación ADIF incluida).
- Plan de bandas **España / CNAF / IARU Región 1** (`bandplans/itu-r1-es.toml`) respetando estrictamente `7.0–7.2 MHz` y `144.0–146.0 MHz`, además de bandas de utilidad (airband, satélites meteorológicos 137 MHz, marina VHF, EU868 LoRa, 1090 ADS-B).
- Capturas y pasadas de satélites Meteor sobre la Península *(añadir enlace a captura real antes de publicar)*.
- Diagnóstico automático `cq-sentinel doctor --fix` para reglas `udev` y blacklist de DVB en Linux/RPi.

### Cómo ayudar sin saber programar
Los planes de bandas y repetidores EA están en TOML sencillo. Si queréis corregir frecuencias, subtonos CTCSS o añadir repetidores de vuestra zona, hay plantillas de *Issue* en GitHub con la etiqueta `good-first-bandplan` — sin necesidad de Git ni Rust.

### Agradecimientos
Gracias a los proyectos de referencia en los que nos apoyamos y contra los que nos medimos con fixtures SigMF reproducibles: **SDR++**, **rtl-sdr-blog**, **WSJT-X**, **Dire Wolf**, **SatDump**, **readsb/dump1090**, **SoapySDR** y **Hamlib**.

Núcleo libre, sin cuentas ni telemetría. Cualquier prueba con otros SDR o comentarios sobre el CNAF será muy bienvenida.

73 de EA4JGC (`IM99UF`)
