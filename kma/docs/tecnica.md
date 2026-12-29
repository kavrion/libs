# kma — diseño técnico

## 1. Objetivo

`kma` valida el contenedor `.kmod` antes de que el cargador del kernel reserve
memoria o ejecute código. El crate separa dos niveles:

1. `Elf::parse`: validación estructural de un ELF64 `ET_REL` / `EM_X86_64`.
2. `Module::parse`: validación del formato KMA (secciones obligatorias,
   metadatos, firma, símbolos y relocaciones).

`Module::resolve` es una simulación: comprueba que las relocaciones podrían
aplicarse con una tabla de imports y un mapa de direcciones, pero no escribe
bytes ni mapea páginas.

## 2. Modelo de seguridad

- La entrada es no confiable. Todo offset, longitud, producto y suma se
  comprueba antes de usarse.
- No hay `unsafe`; no se crean punteros ni se interpretan direcciones.
- No hay `unwrap`/`expect`/`panic!`/`todo!` en el camino de parseo.
- Las asignaciones dinámicas están acotadas por `Limits`; `SHT_RELA` usa
  `try_reserve` y devuelve `AllocationFailed`.
- Los errores son `Copy` y no dependen del lifetime de la entrada.
- La firma no se valida aquí: `Signature` solo comprueba el sobre de 80 bytes.
  El cargador no debe ejecutar código sin la verificación Ed25519 de KMA-M1.
- Los nombres ELF se escanean con un máximo (1024 B por sección, 4096 B por
  símbolo) para que una string table hostil no convierta el parseo en trabajo
  cuadrático.

### Límites por defecto

| Límite | Valor |
|---|---:|
| `max_file_size` | 32 MiB |
| `max_sections` | 256 |
| `max_section_size` | 32 MiB |
| `max_symbols` | 8192 |
| `max_relocations` | 65536 |
| `max_meta_len` | 64 KiB |
| `max_string_len` | 1024 B |
| `max_dependencies` | 64 |
| `max_params` | 64 |
| `max_section_align` | 4096 |

Los valores son configurables; la política del kernel puede reducirlos.

## 3. Orden de validación ELF

`Elf::parse` ejecuta, en orden:

1. Tamaño de entrada y `e_ident` (magic, clase, endianness, versión, OS ABI,
   padding).
2. Cabecera: `ET_REL`, `EM_X86_64`, versión 1, `e_entry = 0`, `e_flags = 0`,
   `e_ehsize = 64`, `e_shentsize = 64`, ausencia de program headers.
3. Tabla de secciones: `e_shoff` alineado a 8 y dentro del fichero; soporte de
   numeración extendida (`e_shnum == 0`, `e_shstrndx == SHN_XINDEX`).
4. Sección nula y `shstrtab`.
5. Cada sección:
   - nombre UTF-8 no vacío y único;
   - `sh_addr == 0` (propio de `ET_REL`);
   - sin `SHF_TLS`, `SHF_COMPRESSED` ni `W|X`;
   - tipos y nombres prohibidos;
   - `sh_offset + sh_size` dentro del fichero (salvo `SHT_NOBITS`);
   - alineación potencia de dos, dentro del límite y aplicada al offset;
   - `sh_entsize` coherente con el tipo y divisor del tamaño;
   - sin solapes de datos entre secciones ni con la cabecera o la tabla de
     cabeceras.
6. Enlaces: `.symtab` -> `SHT_STRTAB`; `SHT_RELA` -> `SHT_SYMTAB` y sección
   destino válida; límites de símbolos y relocaciones.

Los tipos explícitamente rechazados son `SHT_REL` (solo se admite `RELA`),
`SHT_DYNAMIC`, `SHT_DYNSYM`, `SHT_INIT_ARRAY`, `SHT_FINI_ARRAY`,
`SHT_PREINIT_ARRAY`, `SHT_SYMTAB_SHNDX`, `SHT_GNU_verdef`, `verneed` y
`versym`. `SHT_NOTE` se rechaza si es ejecutable.

## 4. Metadatos v1

`parse_meta` valida:

- `magic == "KMA\0KMA\0"` y `meta_version == 1`;
- `header_len >= 100` y dentro de `.kma.meta`;
- `abi_major != 0`, `reserved == 0`, flags solo con bits 0 y 1;
- strings UTF-8, sin NUL, con límite por campo y offset >= `header_len`;
- arrays de dependencias y parámetros dentro de la sección y sin nombres
  duplicados; el rango semver se conserva como cadena y no se interpreta en
  M0;
- `build_id` y `vermagic` presentes.

La cabecera puede crecer: si `header_len > 100`, los bytes extra se ignoran y
los offsets deben apuntar después de `header_len`. Un `meta_version` distinto
se rechaza con `UnsupportedMetaVersion`; la compatibilidad futura requiere un
parser nuevo, no una interpretación laxa.

`check_abi` exige `abi_major` igual y `abi_minor` del módulo menor o igual que
el del kernel. `check_vermagic` compara el hash de versión/ABI/config.

## 5. Símbolos

Reglas principales:

- tabla `SHT_SYMTAB` única, `sh_entsize = 24`, `sh_info` en `1..=count`;
- símbolo 0 completamente nulo;
- binding `LOCAL`, `GLOBAL` o `WEAK`, ordenado según `sh_info`;
- tipos `NOTYPE`, `OBJECT`, `FUNC`, `SECTION`, `FILE`;
- TLS y COMMON rechazados;
- visibilidad de 0 a 3 y bits reservados a cero;
- símbolo indefinido con valor y tamaño cero;
- símbolo definido con `value + size` dentro de su sección;
- símbolo `SECTION` con valor y tamaño cero; `FILE` absoluto.

## 6. Relocaciones

Solo se admiten:

| Tipo | Número | Ancho | Comprobación |
|---|---:|---:|---|
| `R_X86_64_64` | 1 | 8 | resultado en `0..=u64::MAX` |
| `R_X86_64_PC32` | 2 | 4 | `S + A - P` en `i32` |
| `R_X86_64_PLT32` | 4 | 4 | igual que `PC32` (enlace estático) |
| `R_X86_64_32` | 10 | 4 | resultado en `0..=u32::MAX` |
| `R_X86_64_32S` | 11 | 4 | resultado en `i32` |

Cada entrada valida:

1. `r_info` con índice de símbolo distinto de cero y dentro de `.symtab`;
2. símbolo indefinido local rechazado;
3. `r_offset + width <= sección destino`;
4. en `resolve`, símbolo definido o import presente;
5. compatibilidad de tipo (`Function`/`Data`/`Opaque`, con `NOTYPE` comodín);
6. colocación de la sección destino y de la sección del símbolo;
7. alineación de cada placement y ausencia de solapes;
8. rango de 32 bits según el tipo.

La resolución no modifica el binario. El cargador repetirá la aritmética sobre
la imagen mapeada y aplicará la escritura en la fase correspondiente.

## 7. Errores

`KmaError` distingue, entre otros:

- truncación, desbordamiento aritmético y límites;
- cabecera/sección/símbolo/relocación inválidos;
- sección prohibida, TLS, W+X, comprimida o solapada;
- metadatos: magic, versión, header, strings, flags, ABI y vermagic;
- firma ausente o con tamaño incorrecto;
- imports ausentes, duplicados o de tipo incompatible;
- placements ausentes, duplicados, desalineados o solapados.

Implementa `Display` y `core::error::Error`.

## 8. Cargador y fixture

`repos/core/src/kma/` consume este crate: `repos/core/src/kma_image.rs` planifica la imagen
y `loader.rs`/`manager.rs` completan el camino de ejecución (el camino de
arranque es `run` one-shot; `KmaManager` implementa el lifecycle M3 con slots
independientes, descarga, cuotas, rollback e instrumentación). El camino
one-shot hace:

1. `Module::parse` con límites reducidos (1 MiB, 64 secciones, 1024 símbolos,
   4096 relocaciones).
2. ABI 1.0, `vermagic` fijo y rechazo de dependencias, parámetros, SMP,
   `NO_UNLOAD` y cualquier símbolo indefinido (imports).
3. Plan de cinco páginas (`.text`, `.rodata`, `.data`, `.bss`, `.kma.meta`) en
   la ventana `0xffff_9000_0000_0000`.
4. `Module::resolve(&[], &placements)` valida rangos y solapes; después se
   escriben las relocaciones locales en la imagen.
5. Se valida el descriptor `kma_module` (40 B, `init`/`exit` dentro de
   `.text`, nombre UTF-8 en `.rodata`, ABI y flags) y se remapea la ventana:
   `.text` RX, `.rodata`/`.kma.meta` R, `.data`/`.bss` RW.
6. `init` debe devolver `0x4b4d41`; se llama a `exit` y se liberan tablas y
   frames.

`fixtures/demo.c` es la fuente del fixture. `regenerate.sh` compila con
`-fno-pic -fno-pie -mcmodel=kernel`, elimina las secciones que la lista blanca
KMA no admite y añade `.kma.meta`/`.kma.signature` con `objcopy`. El test
`tests/fixture.rs` comprueba el binario commiteado y su resolución con el mismo
layout de páginas que usa el cargador.

## 9. Pendiente

- Quiescencia SMP real (épocas por CPU/TLB shootdown) y validación en
  hardware; el lifecycle, cuotas y teardown de `KmaManager` ya están probados
  en host.
- Ampliar la superficie real de exports/servicios (`kma_log`/alloc/DMA);
  `KmaManager`, stats/eventos ya están integrados en `repos/core/src/kma/` y
  `repos/services/src/kma.rs`.
- Fuzzing con cobertura (`cargo-fuzz`/AFL); el crate ya incluye fuzzing
  determinista de host en `tests/mutations.rs` y `repos/core/src/kma/tests/fuzz.rs`.
