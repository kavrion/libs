# kma — estructura

Subcrate del workspace raíz dentro de `repos/libs/kma`. Sin dependencias de
`kernel`, `kernel-core`, hardware ni crates externos.

```text
repos/libs/kma/
├── Cargo.toml
├── README.md
├── docs/
│   ├── README.md
│   ├── tecnica.md
│   └── estructura.md
├── src/
│   ├── lib.rs          # no_std, re-exports, Limits, nombres de sección
│   ├── error.rs        # KmaError + Display + core::error::Error
│   ├── read.rs         # lectores LE acotados y strings NUL
│   ├── elf/
│   │   ├── mod.rs      # cabecera, tabla de secciones, enlaces y límites
│   │   └── section.rs  # Section + validación de flags/tipos/solapes
│   ├── meta.rs         # KmaMeta v1, strings, dependencias y parámetros
│   ├── signature.rs    # sobre de 80 B (64 firma + 16 key_id)
│   ├── symbol/
│   │   ├── mod.rs      # re-exports del dominio símbolos/relocaciones
│   │   ├── table.rs    # .symtab y validación de símbolos
│   │   ├── reloc.rs    # SHT_RELA, whitelist y bounds
│   │   └── resolve.rs  # imports, placements y simulación de rangos
│   └── module.rs       # Module::parse, secciones obligatorias y lista blanca
├── fixtures/
│   ├── demo.c          # fuente del módulo de demostración M0
│   ├── make_meta.py    # genera .kma.meta y .kma.signature
│   ├── regenerate.sh   # compila y produce demo.kmod con objcopy
│   ├── demo.kmod       # fixture binario commiteado
│   └── README.md       # contrato y regeneración
└── tests/
    ├── common/mod.rs   # generador de fixtures .kmod sintéticos
    ├── crypto.rs       # SHA-512, Ed25519 y vectores RFC 8032
    ├── fixture.rs      # valida demo.kmod y sus relocaciones
    ├── fnv.rs          # FNV-1a y versiones de símbolos
    ├── module.rs       # metadatos, ELF, firma y truncaciones
    ├── mutations.rs    # fuzz determinista de host (PRNG + casos dirigidos)
    ├── relocations.rs  # rangos, imports, placements y solapes
    └── real_object.rs  # ET_REL real con cc o rustc (se omite sin compilador)
```

## Responsabilidades

| Archivo | Responsabilidad | No debe hacer |
|---|---|---|
| `lib.rs` | API pública, límites, constantes de sección | lógica de parseo |
| `error.rs` | Taxonomía de errores estable | asignar memoria |
| `read.rs` | Lecturas LE y cadenas acotadas | decidir semántica KMA |
| `elf/mod.rs` | Cabecera, tabla, enlaces y orquestación ELF | exigir metadatos KMA |
| `elf/section.rs` | `Section` y validación de cada sección | parsear la cabecera global |
| `meta.rs` | Decodificar `.kma.meta` v1 | verificar firmas |
| `signature.rs` | Separar firma y `key_id` | criptografía |
| `symbol/table.rs` | `.symtab` y reglas de símbolos | resolver imports |
| `symbol/reloc.rs` | `SHT_RELA` y whitelist de relocaciones | escribir la imagen |
| `symbol/resolve.rs` | Imports, placements y simulación | mapear memoria |
| `module.rs` | Composición KMA y lista blanca de secciones | cargar el módulo |

## Dónde añadir código

- **Nuevo campo de `.kma.meta`**: incrementar `meta_version` (no reutilizar v1),
  añadir offset/constante en `meta.rs`, actualizar la tabla del README y los
  tests de layout.
- **Nuevo tipo de relocación**: añadir variante en `RelocKind`, el número
  `R_X86_64_*`, el ancho y la comprobación de rango; actualizar tests y la
  tabla de `tecnica.md`. Cambiar la whitelist obliga a subir `abi_major` según
  el contrato de `repos/core/docs/tecnica/05-kma-m0.md`.
- **Nueva sección obligatoria o prohibida**: `module.rs`/`elf/section.rs`, fixture
  `tests/common/mod.rs` y tests negativos.
- **Nuevo error**: `error.rs`; mantener variantes pequeñas y sin préstamos.
- **Tests de host**: unitarios en el módulo si son de layout/constantes;
  integración en `tests/` si necesitan un `.kmod` completo. Los casos
  malformados y las mutaciones deterministas van en `tests/mutations.rs`.

## Límites de diseño

- Tamaño blando 600 líneas por archivo; `meta.rs` es el mayor y debe dividirse
  por responsabilidad si crece.
- Sin `unsafe`, sin crates externos.
- `no_std` fuera de tests; los tests pueden usar `std` y `std::process`.
- Los fixtures sintéticos de `tests/` se generan en memoria; `fixtures/demo.kmod`
  sí se versiona porque es el artefacto que embebe el kernel y lo valida
  `tests/fixture.rs`. Regenerarlo con `fixtures/regenerate.sh`.
- La API pública debe seguir siendo pequeña: parser, `Module`, símbolos,
  relocaciones, imports, placements, límites y errores.

## Integración actual

El subcrate ya vive en `repos/libs/kma` y lo consume
`repos/core/src/kma/` (`loader.rs`, `manager.rs`) y `repos/core/src/kma_image.rs`
en el arranque, sin duplicar el parser. La tooling `kma-sign`/`kavrion-module`
reutiliza los structs `KmaMetaHeader`, `KmaDepEntry` y `KmaParamEntry` para
generar el mismo layout binario.
