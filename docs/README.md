# kernel-libs — documentación

`docs/` es el portal de navegación de las librerías puras del kernel Kavrion.
`kernel-libs` agrupa lógica reutilizable que no necesita privilegios ni
hardware: cpio `newc` para initramfs, parser/validador/cargador ELF64,
lector PE/COFF para el initramfs embebido del KBI, parser/validador KMA en el
subcrate `kma/`, helpers de texto UTF-8 y un modelo de terminal con scrollback y
SGR básico.

La carpeta separa tres responsabilidades: este índice (navegación),
`tecnica.md` (índice de las páginas de diseño, validaciones y errores) y
`estructura.md` (árbol, límites y dónde añadir módulos). El código está en
`src/`; los 62 tests de host viven en
`#[cfg(test)] mod tests` de cada módulo y en `src/pe/tests.rs`; el subcrate
`kma/` añade 38 tests host propios. No hay tests de guest en este repo.

## Cómo usar esta carpeta

| Necesitas | Empieza por | Después |
|---|---|---|
| Entender el alcance y las interfaces | [`proposito-y-capa.md`](proposito-y-capa.md) | [`interfaces.md`](interfaces.md) y [`tecnica/05-errores-tests-estado.md`](tecnica/05-errores-tests-estado.md) §1 y §7 |
| Parsear o construir un initramfs cpio | [`tecnica/01-cpio.md`](tecnica/01-cpio.md) §4 | [`../src/cpio.rs`](../src/cpio.rs) |
| Validar o cargar un ELF64 | [`tecnica/02-elf.md`](tecnica/02-elf.md) §2 | [`../src/elf.rs`](../src/elf.rs) |
| Localizar una sección del KBI en un PE cargado | [`tecnica/03-pe-kbi.md`](tecnica/03-pe-kbi.md) §6 | [`../src/pe.rs`](../src/pe.rs) |
| Parsear o validar un módulo KMA | [`../kma/README.md`](../kma/README.md) | [`../kma/docs/tecnica.md`](../kma/docs/tecnica.md) |
| Manejar texto UTF-8 o números | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §3 | [`../src/text.rs`](../src/text.rs) |
| Modelar pantalla, scrollback o SGR | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §5 | [`../src/term.rs`](../src/term.rs) |
| Añadir un módulo o variante | `estructura.md` §3 | Tests del módulo |
| Saber qué falta o qué es deuda | [`tecnica/05-errores-tests-estado.md`](tecnica/05-errores-tests-estado.md) §9 | Este documento, sección de límites |

Regla de lectura: `docs/README.md` orienta; `tecnica.md` es el índice de las
páginas que definen el contrato de cada parser; `estructura.md` explica el mapa
físico y los límites de tamaño. No copies aquí tablas completas de errores ni
el árbol de archivos.

## Inventario de documentos

| Documento | Qué contiene | Cuándo usarlo | A quién sirve | Secciones clave |
|---|---|---|---|---|
| [`../README.md`](../README.md) | Índice del repositorio | Enlaces a las páginas de `docs/` | Primera lectura | Enlaces |
| [`proposito-y-capa.md`](proposito-y-capa.md) | Propósito, capa, dependencias y workspace. | Primera lectura del crate. | Implementador, reviewer, integrador. | Propósito, Capa, Dependencias |
| [`interfaces.md`](interfaces.md) | Tabla de API por módulo (`cpio`, `elf`, `pe`, `kma`, `text`, `term`) y enlace al subcrate. | Para consultar la API pública. | Implementador e integrador. | Interfaces principales |
| [`estado-y-roadmap.md`](estado-y-roadmap.md) | Estado, cobertura, limitaciones conocidas y próximos pasos. | Para revisar deuda o planificar cambios. | Implementador y reviewer. | Estado, Próximos pasos |
| [`build-y-testing.md`](build-y-testing.md) | Comandos de test y clippy. | Antes de validar un cambio. | Implementador y CI. | Cómo probar |
| [`licencia.md`](licencia.md) | Licencia doble y archivos de licencia. | Para distribución. | Integrador. | Licencia |
| [`tecnica.md`](tecnica.md) | Índice de las páginas técnicas y regla de lectura. | Para localizar el contrato por tema. | Implementador y reviewer. | Tabla de páginas |
| [`tecnica/01-cpio.md`](tecnica/01-cpio.md), [`02-elf.md`](tecnica/02-elf.md), [`03-pe-kbi.md`](tecnica/03-pe-kbi.md), [`04-texto-terminal.md`](tecnica/04-texto-terminal.md), [`05-errores-tests-estado.md`](tecnica/05-errores-tests-estado.md) | Contrato detallado por tema: cpio, ELF, PE/KBI, texto/terminal y estado. | Para tocar un formato, una validación o un caso de error. | Implementador y reviewer. | §1, §2, §3, §4, §5, §6, §7, §8, §9 |
| [`estructura.md`](estructura.md) | Árbol, responsabilidad de cada archivo, dónde añadir módulos/tests, deuda de tamaño y qué no debe entrar. | Antes de crear un módulo, mover código o añadir dependencias. | Implementador e integrador. | §2 Responsabilidad, §3 Dónde añadir, §4 Tests, §5 Qué no entra |

El repo no tiene `tests/`, `benches/`, `examples/` ni binarios. La API pública
se declara en [`../src/lib.rs`](../src/lib.rs); cada módulo es independiente y
sin estado global.

## Mapa orientado a tareas

| Pregunta real | Documento y sección | Código | Test |
|---|---|---|---|
| ¿Cómo parseo un initramfs y busco una entrada? | [`tecnica/01-cpio.md`](tecnica/01-cpio.md) §4.2-§4.3 | [`../src/cpio.rs`](../src/cpio.rs) (`CpioArchive::parse`, `find`) | `parses_synthetic_archive`, `parses_header_fields_and_padding` |
| ¿Cómo construyo un cpio para un fixture? | [`tecnica/01-cpio.md`](tecnica/01-cpio.md) §4.4 | [`../src/cpio.rs`](../src/cpio.rs) (`CpioBuilder`) | `builder_roundtrip`, `builder_assigns_distinct_inodes` |
| ¿Qué error devuelve un cpio truncado o mal alineado? | [`tecnica/01-cpio.md`](tecnica/01-cpio.md) §4.5 | [`../src/cpio.rs`](../src/cpio.rs) (`CpioError`) | `rejects_truncated_header`, `rejects_truncated_name_and_data`, `rejects_bad_alignment_padding` |
| ¿Cómo valido un ELF antes de mapear páginas? | [`tecnica/02-elf.md`](tecnica/02-elf.md) §2.3 | [`../src/elf.rs`](../src/elf.rs) (`validate`, `validate_image`) | `parses_and_validates_synthetic_exec`, `rejects_segment_outside_file`, `rejects_unmapped_entry` |
| ¿Cómo cargo los `PT_LOAD` y pongo a cero el `.bss`? | [`tecnica/02-elf.md`](tecnica/02-elf.md) §2.4 | [`../src/elf.rs`](../src/elf.rs) (`SegmentSink`, `load_segments`) | `loads_two_segments_and_zeroes_bss` |
| ¿Se soportan `ET_DYN` y `PT_INTERP`? | [`tecnica/02-elf.md`](tecnica/02-elf.md) §2.1 y §2.4 | [`../src/elf.rs`](../src/elf.rs); el bias e intérprete viven en `repos/services/src/dynamic/mod.rs` | `loads_et_dyn_images`, `rejects_non_executable_type` |
| ¿Cómo encuentro `.kavrion` en el PE cargado? | [`tecnica/03-pe-kbi.md`](tecnica/03-pe-kbi.md) §6.2 | [`../src/pe.rs`](../src/pe.rs) (`PeImage::parse`, `find_section`) | `parses_pe32_plus_and_finds_embedded_section`, `parses_pe32_images` |
| ¿Qué valida el parser PE antes de devolver un rango? | [`tecnica/03-pe-kbi.md`](tecnica/03-pe-kbi.md) §6.3 | [`../src/pe.rs`](../src/pe.rs) (`PeError`, `SectionRange`) | `rejects_truncated_optional_header_and_section_table`, `rejects_section_outside_image`, `rejects_section_past_size_of_image` |
| ¿Cómo se resuelven symlinks del cpio en `execve`? | [`tecnica/01-cpio.md`](tecnica/01-cpio.md) §4.3 | [`../src/cpio.rs`](../src/cpio.rs) (`is_symlink`); `repos/services/src/exec/mod.rs` | `execve` tests, `ash-smoke.py` |
| ¿Cómo trunco un texto sin partir un codepoint? | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §3 | [`../src/text.rs`](../src/text.rs) (`truncate_at`) | `truncation_keeps_char_boundaries` |
| ¿Cómo calculo el ancho de una cadena en terminal? | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §3 | [`../src/text.rs`](../src/text.rs) (`char_width`, `display_width`) | `widths_cover_narrow_wide_and_combining` |
| ¿Cómo parseo números con prefijo o separadores? | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §3 | [`../src/text.rs`](../src/text.rs) (`parse_u64`) | `parses_numbers`, `rejects_invalid_numbers` |
| ¿Cómo modelo scrollback y wrapping diferido? | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §5.2 | [`../src/term.rs`](../src/term.rs) (`Terminal`) | Tests de `term` (9) |
| ¿Qué secuencias SGR se interpretan y cuáles se ignoran? | [`tecnica/04-texto-terminal.md`](tecnica/04-texto-terminal.md) §5.2 | [`../src/term.rs`](../src/term.rs) (`Sgr`, `AnsiColor`) | Tests de SGR y secuencias desconocidas |
| ¿Dónde añado un módulo o una variante de formato? | `estructura.md` §3 | `../src/<dominio>.rs` | `#[cfg(test)] mod tests` |
| ¿Por qué `cpio.rs` y `elf.rs` no deben crecer más? | `estructura.md` §3 "Deuda de modularización" | [`../src/cpio.rs`](../src/cpio.rs), [`../src/elf.rs`](../src/elf.rs) | Revisión de tamaño en CI |
| ¿Qué usa el kernel de este crate hoy? | [`tecnica/05-errores-tests-estado.md`](tecnica/05-errores-tests-estado.md) §9 | `repos/services/src/user.rs`, `repos/services/src/exec/mod.rs`, `repos/services/src/vfs/mod.rs`, `repos/services/src/dynamic/mod.rs`, `repos/kernel/src/bin/uefi.rs` | Smokes de arranque, KBI y ejecución |

## Mapa de módulos y entry points

| Módulo | Archivo(s) | Responsabilidad | API pública | Tests |
|---|---|---|---|---|
| Raíz | [`../src/lib.rs`](../src/lib.rs) | `no_std` fuera de tests, `alloc`, `forbid(unsafe_code)` y declaración de módulos. | `cpio`, `elf`, `pe`, `term`, `text` | 0 |
| `cpio` | [`../src/cpio.rs`](../src/cpio.rs) | Parser y constructor `newc` (`070701`): cabecera de 110 bytes, nombres NUL/UTF-8, alineación a 4 y trailer. | `CpioArchive::{parse, entries, find, len, is_empty}`, `CpioEntry`, `CpioBuilder`, `CpioError`, `MAGIC`, `HEADER_SIZE`, `S_IF*`, `DEFAULT_*_MODE` | 14 |
| `elf` | [`../src/elf.rs`](../src/elf.rs) | Parser, validación y carga de segmentos ELF64 little-endian x86_64. | `Elf64Header::{parse, validate, validate_image, entry, program_header, program_headers, load_segments}`, `ProgramHeader`, `ProgramHeaders`, `SegmentSink`, `ElfError`, `ET_*`, `PT_*`, `PF_*` | 16 |
| `pe` | [`../src/pe.rs`](../src/pe.rs) y [`../src/pe/tests.rs`](../src/pe/tests.rs) | Parser PE/COFF de imágenes cargadas: cabeceras DOS/PE/optional, tabla de secciones y búsqueda por nombre con límites de RVA y tamaño. | `PeImage::{parse, find_section, section, sections, bytes, image_base, size_of_image, section_alignment, file_alignment, machine, section_count, is_pe32_plus}`, `SectionHeader`, `SectionRange`, `Sections`, `PeError`, `KAVRION_INITRD_SECTION` | 15 |
| `text` | [`../src/text.rs`](../src/text.rs) | Helpers puros de UTF-8, ancho, truncado, espacios, números y escape. | `utf8_len`, `truncate_at`, `char_width`, `display_width`, `split_whitespace`, `parse_u64`, `escape`, `escape_into` | 7 |
| `term` | [`../src/term.rs`](../src/term.rs) | Rejilla de pantalla, cursor, wrapping diferido, scroll, scrollback acotado y SGR básico. | `Terminal::{new, write_str, put_char, line, row_text, cursor, sgr, scrollback_len, scrollback_line, scrollback_lines}`, `Sgr`, `AnsiColor`, `TermError`, `TAB_STOP`, `MAX_CELLS` | 9 |

Total: **62 tests de host** (15 PE, 14 cpio, 16 ELF, 9 terminal, 7 texto).

## Superficie pública y contratos estables

- El crate es `no_std` fuera de tests, usa `alloc` para las estructuras
  dinámicas y declara `#![forbid(unsafe_code)]`. No tiene dependencias, ni
  siquiera `kavrion-abi`; compila aislado para host y para
  `x86_64-unknown-none`.
- `CpioArchive<'a>` presta nombres y datos del slice de entrada; solo la lista
  de entradas usa `alloc`. El parser exige trailer, rechaza padding distinto de
  cero, nombres no UTF-8 o con NUL interior y desbordamientos.
- `CpioBuilder` escribe registros de forma incremental, asigna inodos desde 1 y
  añade el trailer en `finish()`. Los modos por defecto están en
  `DEFAULT_FILE_MODE`, `DEFAULT_DIR_MODE` y `DEFAULT_SYMLINK_MODE`.
- `Elf64Header::validate_image` comprueba cabecera, tabla de segmentos, rangos
  de fichero, alineación, al menos un `PT_LOAD` y que `e_entry` caiga en uno.
  `load_segments` hace un preflight de todos los `PT_LOAD` antes de escribir:
  una imagen malformada deja el sink intacto. Un error del sink detiene la carga,
  pero no deshace las escrituras anteriores.
- `SegmentSink` recibe `write(vaddr, data)` y `zero(vaddr, len)`. En `ET_DYN`,
  `p_vaddr` y `e_entry` son relativos a la base de carga; aplicar el bias es
  responsabilidad del sink o del loader que lo envuelve.
- `PeImage::parse` valida `MZ`, la firma PE, el optional header PE32/PE32+,
  `SectionAlignment`/`FileAlignment` y la tabla completa de secciones.
  `find_section` compara el campo de ocho bytes (con cola de ceros) y devuelve
  `SectionRange { rva, offset, size }`; `size` es `VirtualSize` o
  `SizeOfRawData` si el primero es cero. El rango se rechaza si `RVA + size`
  sale de `SizeOfImage` o del slice cargado. `KAVRION_INITRD_SECTION` es
  `.kavrion`, el nombre que cabe en el campo PE para el lógico
  `.kavrion.initrd`.
- `Terminal` acota la rejilla a `MAX_CELLS` (1 048 576), usa un `char` por celda
  y mantiene atributos SGR globales. Reconoce `ESC [ ... m` básico y consume sin
  imprimir las secuencias CSI desconocidas y los colores extendidos.
- `text` no asigna en las funciones de consulta; `parse_u64` acepta decimal,
  `0x`, `0o`, `0b`, separadores `_` y rechaza signos, cadenas vacías y overflow.

Ejemplo de lectura de un initramfs sin copiar los datos:

```rust
use kernel_libs::cpio::CpioArchive;

fn init_bytes(image: &[u8]) -> Option<&[u8]> {
    let archive = CpioArchive::parse(image).ok()?;
    let entry = archive.find("init")?;
    entry.is_file().then_some(entry.data)
}
```

El préstamo es intencional: el cargador del kernel puede pasar el slice del
initramfs y usar `entry.data` sin una copia intermedia.

## Integración actual

`kernel` es el único consumidor de este crate:

- `repos/services/src/user.rs` usa `CpioArchive` y `Elf64Header::load_segments` para
  cargar `init` y construir el stack SysV.
- `repos/services/src/exec/mod.rs` usa `CpioArchive` y `Elf64Header::parse` para
  resolver el programa y sus symlinks antes de cargar la imagen.
- `repos/services/src/vfs/mod.rs` usa `CpioArchive` para montar el initramfs read-only
  como `CpioFs` en `/usr`, `/lib` y `/lib64`.
- `repos/services/src/dynamic/mod.rs` usa los tipos y constantes ELF para `PT_INTERP`,
  `ET_DYN`, auxv y el intérprete dinámico; la lógica de placement es del kernel,
  no de `kernel-libs`.
- `repos/kernel/src/bin/uefi.rs` usa `PeImage::parse` y `KAVRION_INITRD_SECTION`
  sobre su propio rango `LoadedImage` para preferir el initramfs embebido del
  KBI; si no hay sección, cae al fichero `EFI\BOOT\initramfs.cpio`.
- `term` y `text` están implementados y probados, pero todavía no tienen un
  consumidor dentro del kernel; son candidatos para la consola y el shell.

La integración de cpio y ELF ya no es “trabajo futuro”: es parte del arranque y
del camino de `execve` actual.

## Tests y verificación

| Tipo | Qué cubre | Comando |
|---|---|---|
| Host (61) | Cpio válido/truncado/padding/trailer, ELF sintético y carga, PE32/PE32+ con secciones y errores, texto UTF-8/números y terminal/SGR. | `cargo test -p kernel-libs --offline` |
| Compilación bare-metal | Que el crate compila sin `std` para el target del kernel. | `cargo check -p kernel-libs --target x86_64-unknown-none --offline` |
| Lint | Ausencia de avisos en el crate y sus tests. | `cargo clippy -p kernel-libs --all-targets --offline -- -D warnings` |
| Integración externa | Initramfs, `execve`, `CpioFs`, `ld.so`, bash y coreutils a través del kernel. | Smokes de `repos/tests` |

Comandos de integración, desde la raíz del workspace y con la imagen generada
antes con `cargo xtask image`:

```bash
bash repos/tests/userland/build.sh
./repos/tests/qemu/boot-smoke.sh esp
./repos/tests/qemu/build-kbi.sh esp/EFI/BOOT/BOOTX64.EFI \
  repos/tests/userland/build/initramfs.cpio /tmp/kbi.efi
mkdir -p /tmp/kbi-esp/EFI/BOOT
cp /tmp/kbi.efi /tmp/kbi-esp/EFI/BOOT/BOOTX64.EFI
./repos/tests/qemu/boot-smoke.sh /tmp/kbi-esp   # solo el KBI, sin cpio externo
python3 repos/tests/qemu/interactive-smoke.py esp
python3 repos/tests/qemu/ash-smoke.py esp
python3 repos/tests/qemu/bash-smoke.py esp
python3 repos/tests/qemu/dyn-smoke.py esp
python3 repos/tests/qemu/filemap-smoke.py esp
```

Los smokes de busybox/bash se saltan si falta el fixture correspondiente. Este
repo no lanza QEMU; la cobertura de hardware y userland pertenece a
`repos/tests` (`kernel-tests`).

## Límites, deuda y próximos pasos

- `cpio` solo soporta `newc` `070701`; no hay CRC `070702`. Los nombres deben ser
  UTF-8 y los tamaños son de 32 bits por el formato. No se reconstruyen
  hardlinks por `(dev, ino)` ni se modelan nodos de dispositivo.
- `elf` cubre ELF64 little-endian x86_64, `ET_EXEC`/`ET_DYN` y `PT_LOAD`. No
  procesa secciones, símbolos, relocaciones ni COW. `PT_INTERP`, `PT_TLS` y
  `PT_GNU_STACK` se exponen como constantes/cabeceras, pero el cargador
  dinámico completo vive en `repos/services/src/dynamic/mod.rs`.
- `load_segments` no es transaccional: un error del sink deja las escrituras
  anteriores hechas. El preflight evita los errores de formato, no los fallos de
  mapeo del consumidor.
- `pe` direcciona imágenes ya cargadas en memoria: usa RVA y `VirtualSize`, no
  `PointerToRawData`, así que no sirve para leer un PE directamente del
  filesystem. No procesa relocaciones, símbolos ni la tabla de strings COFF;
  el nombre lógico `.kavrion.initrd` se guarda truncado como `.kavrion` porque
  el campo PE es de ocho bytes.
- `term` usa un `char` por celda (los anchos ocupan una celda), no implementa
  `CUP`/`ED`/`EL`, no soporta colores de 256/truecolor y mantiene los atributos
  globales, no por celda.
- `text` aproxima el ancho de terminal por rangos; no es un motor Unicode
  completo.
- Deuda de tamaño: `src/cpio.rs` (825 líneas) y `src/elf.rs` (827 líneas)
  superan el límite duro de 800. Deben dividirse por responsabilidad antes de
  añadir más código. `src/pe.rs` queda en 421 líneas y sus tests en
  `src/pe/tests.rs` (342), dentro del límite blando.
- El arranque actual y el camino de `execve` usan cpio y ELF en `CpioFs`
  (`repos/fs/src/cpio_fs.rs`), `repos/services/src/vfs/mod.rs`,
  `repos/services/src/exec/mod.rs` y el loader dinámico
  (`repos/services/src/dynamic/mod.rs`); el stub UEFI usa `pe` para el KBI.
  ext4 RO/RW, overlay y particiones viven en `repos/fs` (`kernel-fs`) y
  `libs/ext4-ro`, no en este crate. La consola y el shell aún no consumen
  `term` ni `text`.

## Documentos relacionados y reglas de dependencia

Dentro del workspace, por nombre:

- `repos/kernel/docs/` (portal en `repos/kernel/docs/README.md`): uso de cpio/ELF
  en `repos/services/src/user.rs`, `repos/services/src/exec/mod.rs`,
  `repos/services/src/vfs/mod.rs` y `repos/services/src/dynamic/mod.rs`, y de
  `pe` en el stub UEFI (`repos/kernel/src/bin/uefi.rs`).
- `repos/fs/docs/README.md`: VFS y filesystems que consumen las entradas cpio
  a través del kernel.
- `repos/tests/userland/README.md` y `repos/tests/qemu/README.md`: fixtures
  cpio/ELF, constructor KBI (`build-kbi.sh`) y smokes de userland.
- [`docs/estado-y-roadmap.md`](../../../docs/estado-y-roadmap.md),
  [`docs/estructura.md`](../../../docs/estructura.md) y
  [`docs/build-y-pruebas.md`](../../../docs/build-y-pruebas.md): estado del
  workspace, organización y validación.
- [`repos/kernel/docs/tecnica/03-memoria-y-page-cache.md`](../../kernel/docs/tecnica/03-memoria-y-page-cache.md)
  y [`repos/kernel/docs/tecnica/01-arranque-y-abi.md`](../../kernel/docs/tecnica/01-arranque-y-abi.md):
  loader dinámico, `execve` y contexto de ELF/cpio.
- [`libs/README.md`](../../../libs/README.md): convención de extracción de
  librerías puras y candidatos fuera de este crate.

Reglas de dependencia:

```text
kernel-libs -> (nada)
kernel -> kernel-libs (cpio/ELF en userland; pe en el stub UEFI; term/text aún sin consumidor)
```

`kernel-libs` no depende de `kavrion-abi`, `kernel-core`, `kernel-fs` ni de
crates externos. No hay ciclos y el crate debe poder compilar y testear aislado.

## Cómo mantener este índice

1. Si añades, renombras o eliminas un documento, actualiza el inventario y el
   mapa de tareas en el mismo cambio.
2. Si añades un módulo, una variante de formato o un test relevante, actualiza
   la tabla de módulos, el total de tests y la sección de límites.
3. Si cambias el contrato de cpio/ELF/PE, actualiza las páginas de `tecnica/`
   §2/§4/§6, los tests de casos válidos y truncados, y este índice.
4. Si el contrato del KBI cambia (nombre de sección, flags o VMA), actualiza
   [`tecnica/03-pe-kbi.md`](tecnica/03-pe-kbi.md) §6,
   `repos/tests/qemu/build-kbi.sh` y la documentación de `kernel`.
5. Si `term` o `text` empiezan a usarse en el kernel, actualiza la sección de
   integración y los smokes asociados.
6. Verifica los enlaces relativos (`../src/...`, `../README.md`, `tecnica.md`,
   `tecnica/`, `estructura.md`). No uses rutas absolutas locales ni datos de
   entorno.

Actualización 2026-12-30: 62 tests (61 unitarios + `tests/parser_fuzz.rs` de fuzz determinista de parsers).
