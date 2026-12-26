# Borrador: Comunidad URE / EA (Español)

> **Borrador, no publicable.** Corregido al estado de `89fced2` ([auditoría](../qa/WAVE_1_31_AUDIT.md)). No publicar hasta que el repositorio sea público y haya capturas reales.

**Título:** CQ (`cq-sentinel`): motor SDR en Rust, en desarrollo

---

Hola colegas,

Soy Pablo, **EA4JGC** (`IM99UF`). Estoy desarrollando **CQ** (`github.com/pescrv/cq`), un motor SDR libre (**AGPL-3.0-or-later**, `cq-protocol` **MIT OR Apache-2.0**) en Rust para estaciones desatendidas con **RTL-SDR Blog V4** (de momento vía `rtl_tcp`). Está sin terminar.

- Funciona: espectro, escaneo, grabación IQ y decodificación ADS-B con señal real.
- Parcial: APRS (55/100 en el fichero de ruido creciente de `gen_packets`), FT8 (`ft8sim`: 10/10 a -15 dB, 2/10 a -18 dB), cascada en CQ Studio.
- Todavía no: audio ni decodificadores en `serve`, MCP sobre hardware real, `watch`, USB nativo, repetidores en paralelo, exportación ADIF, pasadas Meteor.

El plan de bandas España / IARU Región 1 está en `bandplans/itu-r1-es.toml`; las correcciones se agradecen mediante *issues*, sin necesidad de Git ni Rust.

73 de EA4JGC (`IM99UF`)
