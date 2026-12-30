# kernel-libs

Bibliotecas puras de kernel: cpio newc, ELF64 (parseo, validación y carga),
PE/COFF para el KBI, parser KMA, texto UTF-8 y modelo de terminal. Sin
dependencias externas, sin `unsafe` y utilizables en kernel y en tests de host.

Estado: implementado y probado en host con 62 tests del crate base y 38 del
subcrate `kma`.

| Documento | Contenido |
|---|---|
| [`docs/proposito-y-capa.md`](docs/proposito-y-capa.md) | Propósito, capa, dependencias y workspace. |
| [`docs/interfaces.md`](docs/interfaces.md) | Tabla de API por módulo: `cpio`, `elf`, `pe`, `kma`, `text` y `term`. |
| [`docs/estado-y-roadmap.md`](docs/estado-y-roadmap.md) | Estado, cobertura, limitaciones conocidas y próximos pasos. |
| [`docs/build-y-testing.md`](docs/build-y-testing.md) | Comandos de test y clippy. |
| [`docs/licencia.md`](docs/licencia.md) | Licencia doble y archivos de licencia. |
| [`docs/tecnica.md`](docs/tecnica.md) | Índice de la documentación técnica por tema: cpio, ELF, PE/KBI, texto/terminal y estado. |
| [`docs/estructura.md`](docs/estructura.md) | Árbol, responsabilidades, límites y dónde añadir módulos. |

Subcrate KMA: [`kma/README.md`](kma/README.md).

Portal de documentación: [`docs/README.md`](docs/README.md) (índice y estado).

Licencia: doble GPL-3.0-or-later o comercial Kavrion - X - Xscriptor; ver [`LICENSE`](LICENSE), [`LICENSE-GPL-3.0`](LICENSE-GPL-3.0) y [`COMMERCIAL.md`](COMMERCIAL.md).
