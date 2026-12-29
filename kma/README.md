# kma — parser y validador de módulos Kavrion (KMA)

**Copyright (C) 2026 Kavrion - X - Xscriptor**

**Licencia:** `GPL-3.0-or-later OR LicenseRef-Kavrion-Commercial`

Subcrate del workspace dentro de `repos/libs/kma`, `no_std` + `alloc`,
sin dependencias externas, que implementa la parte host-testeable de KMA:
formato `.kmod`, parseo ELF64 `ET_REL`, metadatos `.kma.meta`, envoltorio
`.kma.signature`, tabla de símbolos y relocaciones con resolución simulada de
imports. El contrato del cargador y del lifecycle está en
[`repos/core/docs/tecnica/05-kma-m0.md`](../../core/docs/tecnica/05-kma-m0.md)
y [`repos/core/docs/tecnica/06-kma-m3.md`](../../core/docs/tecnica/06-kma-m3.md).

Incluye los primitivos de firma Ed25519, digest canónico y keyring; la carga
real vive en `repos/core/src/kma/` y `repos/core/src/kma_image.rs` (ventana
W^X, relocaciones, `init`/`exit`, lifecycle M3 con `KmaManager`, cuotas y
teardown), que consume este crate sin duplicar el parser. La documentación de
`kernel-core` describe M0-M3 y los límites SMP/hardware pendientes.

## Estado

| Área | Estado |
|---|---|
| ELF64 `ET_REL` / `EM_X86_64` | implementado y testado |
| `.kma.meta` v1 | implementado y testado |
| `.kma.signature` (64 + 16 B) | validación de presencia/tamaño y verificación Ed25519 vía `canonical_digest` |
| `.symtab` + `SHT_RELA` | implementado, whitelist y rangos |
| Resolución simulada de imports | implementada contra tabla del llamador |
| Firma Ed25519 | implementada (`crypto::ed25519`, firma y verificación) |
| Cargador M0/M1/M2, mapeo W^X, `init`/`exit` | implementado en `repos/core/src/kma/` y `repos/core/src/kma_image.rs` |
| Lifecycle M3, cuotas, stats/eventos, teardown | implementado en `repos/core/src/kma/` y probado en host; SMP real pendiente |
| Fuzzing determinista de host | `tests/mutations.rs` y `repos/core/src/kma/tests/fuzz.rs` (sin crates externos) |
| Fixture `kma-demo` | `fixtures/demo.kmod`, regenerable y testeado |

## Garantías

- `#![forbid(unsafe_code)]` y `#![cfg_attr(not(test), no_std)]`.
- Sin `unwrap`/`expect`/`panic!`/`todo!` en rutas de parseo; todos los fallos
  son variantes de `KmaError`.
- Todas las longitudes, offsets y productos se comprueban con aritmética
  checked antes de indexar o reservar.
- Límites configurables: tamaño de fichero, secciones, tamaño de sección,
  símbolos, relocaciones, metadatos, strings, dependencias y parámetros.
- Rechazo de secciones `W|X`, TLS, `SHT_INIT_ARRAY`, `SHT_FINI_ARRAY`,
  `SHT_PREINIT_ARRAY`, `SHT_REL`, `SHT_DYNAMIC`, `SHT_DYNSYM`, versionado GNU,
  secciones comprimidas y nombres prohibidos (`.got`, `.plt`, `.interp`, ...).
- Rechazo de solapes de datos de sección, de la cabecera ELF y de la tabla de
  cabeceras; alineación de sección validada.
- En `Module::parse` solo se admiten las secciones del formato KMA, las tablas
  ELF (`SHT_SYMTAB`, `SHT_STRTAB`, `.shstrtab`) y `SHT_RELA` con destino
  `.text`, `.rodata`, `.data` o `.bss`.

## Formato aceptado

ELF64, little-endian, `ET_REL`, `EM_X86_64`, sin program headers. Secciones
obligatorias:

| Sección | Tipo | Flags |
|---|---|---|
| `.kma.meta` | `SHT_PROGBITS` | `SHF_ALLOC` |
| `.kma.signature` | `SHT_PROGBITS` | 0 (opcional en M0) |
| `.text` | `SHT_PROGBITS` | `SHF_ALLOC \| SHF_EXECINSTR` |
| `.rodata` | `SHT_PROGBITS` | `SHF_ALLOC` |
| `.data` | `SHT_PROGBITS` | `SHF_ALLOC \| SHF_WRITE` |
| `.bss` | `SHT_NOBITS` | `SHF_ALLOC \| SHF_WRITE` |
| `.rela.text`, `.rela.data`, ... | `SHT_RELA` | sin `ALLOC/WRITE/EXEC` |

Las secciones de depuración, `.comment`, `.note.GNU-stack`, `.eh_frame` y
similares deben eliminarse al construir el `.kmod`; `Elf::parse` las tolera
estructuralmente, pero `Module::parse` aplica la lista blanca KMA.

### `.kma.meta` v1

Cabecera `#[repr(C)]` little-endian de **100 bytes**. Los offsets son relativos
al inicio de `.kma.meta`; las cadenas son UTF-8 sin NUL y deben empezar en
`header_len` o después.

| Offset | Tam. | Campo |
|---:|---:|---|
| 0 | 8 | `magic` = `KMA\0KMA\0` |
| 8 | 2 | `meta_version` = 1 |
| 10 | 2 | `header_len` (>= 100) |
| 12 | 2 | `abi_major` |
| 14 | 2 | `abi_minor` |
| 16 | 4 | `flags` (bit 0 SMP, bit 1 no descargable) |
| 20 | 4 | `name_off` |
| 24 | 4 | `version_off` |
| 28 | 4 | `license_off` |
| 32 | 4 | `author_off` |
| 36 | 4 | `desc_off` |
| 40 | 4 | `depends_off` |
| 44 | 4 | `params_off` |
| 48 | 2 | `name_len` |
| 50 | 2 | `version_len` |
| 52 | 2 | `license_len` |
| 54 | 2 | `author_len` |
| 56 | 2 | `desc_len` |
| 58 | 2 | `depends_len` |
| 60 | 2 | `params_len` |
| 62 | 2 | `reserved` = 0 |
| 64 | 32 | `build_id` |
| 96 | 4 | `vermagic` |

`KmaDepEntry` y `KmaParamEntry` ocupan 12 bytes cada uno:

| Offset | `KmaDepEntry` | `KmaParamEntry` |
|---:|---|---|
| 0 | `name_off: u32` | `name_off: u32` |
| 4 | `range_off: u32` | `flags: u32` |
| 8 | `name_len: u16` | `name_len: u16` |
| 10 | `range_len: u16` | `kind: u16` |

Los `kind` de parámetro son 0 = bool, 1 = u32, 2 = i32, 3 = u64 y 4 = string.
En v1 el rango semver se conserva como cadena acotada; el crate no lo
interpreta. Los layouts públicos se comprueban con tests de
`size_of`/`offset_of`.

### `.kma.signature`

Firma de 80 bytes: 64 bytes de firma Ed25519 sobre
`canonical_digest(data)` (SHA-512 del módulo con esta sección a cero) y 16 bytes de
`key_id`. El parser solo valida presencia y tamaño; no verifica la firma.

### Relocaciones

Whitelist: `R_X86_64_64` (1), `R_X86_64_PC32` (2), `R_X86_64_PLT32` (4),
`R_X86_64_32` (10) y `R_X86_64_32S` (11). Para cada entrada se valida el índice
de símbolo, que `r_offset + width` no desborde la sección destino, y en la
simulación se comprueban los rangos de 32 bits y los solapes/alineación de las
direcciones de carga.

## API pública

| Elemento | Descripción |
|---|---|
| `Elf::parse(bytes, &Limits)` | Validación estructural ELF64 `ET_REL` |
| `Elf::sections()`, `Elf::section(name)` | Secciones con nombre, flags y datos |
| `Elf::symbol_table()` | `.symtab` validada |
| `Elf::relocations()` | Relocaciones `SHT_RELA` validadas |
| `Module::parse(bytes, &Limits)` | Validación completa del formato KMA |
| `Module::meta()` | `ModuleMeta` decodificada |
| `Module::signature()` / `require_signature()` | Envoltorio de firma |
| `Module::symbols()` / `symbol(name)` | Símbolos validados |
| `Module::check_abi(major, minor)` | Major exacto y minor del kernel >= módulo |
| `Module::check_vermagic(value)` | Hash de versión/ABI/config |
| `Module::check_imports(imports)` | Imports presentes y de tipo compatible |
| `Module::resolve(imports, placements)` | Simulación de aplicación y rangos |
| `KmaError` | Error tipado con `Display` y `core::error::Error` |
| `Limits` | Límites de recursos del parser |

`Import` describe un símbolo exportado por el kernel (`name`, `version`,
`kind`, `addr`). `SectionPlacement` asigna una dirección de carga a una
sección; `resolve` comprueba alineación, solapes, símbolos y rangos sin escribir
memoria.

## Ejemplo

```rust
use kma::{ExportKind, Import, Limits, Module};

let bytes = std::fs::read("demo.kmod")?;
let module = Module::parse(&bytes, &Limits::default())?;
module.check_abi(kma::KMA_ABI_MAJOR, kma::KMA_ABI_MINOR)?;
module.check_vermagic(0x1234_5678)?;

let imports = [Import {
    name: "kma_log",
    version: 1,
    kind: ExportKind::Function,
    addr: 0xffff_8000_0010_0000,
}];
module.check_imports(&imports)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

`Module::resolve(&imports, &placements)` amplía la comprobación cuando el
cargador ya conoce las direcciones de carga de cada sección.

## Tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Los tests host cubren metadatos válidos, magic/ABI/versión inválidos,
truncaciones, secciones W+X/TLS/INIT_ARRAY, flags incorrectos, límites,
firma ausente o con tamaño erróneo, relocaciones fuera de rango, tipos no
permitidos, símbolo ausente, imports duplicados y colocación alineada/solapada.
`tests/mutations.rs` añade un PRNG xorshift64 determinista sobre los fixtures y
casos dirigidos de cabeceras ELF, conteos enormes, solapes, relocaciones,
firma y metadatos truncados.
`tests/real_object.rs` compila un `ET_REL` real con `cc -c` o, si no existe,
con `rustc --emit=obj`, y omite el test si no hay compilador.

`fixtures/demo.kmod` es el módulo de demostración KMA-M0 que el kernel embebe:
ABI 1.0, `kma_module` de 40 B, tres `R_X86_64_64` locales, cero imports. Se
regenera con `fixtures/regenerate.sh` (requiere `cc`, `objcopy` y `python3`) y
`tests/fixture.rs` comprueba que el binario commiteado sigue siendo válido:

```sh
cargo test -p kma --test fixture --offline
./repos/libs/kma/fixtures/regenerate.sh
```

## Cargador

`repos/core/src/kma/` y `repos/core/src/kma_image.rs` implementan el
contrato descrito en `repos/core/docs/tecnica/05-kma-m0.md` y
`06-kma-m3.md` (el camino de arranque `run` conserva el alcance one-shot;
`KmaManager` implementa M3):

- parsea con este crate y exige ABI 1.0 y `vermagic = 0x4b4d4130`; el camino
  one-shot `run` rechaza dependencias/parámetros/SMP/`NO_UNLOAD` y **cero
  imports** (cualquier símbolo indefinido distinto del nulo se rechaza), mientras
  que `KmaManager` admite dependencias y `NO_UNLOAD` y sigue rechazando SMP y
  parámetros;
- localiza un único `kma_module` global, `OBJECT`, visible por defecto, en
  `.data`/`.bss`, de al menos 40 B;
- planifica las secciones `.text`, `.rodata`, `.data`, `.bss` y `.kma.meta` en
  páginas propias de una ventana (slot PML4 288; `run` usa `KMA_IMAGE_BASE` y
  `KmaManager` reparte slots de 1 GiB);
- copia la imagen, aplica `R_X86_64_64/PC32/PLT32/32/32S` con símbolos locales
  y valida el descriptor (`init`/`exit` dentro de `.text`, nombre en
  `.rodata`);
- remapea `.text` RX, `.rodata`/`.kma.meta` R y `.data`/`.bss` RW antes de
  ejecutar (W^X), llama a `init`, exige `0x4b4d41`, llama a `exit` y libera
  tablas y frames.

El fixture demuestra el camino completo en QEMU/OVMF con `kma-smoke.py`.

## Pendiente en el kernel

1. **SMP y hardware**: quiescencia real por CPU con épocas y TLB shootdown;
   `KmaManager` documenta hoy el contrato uniprocesador y está probado con
   mocks de host.
2. **Integración**: ampliar la tabla de exports (`kma_log`/alloc/DMA) y
   servicios versionados; `KmaManager`, stats/eventos y el consumo de este
   subcrate ya están integrados en `repos/core/src/kma/` y
   `repos/services/src/kma.rs`.
3. **Tooling**: `kavrion-module build/inspect/dep/sign` completo y reproducible
   más allá de `cargo xtask kma-sign`.
4. **Fuzzing formal**: campaña con cobertura (`cargo-fuzz`/AFL) y pruebas de
   módulos malformados en QEMU/hardware; el fuzzing determinista de host ya
   está en `tests/mutations.rs` y `repos/core/src/kma/tests/fuzz.rs`.
