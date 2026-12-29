# Propósito y capa

Bibliotecas puras de kernel: cpio, ELF (parseo, validación y carga), PE/COFF
(secciones del KBI), parser KMA, texto y modelo de terminal. Sin dependencias externas, sin
`unsafe` y utilizables tanto en el kernel como en tests de host.

Documentación: [README.md](README.md) (índice y estado),
[tecnica.md](tecnica.md) (índice de diseño y cobertura) y
[estructura.md](estructura.md) (árbol y límites del repo).

## Propósito

Proporcionar la lógica compartida que no necesita privilegios ni hardware:

- **Cpio newc**: parseo y construcción de imágenes initramfs (`070701`), con
  validación estricta de cabeceras, nombres, alineación y trailer.
- **ELF64**: parseo, validación y carga de segmentos para el camino de
  `execve` (la documentación interna del proyecto (ABI)). La carga copia cada
  `PT_LOAD` y pone a cero el resto `.bss` mediante un `SegmentSink` que el
  cargador implementa.
- **PE/COFF**: lectura de cabeceras DOS/COFF/optional de una imagen ya cargada
  en memoria y búsqueda de una sección por nombre, con validación de tabla,
  RVA, tamaño, overflow y límites. Lo usa el stub UEFI para localizar el
  initramfs embebido del Kavrion Boot Image (KBI) en `.kavrion`.
- **KMA** (`kma/`): parser/validador no_std de módulos Kavrion (ELF64 `ET_REL`,
  `.kma.meta`, firma, símbolos y relocaciones) en un subcrate propio.
- **Texto**: utilidades UTF-8 (ancho de pantalla, truncado seguro, separación
  por espacios, `parse_u64` y escape de cadenas).
- **Terminal**: modelo de pantalla con cursor, wrapping, scroll y scrollback
  acotado, más un parser SGR básico para atributos ANSI.

## Capa

Biblioteca de apoyo, por encima de `kavrion-abi` conceptualmente pero sin
depender de ella. No toca hardware, no hace syscalls y no contiene estado global.

## Dependencias

- Rust `no_std` + `alloc` (entradas cpio, grid y scrollback).
- Ningún crate externo.
- Tests con `std` gracias a `#![cfg_attr(not(test), no_std)]`.

## Workspace

This repository is part of the Kavrion kernel workspace. The crate has no
cross-repo dependencies; check out the full workspace to run `cargo test` from
the workspace root.
