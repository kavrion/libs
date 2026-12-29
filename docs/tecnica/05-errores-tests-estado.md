# Errores, pruebas y estado

Los errores de cada formato se documentan en su página: [cpio](01-cpio.md)
§4.5, [ELF](02-elf.md) §2.5 y [PE/KBI](03-pe-kbi.md) §6.4. Esta página reúne
el alcance, las capas, las pruebas y los próximos pasos.

## 1. Alcance

`kernel-libs` agrupa lógica pura que el resto de kernel necesita pero que no
puede vivir en `kavrion-abi` (contrato) ni en `kernel-core` (privilegios). El
crate es
`#![no_std]` fuera de tests, usa `alloc` para las estructuras dinámicas y no
contiene `unsafe`.

## 7. Dependencias y capas

`kernel-libs` no depende de ningún crate, ni siquiera `kavrion-abi`; el cargador
y el shell adaptan sus tipos. El crate puede compilarse para `x86_64-unknown-none`
con `alloc`.

## 8. Pruebas

```sh
cargo test -p kernel-libs --offline
cargo clippy -p kernel-libs --all-targets --offline -- -D warnings
```

Cobertura actual: 61 tests de host (15 PE, 14 cpio, 16 ELF, 9 terminal,
7 texto).

- PE: imágenes sintéticas PE32 y PE32+, búsqueda de `.kavrion` y `.text`,
  iteración de secciones, `VirtualSize` cero con fallback a `SizeOfRawData`,
  nombres con cola de ceros y rechazo de DOS/PE/optional/alineación inválidos,
  cabeceras y tablas truncadas, sección fuera de `SizeOfImage` o del slice,
  `e_lfanew` enorme y nombres de más de ocho bytes;
- cpio: parseo sintético, roundtrip constructor/parser, nombres anidados y
  UTF-8, inodos automáticos, trailer con padding de ceros, imagen vacía y
  rechazo de truncados, magia/hex inválidos, padding distinto de cero, nombres
  inválidos, trailer ausente o con payload y cola no nula;
- layout de cabeceras (64/56) y offsets;
- imagen ELF sintética válida (parseo, `validate`, `validate_image`,
  iteración de segmentos);
- rechazo de magia, truncado, máquina, tipo, `phentsize`, segmento fuera de
  fichero y entrada no mapeada;
- carga con `SegmentSink` simulado: dos `PT_LOAD` (`ET_EXEC` y `ET_DYN`),
  copia de `p_filesz`, `.bss` puesto a cero y `e_entry` devuelto; rechazo de
  offset fuera del fichero, desbordamiento de offset y de rango de memoria
  (sin escrituras previas) y de máquina distinta de `EM_X86_64`;
- UTF-8, anchos, truncado, espacios, números y escape;
- geometría inválida, wrapping, `wrap_pending`, `\n`, scroll con anillo,
  scrollback acotado, SGR y secuencias desconocidas, tabulador y `\r`.

## 9. Próximos pasos

1. Mantener la integración ya operativa de `CpioArchive` en el cargador de
   initramfs (`rdinit`, `CpioFs` y `execve`).
2. Reconstruir hardlinks por `(dev, ino)` y añadir helpers para nodos de
   dispositivo usando `devmajor`/`devminor`/`rdev*`.
3. Añadir `CUP`/`ED`/`EL` para un emulador más completo.
4. Soportar colores de 256 y truecolor.
5. Modelar celdas con atributos por celda (hoy los atributos son globales).
6. Validar `PT_INTERP`, `PT_TLS` y las diferencias de `ET_DYN`.
7. Mantener la integración ya operativa de `load_segments` con el mapeo de
   páginas (`repos/services/src/exec/mod.rs`, `repos/services/src/user.rs`) y
   con el shell.
8. Añadir al parser PE la lectura de la tabla de strings COFF si algún día
   hace falta un nombre de sección lógico mayor de ocho bytes; hoy el contrato
   KBI fija `.kavrion`.

Volver al índice: [`tecnica.md`](../tecnica.md).
