# Estado y roadmap

Detalle canónico: [§8 Pruebas](tecnica/05-errores-tests-estado.md#8-pruebas) y [§9 Próximos pasos](tecnica/05-errores-tests-estado.md#9-próximos-pasos).

## Estado

Implementado y probado en host con 61 tests del crate base (15 PE, 14 cpio,
16 ELF, 9 terminal, 7 texto) y 38 del subcrate `kma`:

- Cpio newc: parseo de cabeceras `070701`, nombres NUL y UTF-8, alineación a
  4 bytes, trailer obligatorio y rechazo de truncados, hex inválido, padding
  distinto de cero y cola no nula. Constructor incremental con inodos
  automáticos, ficheros, directorios y symlinks.
- Cabeceras ELF64 sintéticas: parseo, validación de máquina/tipo/tamaños,
  segmentos `PT_LOAD`, rangos de fichero, alineación y entrada mapeada.
- Carga ELF64 con `SegmentSink`: dos `PT_LOAD`, copia de `p_filesz`, puesta a
  cero del `.bss`, retorno de `e_entry`, `ET_EXEC` y `ET_DYN`, y rechazo de
  offsets fuera de rango o con desbordamiento antes de escribir.
- PE/COFF cargado en memoria: cabeceras DOS/PE/optional PE32 y PE32+,
  tabla de secciones, búsqueda de `.kavrion` (nombre PE de ocho bytes para
  `.kavrion.initrd`), `VirtualSize` con fallback a `SizeOfRawData`, y rechazo
  de truncados, magic/tamaños/alineación inválidos, sección fuera de
  `SizeOfImage` o del slice, y nombres de más de ocho bytes.
- Helpers de texto con casos UTF-8 y de números con prefijos y overflow.
- Terminal con wrapping diferido, salto de línea, scroll, anillo de scrollback
  acotado y SGR básico (negrita, atenuado, inverso, 16 colores).

Limitaciones conocidas: cpio solo soporta newc `070701` (no CRC `070702`), los
nombres deben ser UTF-8 y los tamaños son de 32 bits (límite del formato). En
terminal, un `char` por celda (los caracteres anchos ocupan una celda), sin
secuencias de cursor (`CUP`, `ED`, `EL`) y sin colores de 256. El parser PE
direcciona imágenes ya cargadas en memoria (RVA), no ficheros sin mapear, y no
procesa relocaciones, símbolos ni la tabla de strings COFF: los nombres de
sección quedan limitados a los ocho bytes del campo PE. El contrato KBI usa
`.kavrion.initrd` como nombre lógico y `.kavrion` en la imagen.

## Próximos pasos

- Mantener la integración ya operativa de `CpioArchive` en el cargador de
  initramfs (`CpioFs`, `execve`) y validar cambios con los smokes.
- Reconstruir hardlinks por `(dev, ino)` y añadir helpers para nodos de
  dispositivo (`devmajor`/`devminor`/`rdev*`).
- Cursor addressing y borrado de pantalla/línea (`ESC [ ... H/J/K`).
- Colores indexados (256) y secuencias `38;5;n` / `38;2;r;g;b`.
- Validación de `PT_INTERP`/`PT_TLS` y de `e_entry` para `ET_DYN`.
- Mantener la integración ya operativa de `load_segments` con el mapeo de
  páginas del cargador (`repos/services/src/exec/mod.rs`,
  `repos/services/src/user.rs`).
